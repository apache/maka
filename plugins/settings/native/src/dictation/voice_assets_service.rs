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

//! Thread-safe service coordinator for on-demand local voice assets (Whisper Base INT8,
//! Silero VAD v5, ONNX Runtime status) and cached local ASR worker lifecycle.

use super::TranscriptionError;
#[cfg(test)]
use super::assets::QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID;
use super::assets::{
    AssetError, AssetInstallStatus, AssetPlatform, AssetSource, DownloadProgress, InstalledAsset,
    ONNX_RUNTIME_ASSET_ID, QWEN3_ASR_0_6B_ASSET_IDS, QWEN3_ASR_0_6B_Q8_MODEL_ID,
    QWEN3_ASR_1_7B_ASSET_IDS, QWEN3_ASR_1_7B_Q8_MODEL_ID, QWEN3_DERIVED_GGUF_SPECS,
    Qwen3DerivedGgufSpec, SharedInFlightMap, VoiceAssetCatalog, VoiceAssetKind, VoiceAssetManager,
    WHISPER_BASE_INT8_ASSET_IDS, WHISPER_BASE_INT8_MODEL_ID, WHISPER_SMALL_INT8_ASSET_IDS,
    WHISPER_SMALL_INT8_MODEL_ID, default_voice_assets_dir, new_shared_in_flight,
    qwen3_combined_source_sha256, qwen3_derived_gguf_spec_for_weight_asset,
};
use super::local_asr::{
    LocalAsrBackendKind, LocalAsrRegistry, LocalWhisperEngine, decode_wav_to_16khz_mono_pcm16,
    inspect_local_asr_readiness, inspect_local_asr_readiness_from_statuses,
    qwen3_asr_model_display_label, whisper_model_display_label,
};
use super::qwen3_asr::{
    Qwen3AsrEngine, Qwen3DeviceMode, cleanup_stale_qwen3_gguf_temps, probe_qwen3_device,
    qwen3_derived_gguf_path_for_model, qwen3_derived_gguf_sha256_path_for_model,
};
use super::silero_vad::{OrtRuntimeSource, inspect_ort_runtime_from_status};
use super::streaming::VoiceError;
use crate::contract::{
    DictationLocalNativeStatus, Qwen3AccelerationKind, VoiceAssetActionResult,
    VoiceAssetInstallState, VoiceAssetItemSummary, VoiceAssetsStatus, VoiceRuntimeSourceKind,
    VoiceRuntimeState, VoiceRuntimeStatus,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
enum ActiveAssetOp {
    Downloading {
        #[cfg(test)]
        cancel: CancellationToken,
        downloaded_bytes: u64,
        total_bytes: u64,
        completed: bool,
    },
    Removing,
}

/// RAII reservation holding `active_ops` entries until an install (including any
/// in-flight blocking quantization and abort cleanup) has completely finished.
struct ActiveOpReservation {
    active_ops: Arc<Mutex<HashMap<String, ActiveAssetOp>>>,
    ids: Vec<String>,
}

impl Drop for ActiveOpReservation {
    fn drop(&mut self) {
        let mut guard = self
            .active_ops
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for id in &self.ids {
            guard.remove(id);
        }
    }
}

/// RAII guard for an active install operation: synchronously cancels the download
/// and aborts any cancellation bridge task when the caller drops the install future,
/// while allowing `active_ops` reservation ownership to be transferred into a
/// `spawn_blocking` quantization task until publish or abort cleanup finishes.
struct ActiveInstallGuard {
    reservation: Option<ActiveOpReservation>,
    download_cancel: CancellationToken,
    bridge_abort: Option<tokio::task::AbortHandle>,
}

impl ActiveInstallGuard {
    fn take_reservation(&mut self) -> Option<ActiveOpReservation> {
        self.reservation.take()
    }

    fn restore_reservation(&mut self, reservation: Option<ActiveOpReservation>) {
        self.reservation = reservation;
    }
}

impl Drop for ActiveInstallGuard {
    fn drop(&mut self) {
        self.download_cancel.cancel();
        if let Some(handle) = self.bridge_abort.take() {
            handle.abort();
        }
        drop(self.reservation.take());
    }
}

/// RAII guard for an active removal operation, preventing concurrent install/remove
/// TOCTOU races until blocking filesystem deletion and staging cleanup complete.
struct ActiveRemoveGuard {
    active_ops: Arc<Mutex<HashMap<String, ActiveAssetOp>>>,
    ids: Vec<String>,
}

impl Drop for ActiveRemoveGuard {
    fn drop(&mut self) {
        let mut guard = self
            .active_ops
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for id in &self.ids {
            guard.remove(id);
        }
    }
}

/// Manages voice asset inspection, on-demand installation/cancellation/removal,
/// and cached local ASR inference for the Settings service.
pub struct VoiceAssetsCoordinator {
    root_dir: Option<PathBuf>,
    catalog: VoiceAssetCatalog,
    custom_source: Option<Arc<dyn AssetSource>>,
    /// Unified active operation registry (Downloading | Removing) eliminating TOCTOU.
    active_ops: Arc<Mutex<HashMap<String, ActiveAssetOp>>>,
    /// Shared staging reservation map passed into every `VoiceAssetManager` instance
    /// so `cleanup_staging()` never deletes active downloads owned by concurrent tasks.
    in_flight: SharedInFlightMap,
    cached_whisper_engine: Mutex<Option<(String, Arc<LocalWhisperEngine>)>>,
    cached_qwen3_engine: Mutex<Option<(String, Arc<Qwen3AsrEngine>)>>,
    #[cfg(test)]
    raw_verify_hash_count: Arc<std::sync::atomic::AtomicUsize>,
}

impl Default for VoiceAssetsCoordinator {
    fn default() -> Self {
        Self::new()
    }
}

impl VoiceAssetsCoordinator {
    pub fn new() -> Self {
        Self {
            root_dir: default_voice_assets_dir(),
            catalog: VoiceAssetCatalog::builtin(),
            custom_source: None,
            active_ops: Arc::new(Mutex::new(HashMap::new())),
            in_flight: new_shared_in_flight(),
            cached_whisper_engine: Mutex::new(None),
            cached_qwen3_engine: Mutex::new(None),
            #[cfg(test)]
            raw_verify_hash_count: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }
    }

    /// Construct a coordinator rooted at an explicit directory and custom `AssetSource`
    /// (used for deterministic tests and offline mirrors).
    pub fn with_root_and_source(
        root_dir: impl Into<PathBuf>,
        catalog: VoiceAssetCatalog,
        source: Arc<dyn AssetSource>,
    ) -> Self {
        Self {
            root_dir: Some(root_dir.into()),
            catalog,
            custom_source: Some(source),
            active_ops: Arc::new(Mutex::new(HashMap::new())),
            in_flight: new_shared_in_flight(),
            cached_whisper_engine: Mutex::new(None),
            cached_qwen3_engine: Mutex::new(None),
            #[cfg(test)]
            raw_verify_hash_count: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }
    }

    fn build_manager(
        &self,
        network_policy: maka_network::Policy,
    ) -> Result<VoiceAssetManager, String> {
        let root_dir = self
            .root_dir
            .clone()
            .ok_or_else(|| "Voice assets directory is unavailable on this host".to_owned())?;
        let manager = if let Some(source) = &self.custom_source {
            VoiceAssetManager::new(root_dir, self.catalog.clone(), source.clone())
        } else {
            VoiceAssetManager::with_http(root_dir, network_policy)
        };
        let manager = manager.with_shared_in_flight(self.in_flight.clone());
        #[cfg(test)]
        let manager = manager.with_raw_verify_hash_counter(self.raw_verify_hash_count.clone());
        Ok(manager)
    }

    fn expand_target_ids(
        &self,
        target_id: &str,
        require_supported_platform: bool,
    ) -> Result<Vec<String>, String> {
        let trimmed = target_id.trim();
        if trimmed.is_empty() {
            return Err("Asset identifier is required".into());
        }
        let ids = if trimmed == WHISPER_BASE_INT8_MODEL_ID {
            WHISPER_BASE_INT8_ASSET_IDS
                .iter()
                .map(|id| (*id).to_owned())
                .collect()
        } else if trimmed == WHISPER_SMALL_INT8_MODEL_ID {
            let ids: Vec<String> = WHISPER_SMALL_INT8_ASSET_IDS
                .iter()
                .map(|id| (*id).to_owned())
                .collect();
            if ids.iter().all(|id| self.catalog.get(id).is_some()) {
                ids
            } else {
                return Err(format!("Unknown voice asset '{trimmed}'"));
            }
        } else if trimmed == QWEN3_ASR_0_6B_Q8_MODEL_ID {
            let ids: Vec<String> = QWEN3_ASR_0_6B_ASSET_IDS
                .iter()
                .map(|id| (*id).to_owned())
                .collect();
            if ids.iter().all(|id| self.catalog.get(id).is_some()) {
                ids
            } else {
                return Err(format!("Unknown voice asset '{trimmed}'"));
            }
        } else if trimmed == QWEN3_ASR_1_7B_Q8_MODEL_ID {
            let ids: Vec<String> = QWEN3_ASR_1_7B_ASSET_IDS
                .iter()
                .map(|id| (*id).to_owned())
                .collect();
            if ids.iter().all(|id| self.catalog.get(id).is_some()) {
                ids
            } else {
                return Err(format!("Unknown voice asset '{trimmed}'"));
            }
        } else if self.catalog.get(trimmed).is_some() {
            vec![trimmed.to_owned()]
        } else {
            return Err(format!("Unknown voice asset '{trimmed}'"));
        };

        if require_supported_platform {
            let current = AssetPlatform::current();
            for id in &ids {
                if let Some(spec) = self.catalog.get(id)
                    && let Some(required) = spec.platform
                    && current != Some(required)
                {
                    return Err(format!(
                        "Voice asset '{id}' is not supported on this platform (requires {})",
                        required.label()
                    ));
                }
            }
        }
        Ok(ids)
    }

    pub fn unload_qwen3_engine(&self) {
        let existing = {
            let mut qwen3 = self
                .cached_qwen3_engine
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            qwen3.take().map(|(_, engine)| engine)
        };
        if let Some(engine) = existing {
            engine.shutdown();
        }
    }

    /// Take any cached Qwen3-ASR engine and permanently shut down its worker, awaiting
    /// backend drop so open GGUF file handles are guaranteed closed and no stale `Arc`
    /// clone can re-trigger `ensure_loaded()` before removing or replacing model files
    /// (prevents Windows `ERROR_SHARING_VIOLATION` / concurrent reopen races).
    pub async fn unload_qwen3_engine_and_wait(&self) {
        let existing = {
            let mut qwen3 = self
                .cached_qwen3_engine
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            qwen3.take().map(|(_, engine)| engine)
        };
        if let Some(engine) = existing {
            engine.shutdown_and_wait().await;
        }
    }

    fn llm_asset_ids_in(&self, asset_ids: &[String]) -> Vec<String> {
        asset_ids
            .iter()
            .filter(|id| {
                self.catalog
                    .get(id)
                    .is_some_and(|spec| spec.kind == VoiceAssetKind::LlmModel)
            })
            .cloned()
            .collect()
    }

    /// Evict cached built-in local Candle LLM weights, drain active inferences/loads,
    /// and return RAII mutation guards that keep the per-model unload barrier active
    /// until disk delete/replace commits finish.
    pub async fn lock_local_llm_assets_for_mutation(
        &self,
        asset_ids: &[String],
    ) -> Vec<maka_model::local::ModelMutationGuard> {
        let mut guards = Vec::new();
        for id in self.llm_asset_ids_in(asset_ids) {
            guards.push(maka_model::local::lock_model_for_mutation(&id).await);
        }
        guards
    }

    /// Returns whether `target_id` refers to a built-in local LLM asset in the catalog.
    pub fn is_llm_asset(&self, target_id: &str) -> bool {
        self.catalog
            .get(target_id.trim())
            .is_some_and(|spec| spec.kind == VoiceAssetKind::LlmModel)
    }

    /// Return the IDs of all currently installed built-in local LLM models in catalog order.
    ///
    /// Fails closed (returns `Err`) on asset directory or filesystem inspection errors so
    /// callers never mistake a transient I/O error for "no models installed".
    pub async fn installed_llm_model_ids(&self) -> Result<Vec<String>, String> {
        let manager = self.build_manager(maka_network::Policy::default())?;
        let catalog = self.catalog.clone();
        tokio::task::spawn_blocking(move || -> Result<Vec<String>, String> {
            let mut ids = Vec::new();
            for spec in catalog.by_kind(VoiceAssetKind::LlmModel) {
                match manager.status(&spec.id, false) {
                    Ok(AssetInstallStatus::Installed { .. }) => ids.push(spec.id.clone()),
                    Ok(AssetInstallStatus::NotInstalled | AssetInstallStatus::Corrupted { .. }) => {
                    }
                    Err(err) => {
                        return Err(format!(
                            "Failed to inspect local LLM asset '{}': {err}",
                            spec.id
                        ));
                    }
                }
            }
            Ok(ids)
        })
        .await
        .map_err(|err| format!("Local LLM asset inspection task failed: {err}"))?
    }

    fn touches_qwen3_assets(target_id: &str, asset_ids: &[String]) -> bool {
        let registry = LocalAsrRegistry::builtin();
        if registry
            .get(target_id.trim())
            .is_some_and(|desc| desc.backend == LocalAsrBackendKind::CandleQwen3)
        {
            return true;
        }
        registry.list().iter().any(|desc| {
            desc.backend == LocalAsrBackendKind::CandleQwen3
                && asset_ids
                    .iter()
                    .any(|id| desc.required_asset_ids.iter().any(|req| req == id))
        })
    }

    fn has_active_op_for_model_locked(
        active_ops: &HashMap<String, ActiveAssetOp>,
        model_id: &str,
    ) -> bool {
        let registry = LocalAsrRegistry::builtin();
        let Some(descriptor) = registry.get(model_id) else {
            return false;
        };
        if descriptor
            .required_asset_ids
            .iter()
            .any(|id| active_ops.contains_key(id))
        {
            return true;
        }
        descriptor.backend == LocalAsrBackendKind::OnnxWhisper
            && active_ops.contains_key(ONNX_RUNTIME_ASSET_ID)
    }

    pub fn unload_whisper_engine(&self) {
        let mut whisper = self
            .cached_whisper_engine
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *whisper = None;
    }

    /// Release resident model weights when the user switches dictation target or local model.
    pub fn reconcile_cached_engines_for_target(
        &self,
        target: Option<&maka_agent_facts::configuration::policy::DictationTarget>,
    ) {
        let active_local_model = match target {
            Some(maka_agent_facts::configuration::policy::DictationTarget::LocalNative {
                model_id,
            }) => Some(
                model_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .unwrap_or(WHISPER_BASE_INT8_MODEL_ID),
            ),
            _ => None,
        };
        let registry = LocalAsrRegistry::builtin();
        let active_backend = active_local_model
            .and_then(|id| registry.get(id))
            .map(|desc| desc.backend);
        let keep_qwen3 =
            active_local_model.filter(|_| active_backend == Some(LocalAsrBackendKind::CandleQwen3));
        let stale_qwen3 = {
            let mut qwen3 = self
                .cached_qwen3_engine
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if qwen3
                .as_ref()
                .is_some_and(|(cached_id, _)| keep_qwen3 != Some(cached_id.as_str()))
            {
                qwen3.take().map(|(_, engine)| engine)
            } else {
                None
            }
        };
        if let Some(engine) = stale_qwen3 {
            engine.shutdown();
        }
        let keep_whisper =
            active_local_model.filter(|_| active_backend == Some(LocalAsrBackendKind::OnnxWhisper));
        let mut whisper = self
            .cached_whisper_engine
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if whisper
            .as_ref()
            .is_some_and(|(cached_id, _)| keep_whisper != Some(cached_id.as_str()))
        {
            *whisper = None;
        }
    }

    /// Invalidate only the ASR engine cache family affected by `target_id` / `asset_ids`.
    /// Installing or removing a built-in LLM never evicts loaded Whisper or Qwen3-ASR engines.
    fn invalidate_engine_cache_for_assets(&self, target_id: &str, asset_ids: &[String]) {
        let touches_qwen3 = Self::touches_qwen3_assets(target_id, asset_ids);
        let llm_ids = self.llm_asset_ids_in(asset_ids);
        let llm_only = !llm_ids.is_empty() && llm_ids.len() == asset_ids.len();
        if touches_qwen3 {
            self.unload_qwen3_engine();
        }
        if !touches_qwen3 && !llm_only {
            self.unload_whisper_engine();
        }
    }

    /// Inspect local ASR readiness (used by `dictationStatus`).
    pub async fn local_asr_readiness(
        &self,
        model_id: Option<String>,
        verify_hashes: bool,
    ) -> DictationLocalNativeStatus {
        let manager = self.build_manager(maka_network::Policy::default()).ok();
        tokio::task::spawn_blocking(move || {
            let r =
                inspect_local_asr_readiness(manager.as_ref(), model_id.as_deref(), verify_hashes);
            DictationLocalNativeStatus {
                model_id: r.model_id,
                ready: r.ready,
                assets_ready: r.assets_ready,
                ort_ready: r.ort_ready,
                blocked_reason: r.blocked_reason,
                detail: r.detail,
            }
        })
        .await
        .unwrap_or_else(|_| DictationLocalNativeStatus {
            model_id: WHISPER_BASE_INT8_MODEL_ID.into(),
            ready: false,
            assets_ready: false,
            ort_ready: false,
            blocked_reason: Some("local_assets_corrupted".into()),
            detail: Some("Failed inspecting local voice assets".into()),
        })
    }

    /// Query complete local voice assets status, live download progress, ORT runtime status,
    /// and total disk usage off the Tokio executor for the default local ASR model.
    pub async fn status(&self, verify_hashes: bool) -> Result<VoiceAssetsStatus, String> {
        self.status_for_model(None, verify_hashes).await
    }

    /// Query complete local voice assets status while evaluating `local_asr` readiness for
    /// `active_model_id` (falling back to Whisper Base INT8 when `None`).
    pub async fn status_for_model(
        &self,
        active_model_id: Option<String>,
        verify_hashes: bool,
    ) -> Result<VoiceAssetsStatus, String> {
        let manager = self.build_manager(maka_network::Policy::default()).ok();
        let active_snapshot: HashMap<String, (u64, u64)> = {
            let guard = self
                .active_ops
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard
                .iter()
                .filter_map(|(k, v)| match v {
                    ActiveAssetOp::Downloading {
                        downloaded_bytes,
                        total_bytes,
                        completed: false,
                        ..
                    } => Some((k.clone(), (*downloaded_bytes, *total_bytes))),
                    ActiveAssetOp::Downloading {
                        completed: true, ..
                    }
                    | ActiveAssetOp::Removing => None,
                })
                .collect()
        };
        let catalog = self.catalog.clone();
        let assets_dir_display = self
            .root_dir
            .as_ref()
            .map(|path| path.display().to_string());

        tokio::task::spawn_blocking(move || {
            let platform_specs = catalog.for_current_platform();
            // Inspect each non-downloading platform asset at most once per status query so
            // ort_runtime, local_asr, and assets[] share one snapshot without duplicate I/O.
            let mut prefetched_statuses: HashMap<String, Result<AssetInstallStatus, String>> =
                HashMap::new();
            if let Some(mgr) = manager.as_ref() {
                for spec in &platform_specs {
                    if active_snapshot.contains_key(&spec.id) {
                        continue;
                    }
                    prefetched_statuses.insert(
                        spec.id.clone(),
                        mgr.status(&spec.id, verify_hashes)
                            .map_err(|err| err.to_string()),
                    );
                }
            }

            let managed_asset_id = catalog
                .get(ONNX_RUNTIME_ASSET_ID)
                .map(|_| ONNX_RUNTIME_ASSET_ID.to_owned());
            let ort_inspection = inspect_ort_runtime_from_status(
                prefetched_statuses.get(ONNX_RUNTIME_ASSET_ID),
                verify_hashes,
            );
            let ort_runtime = match &ort_inspection {
                OrtRuntimeSource::Asset { loaded, .. } => VoiceRuntimeStatus {
                    state: if *loaded {
                        VoiceRuntimeState::Loaded
                    } else {
                        VoiceRuntimeState::Configured
                    },
                    ready: true,
                    loaded: *loaded,
                    source: VoiceRuntimeSourceKind::Asset,
                    managed_asset_id,
                    detail: None,
                },
                OrtRuntimeSource::EnvOverride { loaded, .. } => VoiceRuntimeStatus {
                    state: if *loaded {
                        VoiceRuntimeState::Loaded
                    } else {
                        VoiceRuntimeState::Configured
                    },
                    ready: true,
                    loaded: *loaded,
                    source: VoiceRuntimeSourceKind::EnvOverride,
                    managed_asset_id,
                    detail: None,
                },
                OrtRuntimeSource::Invalid { source, detail } => VoiceRuntimeStatus {
                    state: VoiceRuntimeState::Invalid,
                    ready: false,
                    loaded: false,
                    source: if *source == "asset" {
                        VoiceRuntimeSourceKind::Asset
                    } else {
                        VoiceRuntimeSourceKind::EnvOverride
                    },
                    managed_asset_id,
                    detail: Some(detail.clone()),
                },
                OrtRuntimeSource::Missing(reason) => VoiceRuntimeStatus {
                    state: VoiceRuntimeState::Missing,
                    ready: false,
                    loaded: false,
                    source: VoiceRuntimeSourceKind::Missing,
                    managed_asset_id,
                    detail: Some(reason.clone()),
                },
            };

            let readiness = inspect_local_asr_readiness_from_statuses(
                manager.as_ref(),
                active_model_id.as_deref(),
                verify_hashes,
                &ort_inspection,
                manager.as_ref().map(|_| &prefetched_statuses),
            );
            let local_asr = DictationLocalNativeStatus {
                model_id: readiness.model_id,
                ready: readiness.ready,
                assets_ready: readiness.assets_ready,
                ort_ready: readiness.ort_ready,
                blocked_reason: readiness.blocked_reason,
                detail: readiness.detail,
            };

            let disk = manager.as_ref().and_then(|mgr| mgr.disk_usage().ok());
            let (total_disk_bytes, installed_bytes, staging_bytes) = disk
                .as_ref()
                .map(|d| (d.total_bytes, d.installed_bytes, d.staging_bytes))
                .unwrap_or((0, 0, 0));

            let mut assets = Vec::new();
            for spec in platform_specs {
                let kind = spec.kind.as_str().to_owned();
                let modality = spec.kind.modality().map(|m| m.as_str().to_owned());

                if let Some(&(downloaded_bytes, total_bytes)) = active_snapshot.get(&spec.id) {
                    let tier = maka_providers::builtin_local::builtin_local_model_entry(&spec.id)
                        .map(|entry| entry.tier.to_owned());
                    assets.push(VoiceAssetItemSummary {
                        id: spec.id.clone(),
                        kind,
                        modality,
                        tier,
                        display_name: spec.display_name.clone(),
                        version: spec.version.clone(),
                        license: spec.license.clone(),
                        expected_bytes: if total_bytes > 0 {
                            total_bytes
                        } else {
                            spec.download_expected_bytes()
                        },
                        installed_bytes: 0,
                        downloaded_bytes,
                        state: VoiceAssetInstallState::Downloading,
                        verified: false,
                        error: None,
                    });
                    continue;
                }

                let (state, item_installed_bytes, verified, error) = match prefetched_statuses
                    .get(&spec.id)
                {
                    Some(Ok(AssetInstallStatus::Installed {
                        size_bytes,
                        verified,
                        ..
                    })) => (
                        VoiceAssetInstallState::Installed,
                        *size_bytes,
                        *verified,
                        None,
                    ),
                    Some(Ok(AssetInstallStatus::Corrupted { path, reason })) => {
                        let is_secondary_qwen3_shard = qwen3_derived_gguf_spec_for_weight_asset(
                            &spec.id,
                        )
                        .is_some_and(|gguf_spec| {
                            gguf_spec.weight_asset_ids.first() != Some(&spec.id.as_str())
                        });
                        let on_disk = if is_secondary_qwen3_shard {
                            0
                        } else {
                            std::fs::symlink_metadata(path)
                                .map(|m| m.len())
                                .unwrap_or(0)
                        };
                        (
                            VoiceAssetInstallState::Corrupted,
                            on_disk,
                            false,
                            Some(reason.clone()),
                        )
                    }
                    Some(Ok(AssetInstallStatus::NotInstalled)) | None => {
                        (VoiceAssetInstallState::NotInstalled, 0, false, None)
                    }
                    Some(Err(err)) => (
                        VoiceAssetInstallState::Corrupted,
                        0,
                        false,
                        Some(err.clone()),
                    ),
                };

                let tier = maka_providers::builtin_local::builtin_local_model_entry(&spec.id)
                    .map(|entry| entry.tier.to_owned());
                assets.push(VoiceAssetItemSummary {
                    id: spec.id.clone(),
                    kind,
                    modality,
                    tier,
                    display_name: spec.display_name.clone(),
                    version: spec.version.clone(),
                    license: spec.license.clone(),
                    expected_bytes: spec.expected_bytes,
                    installed_bytes: item_installed_bytes,
                    downloaded_bytes: item_installed_bytes,
                    state,
                    verified,
                    error,
                });
            }

            let qwen3_acceleration = Some(match probe_qwen3_device() {
                Qwen3DeviceMode::Metal => Qwen3AccelerationKind::Metal,
                Qwen3DeviceMode::Cpu => Qwen3AccelerationKind::Cpu,
            });
            let local_llm_acceleration =
                Some(match maka_model::local::detect_acceleration_mode() {
                    maka_model::local::LocalAccelerationMode::MetalGpu => {
                        Qwen3AccelerationKind::Metal
                    }
                    maka_model::local::LocalAccelerationMode::Cpu => Qwen3AccelerationKind::Cpu,
                });

            Ok(VoiceAssetsStatus {
                assets_dir: assets_dir_display,
                total_disk_bytes,
                installed_bytes,
                staging_bytes,
                ort_runtime,
                local_asr,
                qwen3_acceleration,
                local_llm_acceleration,
                builtin_local_connection_id: None,
                assets,
            })
        })
        .await
        .map_err(|_| "Voice asset status inspection task panicked".to_owned())?
    }

    /// Install a single voice asset or bundle (e.g. `whisper-base-int8`) with
    /// incremental SHA-256 verification and live cancellation/progress tracking.
    pub async fn install(
        &self,
        target_id: &str,
        network_policy: maka_network::Policy,
        external_cancel: CancellationToken,
    ) -> Result<VoiceAssetActionResult, String> {
        let asset_ids = self.expand_target_ids(target_id, true)?;
        let manager = self.build_manager(network_policy)?;
        let download_cancel = CancellationToken::new();

        // Reserve all target asset IDs atomically so concurrent installs/removals never race.
        {
            let mut active = self
                .active_ops
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for id in &asset_ids {
                match active.get(id) {
                    Some(ActiveAssetOp::Downloading { .. }) => {
                        return Err(format!("Voice asset '{id}' is already downloading"));
                    }
                    Some(ActiveAssetOp::Removing) => {
                        return Err(format!("Voice asset '{id}' is currently being removed"));
                    }
                    None => {}
                }
            }
            for id in &asset_ids {
                let expected = self
                    .catalog
                    .get(id)
                    .map(|spec| spec.download_expected_bytes())
                    .unwrap_or(0);
                active.insert(
                    id.clone(),
                    ActiveAssetOp::Downloading {
                        #[cfg(test)]
                        cancel: download_cancel.clone(),
                        downloaded_bytes: 0,
                        total_bytes: expected,
                        completed: false,
                    },
                );
            }
        }

        // Guard synchronously cancels `download_cancel`, aborts the external cancel bridge,
        // and releases reservations even if the caller drops this future mid-flight.
        let mut cleanup = ActiveInstallGuard {
            reservation: Some(ActiveOpReservation {
                active_ops: self.active_ops.clone(),
                ids: asset_ids.clone(),
            }),
            download_cancel: download_cancel.clone(),
            bridge_abort: None,
        };

        let cancel_bridge = download_cancel.clone();
        let bridge_handle = tokio::spawn(async move {
            external_cancel.cancelled().await;
            cancel_bridge.cancel();
        });
        cleanup.bridge_abort = Some(bridge_handle.abort_handle());

        // Release any resident Qwen3-ASR engine and wait for open GGUF file handles to close
        // BEFORE downloading or atomically renaming replaced Qwen3 assets (prevents Windows
        // ERROR_SHARING_VIOLATION on reinstall/repair). Because `active_ops` is already
        // reserved above, concurrent `transcribe_local_wav` calls cannot re-cache the engine.
        if Self::touches_qwen3_assets(target_id, &asset_ids) {
            tokio::select! {
                biased;
                _ = download_cancel.cancelled() => {
                    drop(cleanup);
                    return Ok(VoiceAssetActionResult {
                        asset_id: target_id.trim().to_owned(),
                        status: "cancelled".into(),
                        freed_bytes: 0,
                        message: Some("Download cancelled".into()),
                    });
                }
                _ = self.unload_qwen3_engine_and_wait() => {}
            }
        }
        // Hold per-model LLM mutation guards across the entire install/replace commit
        // so concurrent `acquire(model_id)` calls fail closed until weights are committed.
        let _llm_install_guards = if !self.llm_asset_ids_in(&asset_ids).is_empty() {
            tokio::select! {
                biased;
                _ = download_cancel.cancelled() => {
                    drop(cleanup);
                    return Ok(VoiceAssetActionResult {
                        asset_id: target_id.trim().to_owned(),
                        status: "cancelled".into(),
                        freed_bytes: 0,
                        message: Some("Download cancelled".into()),
                    });
                }
                guards = self.lock_local_llm_assets_for_mutation(&asset_ids) => guards
            }
        } else {
            Vec::new()
        };

        enum AlreadyAssetState {
            Installed,
            RawShard(InstalledAsset),
            NeedsDownload,
            Cancelled,
            Failed(String),
        }

        let mut installed_any = false;
        let mut verified_qwen3_shards: HashMap<String, InstalledAsset> = HashMap::new();
        let mut outcome: Result<VoiceAssetActionResult, String> = Ok(VoiceAssetActionResult {
            asset_id: target_id.trim().to_owned(),
            status: "installed".into(),
            freed_bytes: 0,
            message: None,
        });

        for (asset_idx, id) in asset_ids.iter().enumerate() {
            if download_cancel.is_cancelled() {
                outcome = Ok(VoiceAssetActionResult {
                    asset_id: target_id.trim().to_owned(),
                    status: "cancelled".into(),
                    freed_bytes: 0,
                    message: Some("Download cancelled".into()),
                });
                break;
            }

            let qwen3_gguf_spec = qwen3_derived_gguf_spec_for_weight_asset(id);
            let is_qwen3_weights = qwen3_gguf_spec.is_some();

            let already_state = {
                let mgr = manager.clone();
                let check_id = id.clone();
                let check_cancel = download_cancel.clone();
                match tokio::task::spawn_blocking(move || {
                    if check_cancel.is_cancelled() {
                        return AlreadyAssetState::Cancelled;
                    }
                    match mgr.status(&check_id, true) {
                        Ok(AssetInstallStatus::Installed { verified: true, .. }) => {
                            AlreadyAssetState::Installed
                        }
                        Ok(
                            AssetInstallStatus::NotInstalled
                            | AssetInstallStatus::Corrupted { .. }
                            | AssetInstallStatus::Installed {
                                verified: false, ..
                            },
                        ) => {
                            if is_qwen3_weights {
                                match mgr.verify_raw_asset_on_disk(&check_id, &check_cancel) {
                                    Ok(Some(asset)) => AlreadyAssetState::RawShard(asset),
                                    Ok(None) => AlreadyAssetState::NeedsDownload,
                                    Err(AssetError::Cancelled) => AlreadyAssetState::Cancelled,
                                    Err(err) => AlreadyAssetState::Failed(err.to_string()),
                                }
                            } else {
                                AlreadyAssetState::NeedsDownload
                            }
                        }
                        Err(AssetError::Cancelled) => AlreadyAssetState::Cancelled,
                        Err(err) => AlreadyAssetState::Failed(err.to_string()),
                    }
                })
                .await
                {
                    Ok(state) => state,
                    Err(_) => {
                        AlreadyAssetState::Failed("Voice asset inspection task panicked".into())
                    }
                }
            };

            let install_res: Result<InstalledAsset, AssetError> = match already_state {
                AlreadyAssetState::Cancelled => {
                    outcome = Ok(VoiceAssetActionResult {
                        asset_id: target_id.trim().to_owned(),
                        status: "cancelled".into(),
                        freed_bytes: 0,
                        message: Some("Download cancelled".into()),
                    });
                    break;
                }
                AlreadyAssetState::Failed(err) => {
                    outcome = Err(err);
                    break;
                }
                AlreadyAssetState::Installed => {
                    if let Some(spec) = self.catalog.get(id) {
                        let mut guard = self
                            .active_ops
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        if let Some(ActiveAssetOp::Downloading {
                            downloaded_bytes,
                            total_bytes,
                            completed,
                            ..
                        }) = guard.get_mut(id)
                        {
                            *total_bytes = spec.download_expected_bytes();
                            *downloaded_bytes = spec.download_expected_bytes();
                            *completed = true;
                        }
                    }
                    continue;
                }
                AlreadyAssetState::RawShard(asset) => {
                    if let Some(spec) = self.catalog.get(id) {
                        let mut guard = self
                            .active_ops
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        if let Some(ActiveAssetOp::Downloading {
                            downloaded_bytes,
                            total_bytes,
                            ..
                        }) = guard.get_mut(id)
                        {
                            *total_bytes = spec.download_expected_bytes();
                            *downloaded_bytes =
                                spec.download_expected_bytes().saturating_mul(90) / 100;
                        }
                    }
                    Ok(asset)
                }
                AlreadyAssetState::NeedsDownload => {
                    let active_ref = self.active_ops.clone();
                    let progress_cb = Arc::new(move |progress: DownloadProgress| {
                        let mut guard = active_ref
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        if let Some(ActiveAssetOp::Downloading {
                            downloaded_bytes,
                            total_bytes,
                            ..
                        }) = guard.get_mut(&progress.asset_id)
                        {
                            *total_bytes = progress.total_bytes;
                            // Reserve the final 10% of progress for on-device Q8_0 quantization.
                            *downloaded_bytes = if is_qwen3_weights {
                                progress.downloaded_bytes.saturating_mul(90) / 100
                            } else {
                                progress.downloaded_bytes
                            };
                        }
                    });
                    manager
                        .install(id, download_cancel.clone(), Some(progress_cb))
                        .await
                }
            };

            match install_res {
                Ok(installed_asset) => {
                    if let Some(gguf_spec) = qwen3_gguf_spec {
                        verified_qwen3_shards.insert(id.clone(), installed_asset);

                        let remaining_ids = &asset_ids[asset_idx + 1..];
                        let awaiting_upcoming_sibling =
                            gguf_spec.weight_asset_ids.iter().any(|sid| {
                                !verified_qwen3_shards.contains_key(*sid)
                                    && remaining_ids.iter().any(|rem| rem == sid)
                            });
                        if awaiting_upcoming_sibling {
                            installed_any = true;
                            continue;
                        }

                        // Only inspect sibling shards on disk when the caller targeted a single
                        // weight shard directly (normal bundle installs already have every shard
                        // verified in verified_qwen3_shards with 0 redundant disk hashes).
                        let unverified_siblings: Vec<String> = gguf_spec
                            .weight_asset_ids
                            .iter()
                            .filter(|sid| !verified_qwen3_shards.contains_key(**sid))
                            .map(|sid| (*sid).to_owned())
                            .collect();

                        if !unverified_siblings.is_empty() {
                            enum SiblingCheckOutcome {
                                Ready(Vec<InstalledAsset>),
                                Missing(Vec<String>),
                                Cancelled,
                                Failed(String),
                            }
                            let mgr_check = manager.clone();
                            let check_cancel = download_cancel.clone();
                            let check_res = match tokio::task::spawn_blocking(move || {
                                let mut found = Vec::with_capacity(unverified_siblings.len());
                                let mut missing = Vec::new();
                                for sid in &unverified_siblings {
                                    match mgr_check.verify_raw_asset_on_disk(sid, &check_cancel) {
                                        Ok(Some(asset)) => found.push(asset),
                                        Ok(None) => missing.push(sid.clone()),
                                        Err(AssetError::Cancelled) => {
                                            return SiblingCheckOutcome::Cancelled;
                                        }
                                        Err(err) => {
                                            return SiblingCheckOutcome::Failed(err.to_string());
                                        }
                                    }
                                }
                                if missing.is_empty() {
                                    SiblingCheckOutcome::Ready(found)
                                } else {
                                    SiblingCheckOutcome::Missing(missing)
                                }
                            })
                            .await
                            {
                                Ok(res) => res,
                                Err(_) => SiblingCheckOutcome::Failed(
                                    "Qwen3-ASR sibling shard verification task panicked".into(),
                                ),
                            };

                            match check_res {
                                SiblingCheckOutcome::Ready(found) => {
                                    for asset in found {
                                        verified_qwen3_shards.insert(asset.asset_id.clone(), asset);
                                    }
                                }
                                SiblingCheckOutcome::Missing(missing) => {
                                    installed_any = true;
                                    outcome = Err(format!(
                                        "Cannot finalize '{id}' without all required Qwen3-ASR weight shards (missing: {}). Install the '{}' bundle instead.",
                                        missing.join(", "),
                                        gguf_spec.model_id
                                    ));
                                    break;
                                }
                                SiblingCheckOutcome::Cancelled => {
                                    outcome = Ok(VoiceAssetActionResult {
                                        asset_id: target_id.trim().to_owned(),
                                        status: "cancelled".into(),
                                        freed_bytes: 0,
                                        message: Some("Download cancelled".into()),
                                    });
                                    break;
                                }
                                SiblingCheckOutcome::Failed(err) => {
                                    outcome = Err(err);
                                    break;
                                }
                            }
                        }

                        let shard_ids: Vec<String> = gguf_spec
                            .weight_asset_ids
                            .iter()
                            .map(|s| (*s).to_owned())
                            .collect();
                        let mut verified_shards = Vec::with_capacity(shard_ids.len());
                        for sid in &shard_ids {
                            let Some(asset) = verified_qwen3_shards.remove(sid) else {
                                outcome = Err(format!(
                                    "Missing verified Qwen3-ASR weight shard '{sid}' before quantization"
                                ));
                                break;
                            };
                            verified_shards.push(asset);
                        }
                        if outcome.is_err() {
                            break;
                        }

                        let gguf_path =
                            qwen3_derived_gguf_path_for_model(&manager, gguf_spec.model_id)
                                .ok_or_else(|| {
                                    format!(
                                        "Missing derived GGUF path for '{}'",
                                        gguf_spec.model_id
                                    )
                                })?;
                        let gguf_sha_path =
                            qwen3_derived_gguf_sha256_path_for_model(&manager, gguf_spec.model_id)
                                .ok_or_else(|| {
                                    format!(
                                        "Missing derived GGUF SHA-256 path for '{}'",
                                        gguf_spec.model_id
                                    )
                                })?;
                        let src_paths: Vec<PathBuf> =
                            verified_shards.iter().map(|s| s.path.clone()).collect();
                        let source_sha_refs: Vec<&str> =
                            verified_shards.iter().map(|s| s.sha256.as_str()).collect();
                        let source_sha = qwen3_combined_source_sha256(&source_sha_refs);
                        let quant_cancel = download_cancel.clone();
                        let active_quant = self.active_ops.clone();
                        let shard_ids_quant = shard_ids.clone();
                        let mgr_for_quant = manager.clone();
                        // Transfer the active_ops reservation into spawn_blocking so dropping
                        // the outer install() future immediately triggers quant_cancel while
                        // keeping active_ops reserved until abort cleanup finishes.
                        let quant_reservation = cleanup.take_reservation();
                        let quant_res = tokio::task::spawn_blocking(move || {
                            let hold_reservation = quant_reservation;
                            let cleanup_on_abort = || {
                                for src_path in &src_paths {
                                    let _ = std::fs::remove_file(src_path);
                                }
                                let _ = cleanup_stale_qwen3_gguf_temps(&gguf_path);
                                let _ = std::fs::remove_file(&gguf_path);
                                let _ = std::fs::remove_file(&gguf_sha_path);
                                if let Some(first) = src_paths.first() {
                                    mgr_for_quant.prune_empty_parents_under_root(first);
                                }
                            };
                            let progress = |done: usize, total: usize| {
                                let mut guard = active_quant
                                    .lock()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                                for sid in &shard_ids_quant {
                                    if let Some(ActiveAssetOp::Downloading {
                                        downloaded_bytes,
                                        total_bytes,
                                        ..
                                    }) = guard.get_mut(sid)
                                    {
                                        let base = (*total_bytes).saturating_mul(90) / 100;
                                        let rem = (*total_bytes).saturating_sub(base);
                                        let frac = if total > 0 {
                                            rem.saturating_mul(done as u64) / (total as u64)
                                        } else {
                                            rem
                                        };
                                        *downloaded_bytes = base.saturating_add(frac);
                                    }
                                }
                            };
                            // Validates temp GGUF header and writes .sha256 sidecar BEFORE
                            // atomically renaming the final GGUF into place.
                            let step_res = super::qwen3_asr::candle_model::quantize_safetensors_shards_to_q8_gguf(
                                &src_paths,
                                &gguf_path,
                                Some(&gguf_sha_path),
                                Some(&source_sha),
                                &quant_cancel,
                                Some(&progress),
                            );
                            match step_res {
                                Ok(()) => {
                                    for src_path in &src_paths {
                                        if let Err(err) = std::fs::remove_file(src_path)
                                            && err.kind() != std::io::ErrorKind::NotFound
                                        {
                                            drop(hold_reservation);
                                            return Err(VoiceError::Backend(format!(
                                                "Failed removing intermediate safetensors '{}': {err}",
                                                src_path.display()
                                            )));
                                        }
                                    }
                                    Ok::<Option<ActiveOpReservation>, VoiceError>(hold_reservation)
                                }
                                Err(err) => {
                                    cleanup_on_abort();
                                    drop(hold_reservation);
                                    Err(err)
                                }
                            }
                        })
                        .await
                        .map_err(|_| {
                            VoiceError::Backend("Qwen3-ASR quantization task panicked".into())
                        });

                        match quant_res {
                            Ok(Ok(returned_reservation)) => {
                                cleanup.restore_reservation(returned_reservation);
                            }
                            Ok(Err(VoiceError::SessionCancelled)) => {
                                outcome = Ok(VoiceAssetActionResult {
                                    asset_id: target_id.trim().to_owned(),
                                    status: "cancelled".into(),
                                    freed_bytes: 0,
                                    message: Some("Download cancelled".into()),
                                });
                                break;
                            }
                            Ok(Err(err)) | Err(err) => {
                                outcome = Err(err.to_string());
                                break;
                            }
                        }

                        installed_any = true;
                        let mut guard = self
                            .active_ops
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        for sid in &shard_ids {
                            if let Some(ActiveAssetOp::Downloading {
                                downloaded_bytes,
                                total_bytes,
                                completed,
                                ..
                            }) = guard.get_mut(sid)
                            {
                                *downloaded_bytes = *total_bytes;
                                *completed = true;
                            }
                        }
                    } else {
                        installed_any = true;
                        let mut guard = self
                            .active_ops
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        if let Some(ActiveAssetOp::Downloading {
                            downloaded_bytes,
                            total_bytes,
                            completed,
                            ..
                        }) = guard.get_mut(id)
                        {
                            *downloaded_bytes = *total_bytes;
                            *completed = true;
                        }
                    }
                }
                Err(AssetError::Cancelled) => {
                    outcome = Ok(VoiceAssetActionResult {
                        asset_id: target_id.trim().to_owned(),
                        status: "cancelled".into(),
                        freed_bytes: 0,
                        message: Some("Download cancelled".into()),
                    });
                    break;
                }
                Err(err) => {
                    outcome = Err(err.to_string());
                    break;
                }
            }
        }

        drop(_llm_install_guards);
        drop(cleanup);
        if installed_any {
            self.invalidate_engine_cache_for_assets(target_id, &asset_ids);
        }
        outcome
    }

    /// Remove a single installed asset or bundle and return reclaimed disk space.
    pub async fn remove(&self, target_id: &str) -> Result<VoiceAssetActionResult, String> {
        let asset_ids = self.expand_target_ids(target_id, false)?;
        {
            let mut guard = self
                .active_ops
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for id in &asset_ids {
                match guard.get(id) {
                    Some(ActiveAssetOp::Downloading { .. }) => {
                        return Err(format!(
                            "Cannot remove voice asset '{id}' while it is downloading; cancel the download first"
                        ));
                    }
                    Some(ActiveAssetOp::Removing) => {
                        return Err(format!("Voice asset '{id}' is already being removed"));
                    }
                    None => {}
                }
            }
            for id in &asset_ids {
                guard.insert(id.clone(), ActiveAssetOp::Removing);
            }
        }
        let _remove_guard = ActiveRemoveGuard {
            active_ops: self.active_ops.clone(),
            ids: asset_ids.clone(),
        };

        let manager = self.build_manager(maka_network::Policy::default())?;
        let ids_for_task = asset_ids.clone();
        let remove_qwen3_specs: Vec<&'static Qwen3DerivedGgufSpec> = QWEN3_DERIVED_GGUF_SPECS
            .iter()
            .filter(|spec| {
                target_id.trim() == spec.model_id
                    || ids_for_task
                        .iter()
                        .any(|id| spec.weight_asset_ids.contains(&id.as_str()))
            })
            .collect();
        let remove_qwen3_gguf = !remove_qwen3_specs.is_empty();
        // Synchronously drop any cached Qwen3-ASR backend and wait for its worker thread to
        // close open GGUF file handles BEFORE unlinking files on disk (critical on Windows).
        if remove_qwen3_gguf || Self::touches_qwen3_assets(target_id, &ids_for_task) {
            self.unload_qwen3_engine_and_wait().await;
        }
        let llm_ids = self.llm_asset_ids_in(&ids_for_task);
        let llm_only = !llm_ids.is_empty() && llm_ids.len() == ids_for_task.len();
        // Hold per-model LLM mutation guards across the entire spawn_blocking file removal
        // so concurrent acquire() cannot open weight files being deleted on disk.
        let _llm_remove_guards = if !llm_ids.is_empty() {
            self.lock_local_llm_assets_for_mutation(&ids_for_task).await
        } else {
            Vec::new()
        };
        if !remove_qwen3_gguf && !llm_only {
            self.unload_whisper_engine();
        }
        let freed_bytes = tokio::task::spawn_blocking(move || -> Result<u64, String> {
            let mut total_freed = 0u64;
            for id in &ids_for_task {
                let removed = manager.remove(id).map_err(|err| err.to_string())?;
                total_freed = total_freed.saturating_add(removed.freed_bytes);
            }
            if !remove_qwen3_specs.is_empty() {
                let remove_regular = |path: &std::path::Path, label: &str| -> Result<u64, String> {
                    match std::fs::symlink_metadata(path) {
                        Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
                            Err(format!(
                                "Refusing to remove non-regular {label} '{}'",
                                path.display()
                            ))
                        }
                        Ok(meta) => {
                            std::fs::remove_file(path).map_err(|err| {
                                format!("Failed deleting {label} '{}': {err}", path.display())
                            })?;
                            Ok(meta.len())
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(0),
                        Err(err) => Err(format!(
                            "Failed inspecting {label} '{}': {err}",
                            path.display()
                        )),
                    }
                };
                for spec in remove_qwen3_specs {
                    if let Some(gguf_path) =
                        qwen3_derived_gguf_path_for_model(&manager, spec.model_id)
                        && let Some(gguf_sha_path) =
                            qwen3_derived_gguf_sha256_path_for_model(&manager, spec.model_id)
                    {
                        total_freed = total_freed
                            .saturating_add(remove_regular(&gguf_path, "derived Q8_0 GGUF")?);
                        total_freed = total_freed.saturating_add(remove_regular(
                            &gguf_sha_path,
                            "derived Q8_0 GGUF checksum",
                        )?);
                        let tmp_freed = cleanup_stale_qwen3_gguf_temps(&gguf_path);
                        total_freed = total_freed.saturating_add(tmp_freed);
                        manager.prune_empty_parents_under_root(&gguf_path);
                    }
                }
            }
            let _ = manager.cleanup_staging();
            Ok(total_freed)
        })
        .await
        .map_err(|_| "Voice asset removal task panicked".to_owned())??;

        drop(_llm_remove_guards);
        self.invalidate_engine_cache_for_assets(target_id, &asset_ids);

        Ok(VoiceAssetActionResult {
            asset_id: target_id.trim().to_owned(),
            status: "removed".into(),
            freed_bytes,
            message: None,
        })
    }

    /// Transcribe WAV audio using the selected local on-device ASR engine
    /// (Whisper Base INT8 CPU fast tier, Whisper Small INT8 CPU balanced quality tier,
    /// or cross-platform Qwen3-ASR 0.6B Q8_0 Metal GPU / CPU tier).
    pub async fn transcribe_local_wav(
        &self,
        wav: Vec<u8>,
        model_id: Option<&str>,
        language_hint: Option<String>,
        cancel: CancellationToken,
    ) -> Result<String, TranscriptionError> {
        let effective_model = model_id
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .unwrap_or(WHISPER_BASE_INT8_MODEL_ID);
        let registry = LocalAsrRegistry::builtin();
        let Some(descriptor) = registry.get(effective_model) else {
            return Err(TranscriptionError::InvalidInput(format!(
                "Unsupported local voice model '{effective_model}'"
            )));
        };
        let backend_kind = descriptor.backend;
        let model_label = match backend_kind {
            LocalAsrBackendKind::CandleQwen3 => qwen3_asr_model_display_label(effective_model),
            LocalAsrBackendKind::OnnxWhisper => whisper_model_display_label(effective_model),
        };

        let manager = self
            .build_manager(maka_network::Policy::default())
            .map_err(TranscriptionError::NetworkConfig)?;

        // Fail fast with clear actionable errors before waking up the inference worker.
        let readiness = self
            .local_asr_readiness(Some(effective_model.to_owned()), false)
            .await;
        if !readiness.ready {
            let message = match readiness.blocked_reason.as_deref() {
                Some("local_assets_not_installed") => format!(
                    "Local voice model is not installed. Download {model_label} in Dictation settings."
                ),
                Some("local_assets_corrupted") => format!(
                    "Local voice model failed integrity verification. Reinstall {model_label} in Dictation settings."
                ),
                Some("local_runtime_missing") => {
                    "ONNX Runtime library is not installed. Install ONNX Runtime or set ORT_DYLIB_PATH to use on-device dictation."
                        .to_owned()
                }
                _ => readiness
                    .detail
                    .unwrap_or_else(|| "Local voice transcription is not ready".into()),
            };
            return Err(TranscriptionError::Transport {
                code: "dictation_local_asr_unavailable",
                message,
            });
        }

        let result = match backend_kind {
            LocalAsrBackendKind::CandleQwen3 => {
                self.unload_whisper_engine();
                // Pre-check active_ops before paying WAV decode cost.
                {
                    let active = self
                        .active_ops
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if Self::has_active_op_for_model_locked(&active, effective_model) {
                        return Err(TranscriptionError::Transport {
                            code: "dictation_local_asr_unavailable",
                            message: format!(
                                "{model_label} is currently being updated or removed. Try again once the operation finishes."
                            ),
                        });
                    }
                }
                // Decode WAV before acquiring the cached Qwen3 engine handle so remove/install
                // cannot complete `shutdown_and_wait()` during an off-thread WAV decode window.
                if cancel.is_cancelled() {
                    return Err(TranscriptionError::InvalidInput(
                        "Dictation cancelled".into(),
                    ));
                }
                let samples =
                    tokio::task::spawn_blocking(move || decode_wav_to_16khz_mono_pcm16(&wav))
                        .await
                        .map_err(|_| TranscriptionError::Transport {
                            code: "dictation_local_asr_failed",
                            message: "WAV decode worker panicked".into(),
                        })?
                        .map_err(|err| match err {
                            VoiceError::EmptyAudio => {
                                TranscriptionError::InvalidAudio("Recording is empty".into())
                            }
                            VoiceError::InvalidAudio(msg)
                            | VoiceError::UnsupportedAudioFormat(msg) => {
                                TranscriptionError::InvalidAudio(msg)
                            }
                            other => TranscriptionError::Transport {
                                code: "dictation_local_asr_failed",
                                message: other.to_string(),
                            },
                        })?;

                let engine = loop {
                    let displaced = {
                        let mut guard = self
                            .cached_qwen3_engine
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        // Re-check active_ops while holding the engine cache lock so install/remove
                        // cannot race with a new engine reopening GGUF files on Windows.
                        let active = self
                            .active_ops
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        if Self::has_active_op_for_model_locked(&active, effective_model) {
                            return Err(TranscriptionError::Transport {
                                code: "dictation_local_asr_unavailable",
                                message: format!(
                                    "{model_label} is currently being updated or removed. Try again once the operation finishes."
                                ),
                            });
                        }
                        drop(active);
                        if let Some((cached_id, existing)) = guard.as_ref() {
                            if cached_id == effective_model && existing.is_healthy() {
                                break existing.clone();
                            }
                            guard.take().map(|(_, eng)| eng)
                        } else {
                            let created = Arc::new(Qwen3AsrEngine::from_asset_manager_for_model(
                                manager.clone(),
                                effective_model,
                            ));
                            *guard = Some((effective_model.to_owned(), created.clone()));
                            break created;
                        }
                    };
                    if let Some(old_engine) = displaced {
                        // Await worker teardown so resident Metal/CPU weights drop completely
                        // before loading another Qwen3-ASR tier into unified memory.
                        old_engine.shutdown_and_wait().await;
                    }
                };
                let res = engine
                    .transcribe_pcm16(samples, language_hint, cancel)
                    .await;
                if res.is_err() && !engine.is_healthy() {
                    let mut guard = self
                        .cached_qwen3_engine
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if guard
                        .as_ref()
                        .is_some_and(|(_, existing)| Arc::ptr_eq(existing, &engine))
                    {
                        *guard = None;
                    }
                }
                res
            }
            LocalAsrBackendKind::OnnxWhisper => {
                self.unload_qwen3_engine_and_wait().await;
                let engine = {
                    let mut guard = self
                        .cached_whisper_engine
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    let active = self
                        .active_ops
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if Self::has_active_op_for_model_locked(&active, effective_model) {
                        return Err(TranscriptionError::Transport {
                            code: "dictation_local_asr_unavailable",
                            message: format!(
                                "{model_label} is currently being updated or removed. Try again once the operation finishes."
                            ),
                        });
                    }
                    drop(active);
                    if let Some((cached_id, existing)) = guard.as_ref()
                        && cached_id == effective_model
                    {
                        existing.clone()
                    } else {
                        let created = Arc::new(LocalWhisperEngine::from_asset_manager_for_model(
                            manager,
                            effective_model,
                        ));
                        *guard = Some((effective_model.to_owned(), created.clone()));
                        created
                    }
                };
                engine.transcribe_wav(wav, language_hint, cancel).await
            }
        };

        result.map_err(|err| match err {
            VoiceError::SessionCancelled => {
                TranscriptionError::InvalidInput("Dictation cancelled".into())
            }
            VoiceError::EmptyAudio => TranscriptionError::InvalidAudio("Recording is empty".into()),
            VoiceError::InvalidAudio(msg) | VoiceError::UnsupportedAudioFormat(msg) => {
                TranscriptionError::InvalidAudio(msg)
            }
            VoiceError::InvalidConfig(msg) | VoiceError::InvalidState(msg) => {
                TranscriptionError::InvalidInput(msg)
            }
            VoiceError::BufferLimitExceeded { .. } | VoiceError::DurationLimitExceeded { .. } => {
                TranscriptionError::InvalidAudio(err.to_string())
            }
            VoiceError::Backend(msg) => TranscriptionError::Transport {
                code: "dictation_local_asr_failed",
                message: msg,
            },
            VoiceError::SessionFinished => TranscriptionError::Transport {
                code: "dictation_local_asr_closed",
                message: "Local voice session closed".into(),
            },
            VoiceError::Transcription(inner) => inner,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dictation::assets::{
        LocalFileAssetSource, SILERO_VAD_V5_ASSET_ID, STAGING_DIR_NAME, StagingWriter,
        VoiceAssetSpec, WHISPER_BASE_INT8_DECODER_ASSET_ID, WHISPER_BASE_INT8_ENCODER_ASSET_ID,
        WHISPER_BASE_INT8_TOKENS_ASSET_ID,
    };
    use futures_util::future::BoxFuture;
    use sha2::{Digest, Sha256};
    use std::fs;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use tokio::sync::Notify;

    fn test_spec(id: &str, rel_path: &str, bytes: &[u8]) -> VoiceAssetSpec {
        let sha = hex::encode(Sha256::digest(bytes));
        VoiceAssetSpec {
            id: id.into(),
            kind: VoiceAssetKind::AsrModel,
            display_name: format!("Test {id}"),
            version: "1.0.0".into(),
            license: "MIT".into(),
            relative_path: rel_path.into(),
            download_url: format!("https://example.com/{rel_path}"),
            sha256: sha,
            expected_bytes: bytes.len() as u64,
            platform: None,
            archive_extract: None,
        }
    }

    struct ScriptedAssetSource {
        payloads: HashMap<String, Vec<u8>>,
        fail_once_id: Mutex<Option<String>>,
        pause_on_id: Option<String>,
        paused_notify: Arc<Notify>,
        resume_notify: Arc<Notify>,
        fetch_counts: Arc<Mutex<HashMap<String, usize>>>,
        saw_cancel: Arc<AtomicBool>,
    }

    impl ScriptedAssetSource {
        fn new(payloads: HashMap<String, Vec<u8>>) -> Self {
            Self {
                payloads,
                fail_once_id: Mutex::new(None),
                pause_on_id: None,
                paused_notify: Arc::new(Notify::new()),
                resume_notify: Arc::new(Notify::new()),
                fetch_counts: Arc::new(Mutex::new(HashMap::new())),
                saw_cancel: Arc::new(AtomicBool::new(false)),
            }
        }
    }

    impl AssetSource for ScriptedAssetSource {
        fn fetch<'a>(
            &'a self,
            spec: &'a VoiceAssetSpec,
            mut writer: StagingWriter,
            cancel: CancellationToken,
        ) -> BoxFuture<'a, Result<StagingWriter, AssetError>> {
            Box::pin(async move {
                {
                    let mut counts = self.fetch_counts.lock().unwrap();
                    *counts.entry(spec.id.clone()).or_insert(0) += 1;
                }
                {
                    let mut fail_once = self.fail_once_id.lock().unwrap();
                    if fail_once.as_deref() == Some(spec.id.as_str()) {
                        *fail_once = None;
                        return Err(AssetError::DownloadFailed(
                            "injected transient error".into(),
                        ));
                    }
                }
                let bytes = self
                    .payloads
                    .get(&spec.id)
                    .ok_or_else(|| AssetError::DownloadFailed("missing fixture".into()))?;
                let half = (bytes.len() / 2).max(1).min(bytes.len());
                writer.write_chunk(&bytes[..half])?;
                if self.pause_on_id.as_deref() == Some(spec.id.as_str()) {
                    self.paused_notify.notify_waiters();
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => {
                            self.saw_cancel.store(true, Ordering::SeqCst);
                            return Err(AssetError::Cancelled);
                        }
                        _ = self.resume_notify.notified() => {}
                    }
                }
                if cancel.is_cancelled() {
                    self.saw_cancel.store(true, Ordering::SeqCst);
                    return Err(AssetError::Cancelled);
                }
                if half < bytes.len() {
                    writer.write_chunk(&bytes[half..])?;
                }
                Ok(writer)
            })
        }
    }

    fn whisper_bundle_fixture() -> (VoiceAssetCatalog, HashMap<String, Vec<u8>>) {
        let enc = b"whisper-encoder-bytes-0123456789".to_vec();
        let dec = b"whisper-decoder-bytes-abcdefghij".to_vec();
        let tok = b"whisper-tokens-bytes-klmnopqrst".to_vec();
        let mut catalog = VoiceAssetCatalog::new();
        catalog
            .register(test_spec(
                WHISPER_BASE_INT8_ENCODER_ASSET_ID,
                "asr/whisper-base-int8/base-encoder.int8.onnx",
                &enc,
            ))
            .unwrap();
        catalog
            .register(test_spec(
                WHISPER_BASE_INT8_DECODER_ASSET_ID,
                "asr/whisper-base-int8/base-decoder.int8.onnx",
                &dec,
            ))
            .unwrap();
        catalog
            .register(test_spec(
                WHISPER_BASE_INT8_TOKENS_ASSET_ID,
                "asr/whisper-base-int8/base-tokens.txt",
                &tok,
            ))
            .unwrap();
        let mut payloads = HashMap::new();
        payloads.insert(WHISPER_BASE_INT8_ENCODER_ASSET_ID.into(), enc);
        payloads.insert(WHISPER_BASE_INT8_DECODER_ASSET_ID.into(), dec);
        payloads.insert(WHISPER_BASE_INT8_TOKENS_ASSET_ID.into(), tok);
        (catalog, payloads)
    }

    #[tokio::test]
    async fn coordinator_install_status_and_remove_lifecycle_works_end_to_end() {
        let root = tempfile::tempdir().unwrap();
        let mirror = tempfile::tempdir().unwrap();

        let payload = b"fake-silero-vad-weights-payload";
        let rel = "vad/silero-vad-v5/silero_vad.onnx";
        let mirror_file = mirror.path().join(rel);
        fs::create_dir_all(mirror_file.parent().unwrap()).unwrap();
        fs::write(&mirror_file, payload).unwrap();

        let mut catalog = VoiceAssetCatalog::new();
        let mut spec = test_spec(SILERO_VAD_V5_ASSET_ID, rel, payload);
        spec.kind = VoiceAssetKind::VadModel;
        catalog.register(spec).unwrap();

        let coordinator = VoiceAssetsCoordinator::with_root_and_source(
            root.path(),
            catalog,
            Arc::new(LocalFileAssetSource::new(mirror.path())),
        );

        let before = coordinator.status(false).await.unwrap();
        assert_eq!(before.assets.len(), 1);
        assert_eq!(before.assets[0].state, VoiceAssetInstallState::NotInstalled);
        assert_eq!(before.total_disk_bytes, 0);

        let installed = coordinator
            .install(
                SILERO_VAD_V5_ASSET_ID,
                maka_network::Policy::default(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(installed.status, "installed");

        let after = coordinator.status(true).await.unwrap();
        assert_eq!(after.assets[0].state, VoiceAssetInstallState::Installed);
        assert!(after.assets[0].verified);
        assert_eq!(after.installed_bytes, payload.len() as u64);

        let removed = coordinator.remove(SILERO_VAD_V5_ASSET_ID).await.unwrap();
        assert_eq!(removed.status, "removed");
        assert_eq!(removed.freed_bytes, payload.len() as u64);

        let final_status = coordinator.status(false).await.unwrap();
        assert_eq!(
            final_status.assets[0].state,
            VoiceAssetInstallState::NotInstalled
        );
        assert_eq!(final_status.installed_bytes, 0);
    }

    #[tokio::test]
    async fn coordinator_rejects_unknown_asset_and_reports_managed_ort_metadata() {
        let root = tempfile::tempdir().unwrap();
        let mirror = tempfile::tempdir().unwrap();
        let coordinator = VoiceAssetsCoordinator::with_root_and_source(
            root.path(),
            VoiceAssetCatalog::builtin(),
            Arc::new(LocalFileAssetSource::new(mirror.path())),
        );

        let err = coordinator
            .install(
                "nonexistent-asset",
                maka_network::Policy::default(),
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(err.contains("Unknown voice asset"));

        let status = coordinator.status(false).await.unwrap();
        assert_eq!(
            status.ort_runtime.managed_asset_id.as_deref(),
            Some(ONNX_RUNTIME_ASSET_ID)
        );
        assert!(!status.ort_runtime.loaded);
    }

    #[tokio::test]
    async fn bundle_install_handles_mid_cancel_partial_failure_and_resume_skipping_verified() {
        let root = tempfile::tempdir().unwrap();
        let (catalog, payloads) = whisper_bundle_fixture();
        let mut source = ScriptedAssetSource::new(payloads);
        source.pause_on_id = Some(WHISPER_BASE_INT8_DECODER_ASSET_ID.into());
        let source = Arc::new(source);
        let coordinator = Arc::new(VoiceAssetsCoordinator::with_root_and_source(
            root.path(),
            catalog,
            source.clone(),
        ));

        // 1. Mid-bundle cancel while downloading decoder via the original request CancellationToken
        let install_cancel = CancellationToken::new();
        let coord_clone = coordinator.clone();
        let cancel_clone = install_cancel.clone();
        let handle = tokio::spawn(async move {
            coord_clone
                .install(
                    WHISPER_BASE_INT8_MODEL_ID,
                    maka_network::Policy::default(),
                    cancel_clone,
                )
                .await
        });
        source.paused_notify.notified().await;
        // Concurrent install & remove on overlapping asset must both be rejected
        assert!(
            coordinator
                .install(
                    WHISPER_BASE_INT8_DECODER_ASSET_ID,
                    maka_network::Policy::default(),
                    CancellationToken::new(),
                )
                .await
                .is_err()
        );
        assert!(
            coordinator
                .remove(WHISPER_BASE_INT8_MODEL_ID)
                .await
                .is_err()
        );

        install_cancel.cancel();
        let install_res = handle.await.unwrap().unwrap();
        assert_eq!(install_res.status, "cancelled");
        assert_eq!(
            *source
                .fetch_counts
                .lock()
                .unwrap()
                .get(WHISPER_BASE_INT8_ENCODER_ASSET_ID)
                .unwrap_or(&0),
            1
        );

        // 2. Partial failure on decoder: encoder must NOT be re-fetched, failure surfaces cleanly
        *source.fail_once_id.lock().unwrap() = Some(WHISPER_BASE_INT8_DECODER_ASSET_ID.into());
        let err = coordinator
            .install(
                WHISPER_BASE_INT8_MODEL_ID,
                maka_network::Policy::default(),
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(err.contains("injected transient error"));
        assert_eq!(
            *source
                .fetch_counts
                .lock()
                .unwrap()
                .get(WHISPER_BASE_INT8_ENCODER_ASSET_ID)
                .unwrap_or(&0),
            1,
            "already-verified encoder must be skipped on resume"
        );

        // 3. Resume succeeds and completes decoder + tokens without re-fetching encoder
        let coord_resume = coordinator.clone();
        let resume_handle = tokio::spawn(async move {
            coord_resume
                .install(
                    WHISPER_BASE_INT8_MODEL_ID,
                    maka_network::Policy::default(),
                    CancellationToken::new(),
                )
                .await
        });
        source.paused_notify.notified().await;
        source.resume_notify.notify_waiters();
        let final_res = resume_handle.await.unwrap().unwrap();
        assert_eq!(final_res.status, "installed");
        assert_eq!(
            *source
                .fetch_counts
                .lock()
                .unwrap()
                .get(WHISPER_BASE_INT8_ENCODER_ASSET_ID)
                .unwrap_or(&0),
            1
        );
        let status = coordinator.status(true).await.unwrap();
        assert!(
            status
                .assets
                .iter()
                .all(|a| a.state == VoiceAssetInstallState::Installed && a.verified)
        );
    }

    #[tokio::test]
    async fn removing_asset_a_preserves_concurrent_downloading_asset_b_staging_file() {
        let root = tempfile::tempdir().unwrap();
        let payload_a = b"silero-vad-installed-bytes-123456".to_vec();
        let payload_b = b"whisper-encoder-downloading-bytes-abcdef".to_vec();

        let mut catalog = VoiceAssetCatalog::new();
        let mut spec_a = test_spec(
            SILERO_VAD_V5_ASSET_ID,
            "vad/silero-vad-v5/silero_vad.onnx",
            &payload_a,
        );
        spec_a.kind = VoiceAssetKind::VadModel;
        catalog.register(spec_a).unwrap();
        catalog
            .register(test_spec(
                WHISPER_BASE_INT8_ENCODER_ASSET_ID,
                "asr/whisper-base-int8/base-encoder.int8.onnx",
                &payload_b,
            ))
            .unwrap();

        let mut payloads = HashMap::new();
        payloads.insert(SILERO_VAD_V5_ASSET_ID.into(), payload_a.clone());
        payloads.insert(WHISPER_BASE_INT8_ENCODER_ASSET_ID.into(), payload_b.clone());
        let mut source = ScriptedAssetSource::new(payloads);
        source.pause_on_id = Some(WHISPER_BASE_INT8_ENCODER_ASSET_ID.into());
        let source = Arc::new(source);
        let coordinator = Arc::new(VoiceAssetsCoordinator::with_root_and_source(
            root.path(),
            catalog,
            source.clone(),
        ));

        // Install asset A first
        coordinator
            .install(
                SILERO_VAD_V5_ASSET_ID,
                maka_network::Policy::default(),
                CancellationToken::new(),
            )
            .await
            .unwrap();

        // Start downloading asset B and pause mid-stream while its .staging file exists
        let coord_b = coordinator.clone();
        let dl_b = tokio::spawn(async move {
            coord_b
                .install(
                    WHISPER_BASE_INT8_ENCODER_ASSET_ID,
                    maka_network::Policy::default(),
                    CancellationToken::new(),
                )
                .await
        });
        source.paused_notify.notified().await;

        let staging_dir = root.path().join(STAGING_DIR_NAME);
        let staging_before: Vec<_> = fs::read_dir(&staging_dir)
            .unwrap()
            .filter_map(Result::ok)
            .collect();
        assert_eq!(staging_before.len(), 1, "asset B staging file must exist");

        // Remove asset A while asset B is downloading — shared in_flight must preserve B's staging file
        let rm_a = coordinator.remove(SILERO_VAD_V5_ASSET_ID).await.unwrap();
        assert_eq!(rm_a.status, "removed");
        assert_eq!(rm_a.freed_bytes, payload_a.len() as u64);

        let staging_after: Vec<_> = fs::read_dir(&staging_dir)
            .unwrap()
            .filter_map(Result::ok)
            .collect();
        assert_eq!(
            staging_after.len(),
            1,
            "remove(A) must not delete concurrent download B's active staging file"
        );

        // Resume asset B and confirm it commits cleanly and passes SHA-256 verification
        source.resume_notify.notify_waiters();
        let res_b = dl_b.await.unwrap().unwrap();
        assert_eq!(res_b.status, "installed");
        let st = coordinator.status(true).await.unwrap();
        let item_b = st
            .assets
            .iter()
            .find(|a| a.id == WHISPER_BASE_INT8_ENCODER_ASSET_ID)
            .unwrap();
        assert_eq!(item_b.state, VoiceAssetInstallState::Installed);
        assert!(item_b.verified);
    }

    #[tokio::test]
    async fn dropping_install_future_triggers_download_cancel_and_releases_reservation() {
        let root = tempfile::tempdir().unwrap();
        let (catalog, payloads) = whisper_bundle_fixture();
        let mut source = ScriptedAssetSource::new(payloads);
        source.pause_on_id = Some(WHISPER_BASE_INT8_ENCODER_ASSET_ID.into());
        let source = Arc::new(source);
        let coordinator = Arc::new(VoiceAssetsCoordinator::with_root_and_source(
            root.path(),
            catalog,
            source.clone(),
        ));

        let observed_cancel_token = Arc::new(AtomicUsize::new(0));
        let mut install_fut = Box::pin(coordinator.install(
            WHISPER_BASE_INT8_ENCODER_ASSET_ID,
            maka_network::Policy::default(),
            CancellationToken::new(),
        ));

        // Drive install_fut until it pauses inside source.fetch()
        let paused = source.paused_notify.notified();
        tokio::select! {
            _ = &mut install_fut => panic!("install should pause before completing"),
            _ = paused => {
                observed_cancel_token.fetch_add(1, Ordering::SeqCst);
            }
        }
        assert_eq!(observed_cancel_token.load(Ordering::SeqCst), 1);

        // Capture the live download CancellationToken before dropping the future
        let live_cancel = {
            let guard = coordinator.active_ops.lock().unwrap();
            match guard.get(WHISPER_BASE_INT8_ENCODER_ASSET_ID) {
                Some(ActiveAssetOp::Downloading { cancel, .. }) => cancel.clone(),
                _ => panic!("expected active Downloading op before drop"),
            }
        };
        assert!(!live_cancel.is_cancelled());

        // Drop the in-flight install future prematurely
        drop(install_fut);

        // Guard drop must synchronously cancel download_cancel and clear active_ops immediately
        assert!(
            live_cancel.is_cancelled(),
            "download_cancel must be triggered synchronously when install future is dropped"
        );
        assert!(
            coordinator.active_ops.lock().unwrap().is_empty(),
            "active_ops reservation must be released immediately on drop"
        );
        // Off-executor blocking staging cleanup must remove the .part file cleanly
        let staging_dir = root.path().join(STAGING_DIR_NAME);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            let leftovers: Vec<_> = if staging_dir.exists() {
                fs::read_dir(&staging_dir)
                    .unwrap()
                    .filter_map(Result::ok)
                    .collect()
            } else {
                Vec::new()
            };
            if leftovers.is_empty() {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "off-executor staging cleanup did not remove leftover files: {leftovers:?}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn install_rejects_unsupported_platform_asset_before_fetching() {
        let root = tempfile::tempdir().unwrap();
        let unsupported_platform = match AssetPlatform::current() {
            Some(AssetPlatform::MacosArm64) => AssetPlatform::WindowsX64,
            _ => AssetPlatform::MacosArm64,
        };
        let payload = b"platform-gated-service-payload".to_vec();
        let mut spec = test_spec("platform-only-asr", "asr/platform-only/model.bin", &payload);
        spec.license = "Apache-2.0".into();
        spec.platform = Some(unsupported_platform);
        let catalog = VoiceAssetCatalog::from_specs([spec]).unwrap();
        let mut payloads = HashMap::new();
        payloads.insert("platform-only-asr".to_owned(), payload);
        let source = Arc::new(ScriptedAssetSource::new(payloads));
        let coordinator =
            VoiceAssetsCoordinator::with_root_and_source(root.path(), catalog, source.clone());

        let err = coordinator
            .install(
                "platform-only-asr",
                maka_network::Policy::default(),
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(
            err.contains("not supported on this platform"),
            "unexpected error: {err}"
        );
        assert!(
            source.fetch_counts.lock().unwrap().is_empty(),
            "unsupported platform install must not hit AssetSource::fetch"
        );
    }

    #[tokio::test]
    async fn remove_qwen3_bundle_cleans_derived_gguf_and_stale_tmp_files() {
        let root = tempfile::tempdir().unwrap();
        let mut payloads = HashMap::new();
        let mut specs = Vec::new();
        for (id, rel, content) in [
            (
                crate::dictation::assets::QWEN3_ASR_0_6B_CONFIG_ASSET_ID,
                crate::dictation::assets::QWEN3_ASR_0_6B_CONFIG_RELATIVE_PATH,
                b"{}".as_slice(),
            ),
            (
                crate::dictation::assets::QWEN3_ASR_0_6B_VOCAB_ASSET_ID,
                crate::dictation::assets::QWEN3_ASR_0_6B_VOCAB_RELATIVE_PATH,
                b"{}".as_slice(),
            ),
            (
                crate::dictation::assets::QWEN3_ASR_0_6B_MERGES_ASSET_ID,
                crate::dictation::assets::QWEN3_ASR_0_6B_MERGES_RELATIVE_PATH,
                b"m".as_slice(),
            ),
            (
                QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID,
                crate::dictation::assets::QWEN3_ASR_0_6B_WEIGHTS_RELATIVE_PATH,
                b"__MINIMAL_ST__".as_slice(),
            ),
        ] {
            let bytes = if content == b"__MINIMAL_ST__" {
                minimal_qwen3_safetensors_bytes()
            } else {
                content.to_vec()
            };
            let mut spec = test_spec(id, rel, &bytes);
            spec.license = "Apache-2.0".into();
            spec.platform = AssetPlatform::current();
            specs.push(spec);
            payloads.insert(id.to_owned(), bytes);
        }
        let catalog = VoiceAssetCatalog::from_specs_allowing_loopback(specs).unwrap();
        let source = Arc::new(ScriptedAssetSource::new(payloads));
        let coordinator =
            VoiceAssetsCoordinator::with_root_and_source(root.path(), catalog, source);

        coordinator
            .install(
                QWEN3_ASR_0_6B_Q8_MODEL_ID,
                maka_network::Policy::default(),
                CancellationToken::new(),
            )
            .await
            .unwrap();

        let gguf_path = root
            .path()
            .join(crate::dictation::assets::QWEN3_ASR_0_6B_Q8_GGUF_RELATIVE_PATH);
        let gguf_sha_path = root
            .path()
            .join(crate::dictation::assets::QWEN3_ASR_0_6B_Q8_GGUF_SHA256_RELATIVE_PATH);
        let qwen_dir = gguf_path.parent().unwrap().to_path_buf();
        let stale_tmp = qwen_dir.join(".qwen3-asr-0.6b-q8_0.gguf.tmp.orphan");
        let existing_gguf_len = fs::metadata(&gguf_path).map(|m| m.len()).unwrap_or(0);
        let existing_sha_len = fs::metadata(&gguf_sha_path).map(|m| m.len()).unwrap_or(0);
        if existing_gguf_len == 0 {
            fs::write(&gguf_path, vec![0u8; 2048]).unwrap();
        }
        let gguf_len = fs::metadata(&gguf_path).unwrap().len();
        fs::write(&stale_tmp, vec![1u8; 256]).unwrap();

        let removed = coordinator
            .remove(QWEN3_ASR_0_6B_Q8_MODEL_ID)
            .await
            .unwrap();
        assert_eq!(removed.status, "removed");
        assert!(!gguf_path.exists());
        assert!(!gguf_sha_path.exists());
        assert!(!stale_tmp.exists());
        assert!(
            !qwen_dir.exists(),
            "empty asr/qwen3-asr-0.6b/ parent directory must be pruned after GGUF removal"
        );
        // All platforms quantize model.safetensors -> qwen3-asr-0.6b-q8_0.gguf and remove raw safetensors.
        let raw_st_len = 0u64;
        assert_eq!(
            removed.freed_bytes,
            2 + 2 + 1 + raw_st_len + gguf_len + existing_sha_len + 256
        );
    }

    fn minimal_qwen3_safetensors_bytes() -> Vec<u8> {
        let embed_bytes = vec![0u8; 32 * 4];
        let header = serde_json::json!({
            "thinker.model.embed_tokens.weight": {
                "dtype": "F32",
                "shape": [1, 32],
                "data_offsets": [0, embed_bytes.len()]
            }
        });
        let header_bytes = serde_json::to_vec(&header).unwrap();
        let mut st_payload = Vec::new();
        st_payload.extend_from_slice(&(header_bytes.len() as u64).to_le_bytes());
        st_payload.extend_from_slice(&header_bytes);
        st_payload.extend_from_slice(&embed_bytes);
        st_payload
    }

    #[tokio::test]
    async fn remove_qwen3_surfaces_error_when_derived_gguf_is_non_regular() {
        let root = tempfile::tempdir().unwrap();
        let st_payload = minimal_qwen3_safetensors_bytes();
        let mut spec = test_spec(
            QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID,
            crate::dictation::assets::QWEN3_ASR_0_6B_WEIGHTS_RELATIVE_PATH,
            &st_payload,
        );
        spec.license = "Apache-2.0".into();
        spec.platform = AssetPlatform::current();
        let catalog = VoiceAssetCatalog::from_specs([spec]).unwrap();
        let coordinator = VoiceAssetsCoordinator::with_root_and_source(
            root.path(),
            catalog,
            Arc::new(ScriptedAssetSource::new(HashMap::new())),
        );

        let gguf_path = root
            .path()
            .join(crate::dictation::assets::QWEN3_ASR_0_6B_Q8_GGUF_RELATIVE_PATH);
        fs::create_dir_all(&gguf_path).unwrap();

        let err = coordinator
            .remove(QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID)
            .await
            .expect_err("non-regular derived GGUF must surface removal error instead of ok");
        assert!(
            err.contains("Refusing to remove non-regular derived Q8_0 GGUF"),
            "unexpected error: {err}"
        );
    }

    #[tokio::test]
    async fn install_qwen3_weights_quantizes_and_deletes_raw_safetensors() {
        let root = tempfile::tempdir().unwrap();
        let st_payload = minimal_qwen3_safetensors_bytes();

        let mut spec = test_spec(
            QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID,
            crate::dictation::assets::QWEN3_ASR_0_6B_WEIGHTS_RELATIVE_PATH,
            &st_payload,
        );
        spec.license = "Apache-2.0".into();
        spec.platform = AssetPlatform::current();

        let catalog = VoiceAssetCatalog::from_specs([spec]).unwrap();
        let mut payloads = HashMap::new();
        payloads.insert(QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID.to_owned(), st_payload);
        let source = Arc::new(ScriptedAssetSource::new(payloads));
        let coordinator =
            VoiceAssetsCoordinator::with_root_and_source(root.path(), catalog, source);

        let installed = coordinator
            .install(
                QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID,
                maka_network::Policy::default(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(installed.status, "installed");

        let raw_st_path = root
            .path()
            .join(crate::dictation::assets::QWEN3_ASR_0_6B_WEIGHTS_RELATIVE_PATH);
        let gguf_path = root
            .path()
            .join(crate::dictation::assets::QWEN3_ASR_0_6B_Q8_GGUF_RELATIVE_PATH);
        let gguf_sha_path = root
            .path()
            .join(crate::dictation::assets::QWEN3_ASR_0_6B_Q8_GGUF_SHA256_RELATIVE_PATH);
        assert!(
            !raw_st_path.exists(),
            "raw safetensors must be deleted after verified Q8_0 GGUF quantization"
        );
        assert!(gguf_path.exists(), "derived Q8_0 GGUF must be published");
        assert!(
            gguf_sha_path.exists(),
            "derived Q8_0 GGUF checksum sidecar must be published"
        );

        // Unverified status query must report verified=false (consistent with other assets).
        let unverified = coordinator
            .status_for_model(Some(QWEN3_ASR_0_6B_Q8_MODEL_ID.into()), false)
            .await
            .unwrap();
        let unverified_item = unverified
            .assets
            .iter()
            .find(|a| a.id == QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID)
            .unwrap();
        assert_eq!(unverified_item.state, VoiceAssetInstallState::Installed);
        assert!(!unverified_item.verified);

        // Verified status query hashes the derived GGUF against its sidecar and reports verified=true.
        let status = coordinator
            .status_for_model(Some(QWEN3_ASR_0_6B_Q8_MODEL_ID.into()), true)
            .await
            .unwrap();
        let item = status
            .assets
            .iter()
            .find(|a| a.id == QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID)
            .unwrap();
        assert_eq!(item.state, VoiceAssetInstallState::Installed);
        assert!(item.verified);
        let gguf_len = fs::metadata(&gguf_path).unwrap().len();
        let sha_len = fs::metadata(&gguf_sha_path).unwrap().len();
        assert_eq!(item.installed_bytes, gguf_len);
        assert_eq!(status.total_disk_bytes, gguf_len + sha_len);

        // Corrupting the final payload byte of the derived GGUF must fail verified status check.
        let mut gguf_bytes = fs::read(&gguf_path).unwrap();
        let last = gguf_bytes.last_mut().unwrap();
        *last ^= 0xFF;
        fs::write(&gguf_path, &gguf_bytes).unwrap();

        let corrupted = coordinator
            .status_for_model(Some(QWEN3_ASR_0_6B_Q8_MODEL_ID.into()), true)
            .await
            .unwrap();
        let corrupted_item = corrupted
            .assets
            .iter()
            .find(|a| a.id == QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID)
            .unwrap();
        assert_eq!(corrupted_item.state, VoiceAssetInstallState::Corrupted);
        assert!(!corrupted_item.verified);
    }

    #[tokio::test]
    async fn cancelled_or_interrupted_qwen3_quantization_never_reports_installed_and_recovers_on_retry()
     {
        // Case A: Raw model.safetensors sitting alone on disk (e.g. after a hard crash
        // before quantization) must NEVER be reported as Installed, and retrying install()
        // must not hit already_ok and must complete quantization cleanly.
        let root = tempfile::tempdir().unwrap();
        let st_payload = minimal_qwen3_safetensors_bytes();
        let mut spec = test_spec(
            QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID,
            crate::dictation::assets::QWEN3_ASR_0_6B_WEIGHTS_RELATIVE_PATH,
            &st_payload,
        );
        spec.license = "Apache-2.0".into();
        spec.platform = AssetPlatform::current();
        let catalog = VoiceAssetCatalog::from_specs([spec]).unwrap();

        let raw_st_path = root
            .path()
            .join(crate::dictation::assets::QWEN3_ASR_0_6B_WEIGHTS_RELATIVE_PATH);
        let gguf_path = root
            .path()
            .join(crate::dictation::assets::QWEN3_ASR_0_6B_Q8_GGUF_RELATIVE_PATH);

        fs::create_dir_all(raw_st_path.parent().unwrap()).unwrap();
        fs::write(&raw_st_path, &st_payload).unwrap();

        let mut payloads = HashMap::new();
        payloads.insert(QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID.to_owned(), st_payload);
        let source = Arc::new(ScriptedAssetSource::new(payloads));
        let coordinator =
            VoiceAssetsCoordinator::with_root_and_source(root.path(), catalog, source);

        let before = coordinator
            .status_for_model(Some(QWEN3_ASR_0_6B_Q8_MODEL_ID.into()), true)
            .await
            .unwrap();
        let before_item = before
            .assets
            .iter()
            .find(|a| a.id == QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID)
            .unwrap();
        assert_eq!(
            before_item.state,
            VoiceAssetInstallState::NotInstalled,
            "raw model.safetensors without derived Q8_0 GGUF must never report Installed"
        );

        let retry_res = coordinator
            .install(
                QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID,
                maka_network::Policy::default(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(retry_res.status, "installed");
        assert!(!raw_st_path.exists());
        assert!(gguf_path.exists());

        let after = coordinator
            .status_for_model(Some(QWEN3_ASR_0_6B_Q8_MODEL_ID.into()), true)
            .await
            .unwrap();
        let after_item = after
            .assets
            .iter()
            .find(|a| a.id == QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID)
            .unwrap();
        assert_eq!(after_item.state, VoiceAssetInstallState::Installed);
        assert!(after_item.verified);

        // Case B: Invalid safetensors payload must fail quantization (never silently skip),
        // delete raw model.safetensors, and report NotInstalled.
        let bad_root = tempfile::tempdir().unwrap();
        let bad_payload = b"not-valid-safetensors-bytes".to_vec();
        let mut bad_spec = test_spec(
            QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID,
            crate::dictation::assets::QWEN3_ASR_0_6B_WEIGHTS_RELATIVE_PATH,
            &bad_payload,
        );
        bad_spec.license = "Apache-2.0".into();
        bad_spec.platform = AssetPlatform::current();
        let bad_catalog = VoiceAssetCatalog::from_specs([bad_spec]).unwrap();
        let mut bad_payloads = HashMap::new();
        bad_payloads.insert(QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID.to_owned(), bad_payload);
        let bad_coordinator = VoiceAssetsCoordinator::with_root_and_source(
            bad_root.path(),
            bad_catalog,
            Arc::new(ScriptedAssetSource::new(bad_payloads)),
        );
        let bad_err = bad_coordinator
            .install(
                QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID,
                maka_network::Policy::default(),
                CancellationToken::new(),
            )
            .await
            .expect_err("invalid safetensors must fail quantization instead of silently skipping");
        assert!(!bad_err.is_empty());
        assert!(
            !bad_root
                .path()
                .join(crate::dictation::assets::QWEN3_ASR_0_6B_WEIGHTS_RELATIVE_PATH)
                .exists(),
            "failed quantization must clean up raw model.safetensors"
        );
        let bad_status = bad_coordinator
            .status_for_model(Some(QWEN3_ASR_0_6B_Q8_MODEL_ID.into()), true)
            .await
            .unwrap();
        let bad_item = bad_status
            .assets
            .iter()
            .find(|a| a.id == QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID)
            .unwrap();
        assert_eq!(bad_item.state, VoiceAssetInstallState::NotInstalled);

        // Case C: Real cancellation during multi-tensor quantization cleans up raw
        // model.safetensors + partial temps, reports NotInstalled, and recovers on retry.
        let cancel_root = tempfile::tempdir().unwrap();
        let mut multi_header = serde_json::Map::new();
        let mut multi_data = Vec::new();
        for idx in 0..256usize {
            let start = multi_data.len();
            multi_data.extend(std::iter::repeat_n(0u8, 64 * 64 * 4));
            let end = multi_data.len();
            let name = if idx == 0 {
                "thinker.model.embed_tokens.weight".to_owned()
            } else {
                format!("thinker.model.layers.{idx}.weight")
            };
            multi_header.insert(
                name,
                serde_json::json!({
                    "dtype": "F32",
                    "shape": [64, 64],
                    "data_offsets": [start, end]
                }),
            );
        }
        let multi_header_bytes =
            serde_json::to_vec(&serde_json::Value::Object(multi_header)).unwrap();
        let mut multi_st = Vec::new();
        multi_st.extend_from_slice(&(multi_header_bytes.len() as u64).to_le_bytes());
        multi_st.extend_from_slice(&multi_header_bytes);
        multi_st.extend_from_slice(&multi_data);

        let mut multi_spec = test_spec(
            QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID,
            crate::dictation::assets::QWEN3_ASR_0_6B_WEIGHTS_RELATIVE_PATH,
            &multi_st,
        );
        multi_spec.license = "Apache-2.0".into();
        multi_spec.platform = AssetPlatform::current();
        let multi_catalog = VoiceAssetCatalog::from_specs([multi_spec]).unwrap();
        let mut multi_payloads = HashMap::new();
        multi_payloads.insert(QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID.to_owned(), multi_st);
        let cancel_coordinator = Arc::new(VoiceAssetsCoordinator::with_root_and_source(
            cancel_root.path(),
            multi_catalog,
            Arc::new(ScriptedAssetSource::new(multi_payloads)),
        ));
        let cancel_raw_st = cancel_root
            .path()
            .join(crate::dictation::assets::QWEN3_ASR_0_6B_WEIGHTS_RELATIVE_PATH);
        let cancel_gguf = cancel_root
            .path()
            .join(crate::dictation::assets::QWEN3_ASR_0_6B_Q8_GGUF_RELATIVE_PATH);

        let tok = CancellationToken::new();
        let tok_watcher = tok.clone();
        let watch_raw_st = cancel_raw_st.clone();
        let watcher = tokio::spawn(async move {
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
            while !watch_raw_st.exists() && tokio::time::Instant::now() < deadline {
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
            tok_watcher.cancel();
        });
        let cancel_res = cancel_coordinator
            .install(
                QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID,
                maka_network::Policy::default(),
                tok,
            )
            .await
            .unwrap();
        watcher.await.unwrap();

        assert_eq!(
            cancel_res.status, "cancelled",
            "cancelling during multi-tensor quantization must deterministically return cancelled"
        );
        assert!(
            !cancel_raw_st.exists(),
            "cancelled quantization must clean up raw safetensors"
        );
        assert!(
            !cancel_gguf.exists(),
            "cancelled quantization must not publish GGUF"
        );
        let mid = cancel_coordinator
            .status_for_model(Some(QWEN3_ASR_0_6B_Q8_MODEL_ID.into()), true)
            .await
            .unwrap();
        let mid_item = mid
            .assets
            .iter()
            .find(|a| a.id == QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID)
            .unwrap();
        assert_eq!(mid_item.state, VoiceAssetInstallState::NotInstalled);

        let recovered = cancel_coordinator
            .install(
                QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID,
                maka_network::Policy::default(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(recovered.status, "installed");
        assert!(!cancel_raw_st.exists());
        assert!(cancel_gguf.exists());
    }

    #[tokio::test]
    async fn missing_gguf_sha256_sidecar_fails_closed_and_recovers_on_retry() {
        let root = tempfile::tempdir().unwrap();
        let st_payload = minimal_qwen3_safetensors_bytes();
        let mut spec = test_spec(
            QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID,
            crate::dictation::assets::QWEN3_ASR_0_6B_WEIGHTS_RELATIVE_PATH,
            &st_payload,
        );
        spec.license = "Apache-2.0".into();
        spec.platform = AssetPlatform::current();
        let catalog = VoiceAssetCatalog::from_specs([spec]).unwrap();

        let mut payloads = HashMap::new();
        payloads.insert(
            QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID.to_owned(),
            st_payload.clone(),
        );
        let coordinator = VoiceAssetsCoordinator::with_root_and_source(
            root.path(),
            catalog.clone(),
            Arc::new(ScriptedAssetSource::new(payloads)),
        );

        let installed = coordinator
            .install(
                QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID,
                maka_network::Policy::default(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(installed.status, "installed");

        let raw_st_path = root
            .path()
            .join(crate::dictation::assets::QWEN3_ASR_0_6B_WEIGHTS_RELATIVE_PATH);
        let gguf_path = root
            .path()
            .join(crate::dictation::assets::QWEN3_ASR_0_6B_Q8_GGUF_RELATIVE_PATH);
        let gguf_sha_path = root
            .path()
            .join(crate::dictation::assets::QWEN3_ASR_0_6B_Q8_GGUF_SHA256_RELATIVE_PATH);

        // Simulate missing .sha256 sidecar alongside a leaked raw safetensors file.
        fs::remove_file(&gguf_sha_path).unwrap();
        fs::write(&raw_st_path, &st_payload).unwrap();

        // VoiceAssetManager::verify() and status(..., true) must both fail closed.
        let manager = coordinator
            .build_manager(maka_network::Policy::default())
            .unwrap();
        let verify_res = manager.verify(QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID).unwrap();
        assert!(
            !verify_res.valid,
            "verify() must fail closed when .sha256 sidecar is missing"
        );
        let status = coordinator
            .status_for_model(Some(QWEN3_ASR_0_6B_Q8_MODEL_ID.into()), true)
            .await
            .unwrap();
        let item = status
            .assets
            .iter()
            .find(|a| a.id == QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID)
            .unwrap();
        assert_eq!(item.state, VoiceAssetInstallState::Corrupted);
        assert!(!item.verified);

        // Retry install() must NOT hit already_ok: it must republish GGUF + sidecar and delete raw safetensors.
        let retried = coordinator
            .install(
                QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID,
                maka_network::Policy::default(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(retried.status, "installed");
        assert!(gguf_path.exists());
        assert!(gguf_sha_path.exists());
        assert!(
            !raw_st_path.exists(),
            "retry install must clean up leaked raw model.safetensors"
        );
        assert!(
            manager
                .verify(QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID)
                .unwrap()
                .valid
        );
    }

    #[tokio::test]
    async fn dropped_quantizing_install_holds_active_ops_until_cleanup_finishes() {
        let root = tempfile::tempdir().unwrap();
        let mut multi_header = serde_json::Map::new();
        let mut multi_data = Vec::new();
        for idx in 0..256usize {
            let start = multi_data.len();
            multi_data.extend(std::iter::repeat_n(0u8, 64 * 64 * 4));
            let end = multi_data.len();
            let name = if idx == 0 {
                "thinker.model.embed_tokens.weight".to_owned()
            } else {
                format!("thinker.model.layers.{idx}.weight")
            };
            multi_header.insert(
                name,
                serde_json::json!({
                    "dtype": "F32",
                    "shape": [64, 64],
                    "data_offsets": [start, end]
                }),
            );
        }
        let header_bytes = serde_json::to_vec(&serde_json::Value::Object(multi_header)).unwrap();
        let mut multi_st = Vec::new();
        multi_st.extend_from_slice(&(header_bytes.len() as u64).to_le_bytes());
        multi_st.extend_from_slice(&header_bytes);
        multi_st.extend_from_slice(&multi_data);

        let mut spec = test_spec(
            QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID,
            crate::dictation::assets::QWEN3_ASR_0_6B_WEIGHTS_RELATIVE_PATH,
            &multi_st,
        );
        spec.license = "Apache-2.0".into();
        spec.platform = AssetPlatform::current();
        let catalog = VoiceAssetCatalog::from_specs([spec]).unwrap();
        let mut payloads = HashMap::new();
        payloads.insert(QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID.to_owned(), multi_st);
        let coordinator = Arc::new(VoiceAssetsCoordinator::with_root_and_source(
            root.path(),
            catalog,
            Arc::new(ScriptedAssetSource::new(payloads)),
        ));
        let raw_st_path = root
            .path()
            .join(crate::dictation::assets::QWEN3_ASR_0_6B_WEIGHTS_RELATIVE_PATH);
        let gguf_path = root
            .path()
            .join(crate::dictation::assets::QWEN3_ASR_0_6B_Q8_GGUF_RELATIVE_PATH);

        // Start Install A and drop its future as soon as raw model.safetensors appears
        // (i.e. while spawn_blocking quantization is actively running).
        let coord_a = coordinator.clone();
        let handle_a = tokio::spawn(async move {
            coord_a
                .install(
                    QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID,
                    maka_network::Policy::default(),
                    CancellationToken::new(),
                )
                .await
        });
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while !raw_st_path.exists() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
        handle_a.abort();
        let _ = handle_a.await;

        // Immediately retry Install B until Install A's blocking cleanup releases active_ops.
        // Any attempt during A's cleanup must be cleanly rejected with "already downloading"
        // (never racing on shared files), and once A finishes cleanup, B succeeds cleanly.
        let retry_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            match coordinator
                .install(
                    QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID,
                    maka_network::Policy::default(),
                    CancellationToken::new(),
                )
                .await
            {
                Ok(res) => {
                    assert_eq!(res.status, "installed");
                    break;
                }
                Err(err) if err.contains("already downloading") => {
                    assert!(
                        tokio::time::Instant::now() < retry_deadline,
                        "active_ops reservation leaked after aborted quantization"
                    );
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
                Err(err) => panic!("unexpected Install B error during/after A abort: {err}"),
            }
        }
        assert!(!raw_st_path.exists());
        assert!(gguf_path.exists());
        let final_status = coordinator
            .status_for_model(Some(QWEN3_ASR_0_6B_Q8_MODEL_ID.into()), true)
            .await
            .unwrap();
        let item = final_status
            .assets
            .iter()
            .find(|a| a.id == QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID)
            .unwrap();
        assert_eq!(item.state, VoiceAssetInstallState::Installed);
        assert!(item.verified);
    }

    #[tokio::test]
    async fn remove_and_reinstall_qwen3_synchronously_unload_cached_engine_before_file_mutation() {
        use super::super::qwen3_asr::{Qwen3AsrWorker, Qwen3InferenceBackend};
        use std::sync::atomic::{AtomicBool, Ordering};

        struct OpenHandleBackend {
            _held_file: std::fs::File,
            dropped: Arc<AtomicBool>,
        }
        impl Drop for OpenHandleBackend {
            fn drop(&mut self) {
                self.dropped.store(true, Ordering::SeqCst);
            }
        }
        impl Qwen3InferenceBackend for OpenHandleBackend {
            fn open_session(&mut self, _: u64, _: Option<String>, _: bool) {}
            fn feed_session(
                &mut self,
                _: u64,
                _: &[i16],
                _: &CancellationToken,
            ) -> Result<Option<String>, VoiceError> {
                Ok(None)
            }
            fn flush_session_endpoint(
                &mut self,
                _: u64,
                _: &CancellationToken,
            ) -> Result<Option<String>, VoiceError> {
                Ok(None)
            }
            fn finish_session(
                &mut self,
                _: u64,
                _: &CancellationToken,
            ) -> Result<String, VoiceError> {
                Ok(String::new())
            }
            fn close_session(&mut self, _: u64) {}
            fn transcribe_pcm16(
                &mut self,
                _: &[i16],
                _: Option<&str>,
                _: &CancellationToken,
            ) -> Result<String, VoiceError> {
                Ok("ok".into())
            }
        }

        let root = tempfile::tempdir().unwrap();
        let st_payload = minimal_qwen3_safetensors_bytes();
        let mut spec = test_spec(
            QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID,
            crate::dictation::assets::QWEN3_ASR_0_6B_WEIGHTS_RELATIVE_PATH,
            &st_payload,
        );
        spec.license = "Apache-2.0".into();
        spec.platform = None;
        let catalog = VoiceAssetCatalog::from_specs([spec]).unwrap();
        let mut payloads = HashMap::new();
        payloads.insert(QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID.to_owned(), st_payload);
        let coordinator = VoiceAssetsCoordinator::with_root_and_source(
            root.path(),
            catalog,
            Arc::new(ScriptedAssetSource::new(payloads)),
        );

        let gguf_path = root
            .path()
            .join(crate::dictation::assets::QWEN3_ASR_0_6B_Q8_GGUF_RELATIVE_PATH);

        // Helper to mount a warm cached Qwen3AsrEngine holding an open File handle to the GGUF.
        let install_and_warm_cached_engine = |coord: &VoiceAssetsCoordinator,
                                              path: std::path::PathBuf|
         -> (Arc<AtomicBool>, Arc<Qwen3AsrEngine>) {
            let dropped = Arc::new(AtomicBool::new(false));
            let dropped_w = dropped.clone();
            let worker = Qwen3AsrWorker::spawn_with_loader(move |_| {
                let file = std::fs::File::open(&path).expect("open derived GGUF");
                Ok(OpenHandleBackend {
                    _held_file: file,
                    dropped: dropped_w.clone(),
                })
            });
            let engine = Arc::new(Qwen3AsrEngine::with_worker(worker));
            *coord.cached_qwen3_engine.lock().unwrap() =
                Some((QWEN3_ASR_0_6B_Q8_MODEL_ID.to_owned(), engine.clone()));
            (dropped, engine)
        };

        // 1. Initial install produces derived Q8_0 GGUF.
        let initial = coordinator
            .install(
                QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID,
                maka_network::Policy::default(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(initial.status, "installed");
        assert!(gguf_path.exists());

        // 2. Warm the cached engine (opening a live handle on gguf_path), corrupt the sidecar
        //    so reinstall/repair must re-quantize and rename over gguf_path, and verify the
        //    cached backend is synchronously dropped before reinstall finishes.
        let (reinstall_dropped, reinstall_engine) =
            install_and_warm_cached_engine(&coordinator, gguf_path.clone());
        let mut wav = Vec::new();
        // Minimal valid 16kHz mono PCM16 WAV (4 samples)
        let data_bytes = 8u32;
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&16_000u32.to_le_bytes());
        wav.extend_from_slice(&32_000u32.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_bytes.to_le_bytes());
        wav.extend_from_slice(&[0u8; 8]);
        assert_eq!(
            reinstall_engine
                .transcribe_wav(wav.clone(), None, CancellationToken::new())
                .await
                .unwrap(),
            "ok"
        );
        assert!(!reinstall_dropped.load(Ordering::SeqCst));

        // Corrupt checksum sidecar to force full re-quantization + rename over gguf_path.
        let gguf_sha_path = root
            .path()
            .join(crate::dictation::assets::QWEN3_ASR_0_6B_Q8_GGUF_SHA256_RELATIVE_PATH);
        std::fs::write(
            &gguf_sha_path,
            "deadbeef
",
        )
        .unwrap();

        let repaired = coordinator
            .install(
                QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID,
                maka_network::Policy::default(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(repaired.status, "installed");
        assert!(
            reinstall_dropped.load(Ordering::SeqCst),
            "reinstall must synchronously unload cached Qwen3 backend before replacing GGUF"
        );
        assert!(coordinator.cached_qwen3_engine.lock().unwrap().is_none());

        // 3. Warm a new cached engine holding gguf_path, then remove() and verify backend is
        //    synchronously dropped and gguf_path is cleanly deleted.
        let (remove_dropped, remove_engine) =
            install_and_warm_cached_engine(&coordinator, gguf_path.clone());
        assert_eq!(
            remove_engine
                .transcribe_wav(wav, None, CancellationToken::new())
                .await
                .unwrap(),
            "ok"
        );
        assert!(!remove_dropped.load(Ordering::SeqCst));

        let removed = coordinator
            .remove(QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID)
            .await
            .unwrap();
        assert_eq!(removed.status, "removed");
        assert!(
            remove_dropped.load(Ordering::SeqCst),
            "remove must synchronously unload cached Qwen3 backend before unlinking GGUF"
        );
        assert!(!gguf_path.exists());
    }

    #[tokio::test]
    async fn transcribe_local_wav_rejects_while_qwen3_active_op_is_reserved_without_recaching() {
        let root = tempfile::tempdir().unwrap();
        let st_payload = minimal_qwen3_safetensors_bytes();
        let make_qwen_spec = |id: &str, rel: &str, bytes: &[u8]| {
            let mut s = test_spec(id, rel, bytes);
            s.license = "Apache-2.0".into();
            s.platform = None;
            s
        };
        let specs = [
            make_qwen_spec(
                crate::dictation::assets::QWEN3_ASR_0_6B_CONFIG_ASSET_ID,
                crate::dictation::assets::QWEN3_ASR_0_6B_CONFIG_RELATIVE_PATH,
                b"{}",
            ),
            make_qwen_spec(
                crate::dictation::assets::QWEN3_ASR_0_6B_VOCAB_ASSET_ID,
                crate::dictation::assets::QWEN3_ASR_0_6B_VOCAB_RELATIVE_PATH,
                b"{}",
            ),
            make_qwen_spec(
                crate::dictation::assets::QWEN3_ASR_0_6B_MERGES_ASSET_ID,
                crate::dictation::assets::QWEN3_ASR_0_6B_MERGES_RELATIVE_PATH,
                b"
",
            ),
            make_qwen_spec(
                QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID,
                crate::dictation::assets::QWEN3_ASR_0_6B_WEIGHTS_RELATIVE_PATH,
                &st_payload,
            ),
        ];
        let mut payloads = HashMap::new();
        payloads.insert(
            crate::dictation::assets::QWEN3_ASR_0_6B_CONFIG_ASSET_ID.to_owned(),
            b"{}".to_vec(),
        );
        payloads.insert(
            crate::dictation::assets::QWEN3_ASR_0_6B_VOCAB_ASSET_ID.to_owned(),
            b"{}".to_vec(),
        );
        payloads.insert(
            crate::dictation::assets::QWEN3_ASR_0_6B_MERGES_ASSET_ID.to_owned(),
            b"
"
            .to_vec(),
        );
        payloads.insert(QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID.to_owned(), st_payload);
        let coordinator = VoiceAssetsCoordinator::with_root_and_source(
            root.path(),
            VoiceAssetCatalog::from_specs(specs).unwrap(),
            Arc::new(ScriptedAssetSource::new(payloads)),
        );
        let installed = coordinator
            .install(
                QWEN3_ASR_0_6B_Q8_MODEL_ID,
                maka_network::Policy::default(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(installed.status, "installed");

        // Simulate an in-progress remove/reinstall reservation on Qwen3 weights.
        coordinator.active_ops.lock().unwrap().insert(
            QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID.to_owned(),
            ActiveAssetOp::Removing,
        );

        let err = coordinator
            .transcribe_local_wav(
                vec![0u8; 44],
                Some(QWEN3_ASR_0_6B_Q8_MODEL_ID),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        match err {
            TranscriptionError::Transport { code, message } => {
                assert_eq!(code, "dictation_local_asr_unavailable");
                assert!(message.contains("currently being updated or removed"));
            }
            other => panic!("expected Transport unavailable error, got {other:?}"),
        }
        assert!(
            coordinator.cached_qwen3_engine.lock().unwrap().is_none(),
            "transcribe_local_wav must not re-cache Qwen3 engine while active_ops holds Qwen3"
        );
    }

    #[tokio::test]
    async fn whisper_small_bundle_install_status_remove_and_engine_reconciliation() {
        use crate::dictation::assets::{
            WHISPER_SMALL_INT8_DECODER_ASSET_ID, WHISPER_SMALL_INT8_ENCODER_ASSET_ID,
            WHISPER_SMALL_INT8_TOKENS_ASSET_ID,
        };
        use maka_agent_facts::configuration::policy::DictationTarget;

        let enc = b"whisper-small-encoder-bytes-0123456789".to_vec();
        let dec = b"whisper-small-decoder-bytes-abcdefghij".to_vec();
        let tok = b"whisper-small-tokens-bytes-klmnopqrst".to_vec();
        let mut catalog = VoiceAssetCatalog::new();
        catalog
            .register(test_spec(
                WHISPER_SMALL_INT8_ENCODER_ASSET_ID,
                "asr/whisper-small-int8/small-encoder.int8.onnx",
                &enc,
            ))
            .unwrap();
        catalog
            .register(test_spec(
                WHISPER_SMALL_INT8_DECODER_ASSET_ID,
                "asr/whisper-small-int8/small-decoder.int8.onnx",
                &dec,
            ))
            .unwrap();
        catalog
            .register(test_spec(
                WHISPER_SMALL_INT8_TOKENS_ASSET_ID,
                "asr/whisper-small-int8/small-tokens.txt",
                &tok,
            ))
            .unwrap();
        let mut payloads = HashMap::new();
        payloads.insert(WHISPER_SMALL_INT8_ENCODER_ASSET_ID.into(), enc.clone());
        payloads.insert(WHISPER_SMALL_INT8_DECODER_ASSET_ID.into(), dec.clone());
        payloads.insert(WHISPER_SMALL_INT8_TOKENS_ASSET_ID.into(), tok.clone());

        let root = tempfile::tempdir().unwrap();
        let source = Arc::new(ScriptedAssetSource::new(payloads));
        let coordinator =
            VoiceAssetsCoordinator::with_root_and_source(root.path(), catalog, source);

        // Before install, transcribe_local_wav fails fast with an actionable Whisper Small error.
        let err = coordinator
            .transcribe_local_wav(
                vec![0u8; 64],
                Some(WHISPER_SMALL_INT8_MODEL_ID),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        match err {
            TranscriptionError::Transport { code, message } => {
                assert_eq!(code, "dictation_local_asr_unavailable");
                assert!(
                    message.contains("Whisper Small"),
                    "expected Whisper Small prompt, got: {message}"
                );
            }
            other => panic!("unexpected error variant: {other:?}"),
        }

        // Install bundle by model ID.
        let installed = coordinator
            .install(
                WHISPER_SMALL_INT8_MODEL_ID,
                maka_network::Policy::default(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(installed.status, "installed");

        let status = coordinator
            .status_for_model(Some(WHISPER_SMALL_INT8_MODEL_ID.into()), true)
            .await
            .unwrap();
        assert_eq!(status.local_asr.model_id, WHISPER_SMALL_INT8_MODEL_ID);
        assert!(status.local_asr.assets_ready);

        // Seed cached whisper engine for Base, then verify switching to Small evicts it,
        // staying on Small keeps it, and switching back to Base evicts Small.
        let manager = coordinator
            .build_manager(maka_network::Policy::default())
            .unwrap();
        *coordinator.cached_whisper_engine.lock().unwrap() = Some((
            WHISPER_BASE_INT8_MODEL_ID.into(),
            Arc::new(LocalWhisperEngine::from_asset_manager_for_model(
                manager.clone(),
                WHISPER_BASE_INT8_MODEL_ID,
            )),
        ));
        coordinator.reconcile_cached_engines_for_target(Some(&DictationTarget::LocalNative {
            model_id: Some(WHISPER_SMALL_INT8_MODEL_ID.into()),
        }));
        assert!(
            coordinator.cached_whisper_engine.lock().unwrap().is_none(),
            "switching from whisper-base-int8 to whisper-small-int8 must evict cached Base engine"
        );

        *coordinator.cached_whisper_engine.lock().unwrap() = Some((
            WHISPER_SMALL_INT8_MODEL_ID.into(),
            Arc::new(LocalWhisperEngine::from_asset_manager_for_model(
                manager,
                WHISPER_SMALL_INT8_MODEL_ID,
            )),
        ));
        coordinator.reconcile_cached_engines_for_target(Some(&DictationTarget::LocalNative {
            model_id: Some(WHISPER_SMALL_INT8_MODEL_ID.into()),
        }));
        assert!(
            coordinator.cached_whisper_engine.lock().unwrap().is_some(),
            "staying on whisper-small-int8 must retain cached Small engine"
        );
        coordinator.reconcile_cached_engines_for_target(Some(&DictationTarget::LocalNative {
            model_id: Some(WHISPER_BASE_INT8_MODEL_ID.into()),
        }));
        assert!(
            coordinator.cached_whisper_engine.lock().unwrap().is_none(),
            "switching from whisper-small-int8 to whisper-base-int8 must evict cached Small engine"
        );

        // Remove bundle by model ID reclaims all 3 assets.
        let removed = coordinator
            .remove(WHISPER_SMALL_INT8_MODEL_ID)
            .await
            .unwrap();
        assert_eq!(removed.status, "removed");
        assert_eq!(
            removed.freed_bytes,
            (enc.len() + dec.len() + tok.len()) as u64
        );
    }

    #[test]
    fn has_active_op_for_model_uses_registry_for_whisper_small_base_and_qwen3() {
        use crate::dictation::assets::{
            WHISPER_BASE_INT8_ENCODER_ASSET_ID, WHISPER_SMALL_INT8_ENCODER_ASSET_ID,
        };

        let mut ops = HashMap::new();
        ops.insert(
            WHISPER_SMALL_INT8_ENCODER_ASSET_ID.to_owned(),
            ActiveAssetOp::Removing,
        );
        assert!(VoiceAssetsCoordinator::has_active_op_for_model_locked(
            &ops,
            WHISPER_SMALL_INT8_MODEL_ID
        ));
        assert!(!VoiceAssetsCoordinator::has_active_op_for_model_locked(
            &ops,
            WHISPER_BASE_INT8_MODEL_ID
        ));
        assert!(!VoiceAssetsCoordinator::has_active_op_for_model_locked(
            &ops,
            QWEN3_ASR_0_6B_Q8_MODEL_ID
        ));

        ops.clear();
        ops.insert(ONNX_RUNTIME_ASSET_ID.to_owned(), ActiveAssetOp::Removing);
        assert!(VoiceAssetsCoordinator::has_active_op_for_model_locked(
            &ops,
            WHISPER_BASE_INT8_MODEL_ID
        ));
        assert!(VoiceAssetsCoordinator::has_active_op_for_model_locked(
            &ops,
            WHISPER_SMALL_INT8_MODEL_ID
        ));
        assert!(!VoiceAssetsCoordinator::has_active_op_for_model_locked(
            &ops,
            QWEN3_ASR_0_6B_Q8_MODEL_ID
        ));

        ops.clear();
        ops.insert(
            WHISPER_BASE_INT8_ENCODER_ASSET_ID.to_owned(),
            ActiveAssetOp::Removing,
        );
        assert!(VoiceAssetsCoordinator::has_active_op_for_model_locked(
            &ops,
            WHISPER_BASE_INT8_MODEL_ID
        ));
        assert!(!VoiceAssetsCoordinator::has_active_op_for_model_locked(
            &ops,
            WHISPER_SMALL_INT8_MODEL_ID
        ));
    }

    #[tokio::test]
    async fn unload_qwen3_engine_and_wait_prevents_cloned_arc_from_reopening_backend() {
        use super::super::qwen3_asr::{Qwen3AsrWorker, Qwen3InferenceBackend};
        use std::sync::atomic::{AtomicUsize, Ordering};

        let loads = Arc::new(AtomicUsize::new(0));
        let drops = Arc::new(AtomicUsize::new(0));

        struct CountingBackend {
            drops: Arc<AtomicUsize>,
        }
        impl Drop for CountingBackend {
            fn drop(&mut self) {
                self.drops.fetch_add(1, Ordering::SeqCst);
            }
        }
        impl Qwen3InferenceBackend for CountingBackend {
            fn open_session(&mut self, _: u64, _: Option<String>, _: bool) {}
            fn feed_session(
                &mut self,
                _: u64,
                _: &[i16],
                _: &CancellationToken,
            ) -> Result<Option<String>, VoiceError> {
                Ok(None)
            }
            fn flush_session_endpoint(
                &mut self,
                _: u64,
                _: &CancellationToken,
            ) -> Result<Option<String>, VoiceError> {
                Ok(None)
            }
            fn finish_session(
                &mut self,
                _: u64,
                _: &CancellationToken,
            ) -> Result<String, VoiceError> {
                Ok("ok".into())
            }
            fn close_session(&mut self, _: u64) {}
            fn transcribe_pcm16(
                &mut self,
                _: &[i16],
                _: Option<&str>,
                _: &CancellationToken,
            ) -> Result<String, VoiceError> {
                Ok("ok".into())
            }
        }

        let root = tempfile::tempdir().unwrap();
        let coordinator = VoiceAssetsCoordinator::with_root_and_source(
            root.path(),
            VoiceAssetCatalog::new(),
            Arc::new(ScriptedAssetSource::new(HashMap::new())),
        );
        let l = loads.clone();
        let d = drops.clone();
        let worker = Qwen3AsrWorker::spawn_with_loader_and_idle_timeout(
            move |_cancel| {
                l.fetch_add(1, Ordering::SeqCst);
                Ok(CountingBackend { drops: d.clone() })
            },
            None,
        );
        let engine = Arc::new(Qwen3AsrEngine::with_worker(worker));
        *coordinator.cached_qwen3_engine.lock().unwrap() =
            Some((QWEN3_ASR_0_6B_Q8_MODEL_ID.to_owned(), engine.clone()));

        // Simulate a stale Arc cloned by a concurrent transcribe_local_wav before unload.
        let stale = engine.clone();
        engine
            .transcribe_pcm16(vec![1i16; 160], None, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(loads.load(Ordering::SeqCst), 1);

        // unload_qwen3_engine_and_wait must permanently shut down the taken worker.
        coordinator.unload_qwen3_engine_and_wait().await;
        assert_eq!(drops.load(Ordering::SeqCst), 1);
        assert!(coordinator.cached_qwen3_engine.lock().unwrap().is_none());

        // Stale Arc cannot reopen the backend afterward.
        let err = stale
            .transcribe_pcm16(vec![1i16; 160], None, CancellationToken::new())
            .await
            .unwrap_err();
        assert!(matches!(err, VoiceError::Backend(msg) if msg.contains("shut down")));
        assert_eq!(loads.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn builtin_local_llm_install_syncs_connection_and_dictation_polish_loopback_target() {
        use crate::dictation::assets::{QWEN3_0_6B_Q4KM_ASSET_ID, QWEN3_0_6B_Q4KM_RELATIVE_PATH};
        use sha2::{Digest, Sha256};
        use tempfile::TempDir;

        let root = TempDir::new().unwrap();
        let mirror = TempDir::new().unwrap();
        let payload = b"synthetic-local-gguf-payload-for-sync-test";
        let sha = hex::encode(Sha256::digest(payload));

        let llm_spec = VoiceAssetSpec {
            id: QWEN3_0_6B_Q4KM_ASSET_ID.into(),
            kind: VoiceAssetKind::LlmModel,
            display_name: "Qwen3 0.6B (Fast)".into(),
            version: "test".into(),
            license: "Apache-2.0".into(),
            relative_path: QWEN3_0_6B_Q4KM_RELATIVE_PATH.into(),
            download_url: "https://example.invalid/qwen3-0.6b.gguf".into(),
            sha256: sha,
            expected_bytes: payload.len() as u64,
            platform: None,
            archive_extract: None,
        };
        let mirror_file = mirror.path().join(&llm_spec.relative_path);
        std::fs::create_dir_all(mirror_file.parent().unwrap()).unwrap();
        std::fs::write(&mirror_file, payload).unwrap();

        let catalog = VoiceAssetCatalog::from_specs([llm_spec.clone()]).unwrap();
        let coordinator = VoiceAssetsCoordinator::with_root_and_source(
            root.path().to_path_buf(),
            catalog,
            Arc::new(LocalFileAssetSource::new(mirror.path().to_path_buf())),
        );

        let store_tmp = TempDir::new().unwrap();
        let namespaces = maka_event_log::root::RootNamespaces {
            ownership: store_tmp.path().join("owners"),
            control: store_tmp.path().join("control"),
        };
        let owner = Arc::new(
            maka_event_log::root::RootOwner::create(&store_tmp.path().join("root"), &namespaces)
                .unwrap(),
        );
        let store = maka_config::ConfigurationStore::for_root(owner)
            .await
            .unwrap();

        // Install LLM asset and sync Built-in Local connection
        let res = coordinator
            .install(
                QWEN3_0_6B_Q4KM_ASSET_ID,
                maka_network::Policy::default(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(res.status, "installed");

        let conn_id = crate::connections::sync_builtin_local_connection(&store, &coordinator)
            .await
            .expect("sync should succeed")
            .expect("sync should create Built-in Local connection");

        let catalog_snap = store.catalog().await.unwrap();
        let conn = catalog_snap
            .connections
            .iter()
            .find(|c| c.connection_id == conn_id)
            .expect("Built-in Local connection present");
        assert!(conn.enabled);
        assert_eq!(conn.enabled_model_ids, vec![QWEN3_0_6B_Q4KM_ASSET_ID]);
        assert_eq!(conn.provider.package_id, maka_providers::builtin_local::ID);

        // Point dictation polish at Built-in Local and confirm pure-offline loopback summary
        let rp = store.runtime_policy().await.unwrap();
        let mut policy = rp.policy;
        policy.dictation.polish.enabled = true;
        policy.dictation.polish.connection_id = Some(conn_id.clone());
        policy.dictation.polish.model_id = Some(QWEN3_0_6B_Q4KM_ASSET_ID.into());
        store
            .replace_runtime_policy(rp.revision, policy)
            .await
            .unwrap();

        let d_status = crate::dictation::dictation_status_with_assets(&store, Some(&coordinator))
            .await
            .unwrap();
        let polish_target = d_status.polish_target.expect("polish target resolved");
        assert_eq!(polish_target.connection_id, conn_id);
        assert_eq!(polish_target.model_id, QWEN3_0_6B_Q4KM_ASSET_ID);
        assert!(polish_target.is_loopback);
        assert!(polish_target.is_builtin_local);

        // Read-only voice_assets_status must never mutate catalog revision or connection state.
        let rev_before_status = store.catalog().await.unwrap().revision;
        let status_json = crate::connections::voice_assets_status(
            &store,
            &coordinator,
            serde_json::json!({ "verify": false }),
        )
        .await
        .unwrap();
        assert_eq!(
            status_json["builtinLocalConnectionId"].as_str(),
            Some(conn_id.as_str())
        );
        assert_eq!(store.catalog().await.unwrap().revision, rev_before_status);

        // Transient asset inspection errors (e.g., unreadable/non-dir root) must fail closed
        // and NEVER silently disable an existing Built-in Local connection.
        let broken_dir = TempDir::new().unwrap();
        let broken_file = broken_dir.path().join("not-a-dir");
        std::fs::write(&broken_file, b"file").unwrap();
        let broken_coord = VoiceAssetsCoordinator::with_root_and_source(
            broken_file,
            VoiceAssetCatalog::builtin(),
            Arc::new(LocalFileAssetSource::new(mirror.path().to_path_buf())),
        );
        let err = crate::connections::sync_builtin_local_connection(&store, &broken_coord)
            .await
            .expect_err("transient inspection error must fail closed");
        assert!(!err.is_empty());
        let still_enabled = store
            .catalog()
            .await
            .unwrap()
            .connections
            .into_iter()
            .find(|c| c.connection_id == conn_id)
            .unwrap();
        assert!(
            still_enabled.enabled,
            "transient error must not disable Built-in Local connection"
        );
        assert_eq!(
            still_enabled.enabled_model_ids,
            vec![QWEN3_0_6B_Q4KM_ASSET_ID]
        );

        // Concurrent install + sync_builtin_local_connection calls must serialize the
        // scan+sync critical section so an earlier snapshot never clobbers a newer install.
        let second_id = crate::dictation::assets::QWEN3_1_7B_Q4KM_ASSET_ID;
        let second_bytes = b"fake-qwen3-1-7b-gguf-payload-for-concurrent-sync";
        let mut second_spec = VoiceAssetSpec::from_builtin_local_entry(
            maka_providers::builtin_local::builtin_local_model_entry(second_id)
                .expect("1.7B entry in BUILTIN_LOCAL_MODELS"),
        );
        second_spec.expected_bytes = second_bytes.len() as u64;
        second_spec.sha256 = hex::encode(Sha256::digest(second_bytes));
        second_spec.download_url = "https://example.invalid/qwen3-1.7b.gguf".into();
        let second_mirror = mirror.path().join(&second_spec.relative_path);
        std::fs::create_dir_all(second_mirror.parent().unwrap()).unwrap();
        std::fs::write(&second_mirror, second_bytes).unwrap();
        let two_model_catalog =
            VoiceAssetCatalog::from_specs([llm_spec.clone(), second_spec]).unwrap();
        let coord2 = VoiceAssetsCoordinator::with_root_and_source(
            root.path().to_path_buf(),
            two_model_catalog,
            Arc::new(LocalFileAssetSource::new(mirror.path().to_path_buf())),
        );
        let (r1, r2, r3) = tokio::join!(
            async {
                coord2
                    .install(
                        second_id,
                        maka_network::Policy::default(),
                        CancellationToken::new(),
                    )
                    .await
                    .unwrap();
                crate::connections::sync_builtin_local_connection(&store, &coord2).await
            },
            crate::connections::sync_builtin_local_connection(&store, &coord2),
            crate::connections::sync_builtin_local_connection(&store, &coord2),
        );
        r3.expect("concurrent sync 3 should succeed");
        r1.expect("concurrent sync 1 should succeed");
        r2.expect("concurrent sync 2 should succeed");
        let after_both = store
            .catalog()
            .await
            .unwrap()
            .connections
            .into_iter()
            .find(|c| c.connection_id == conn_id)
            .unwrap();
        assert!(after_both.enabled);
        assert_eq!(
            after_both.enabled_model_ids,
            vec![QWEN3_0_6B_Q4KM_ASSET_ID, second_id]
        );
        coord2.remove(second_id).await.unwrap();
        crate::connections::sync_builtin_local_connection(&store, &coord2)
            .await
            .expect("sync after removing 1.7B should succeed");

        // User-defined non-managed connection occupying slug "builtin-local" must fail
        // explicitly without blind retries or overwriting the user's connection.
        let conflict_store_tmp = TempDir::new().unwrap();
        let conflict_ns = maka_event_log::root::RootNamespaces {
            ownership: conflict_store_tmp.path().join("owners"),
            control: conflict_store_tmp.path().join("control"),
        };
        let conflict_owner = Arc::new(
            maka_event_log::root::RootOwner::create(
                &conflict_store_tmp.path().join("root"),
                &conflict_ns,
            )
            .unwrap(),
        );
        let conflict_store = maka_config::ConfigurationStore::for_root(conflict_owner)
            .await
            .unwrap();
        let initial_rev = conflict_store.catalog().await.unwrap().revision;
        let user_conn = conflict_store
            .create_connection(maka_agent_facts::configuration::CreateCatalogConnectionInput {
                expected_catalog_revision: initial_rev,
                connection: maka_agent_facts::configuration::ConnectionCatalogEntryDraft {
                    slug: maka_providers::builtin_local::CONNECTION_SLUG.to_owned(),
                    name: "My Custom Local Endpoint".to_owned(),
                    provider: maka_agent_facts::provider::Identity {
                        scope: maka_plugin_core::scope::Scope::Profile,
                        package_id: "maka.api".to_owned(),
                        entry_id: "maka.api".to_owned(),
                        name: "openai".to_owned(),
                    },
                    configuration: serde_json::json!({ "baseUrl": "http://127.0.0.1:11434/v1" }),
                    enabled: true,
                    enabled_model_ids: vec!["custom-model".to_owned()],
                    model_overrides: None,
                    request_body_overlay: None,
                },
            })
            .await
            .unwrap();
        assert!(matches!(
            user_conn,
            maka_agent_facts::configuration::CatalogMutationResult::Committed { .. }
        ));
        let conflict_err =
            crate::connections::sync_builtin_local_connection(&conflict_store, &coordinator)
                .await
                .expect_err("user-occupied builtin-local slug must fail explicitly");
        assert!(
            conflict_err.contains("builtin-local"),
            "unexpected slug conflict error: {conflict_err}"
        );
        let preserved = conflict_store.catalog().await.unwrap().connections;
        assert_eq!(preserved.len(), 1);
        assert_eq!(preserved[0].name, "My Custom Local Endpoint");

        // Removing the LLM asset disables Built-in Local connection cleanly
        coordinator.remove(QWEN3_0_6B_Q4KM_ASSET_ID).await.unwrap();
        crate::connections::sync_builtin_local_connection(&store, &coordinator)
            .await
            .expect("sync after remove should succeed");
        let after = store.catalog().await.unwrap();
        let conn_after = after
            .connections
            .iter()
            .find(|c| c.connection_id == conn_id)
            .unwrap();
        assert!(!conn_after.enabled);
        assert!(conn_after.enabled_model_ids.is_empty());
    }

    #[tokio::test]
    async fn builtin_local_catalog_exposes_all_tiers_and_syncs_4b_install_status_and_connection() {
        use crate::dictation::assets::{QWEN3_4B_Q4KM_ASSET_ID, QWEN3_4B_Q4KM_RELATIVE_PATH};
        use sha2::{Digest, Sha256};
        use tempfile::TempDir;

        let store_tmp = TempDir::new().unwrap();
        let namespaces = maka_event_log::root::RootNamespaces {
            ownership: store_tmp.path().join("owners"),
            control: store_tmp.path().join("control"),
        };
        let owner = Arc::new(
            maka_event_log::root::RootOwner::create(&store_tmp.path().join("root"), &namespaces)
                .unwrap(),
        );
        let store = maka_config::ConfigurationStore::for_root(owner)
            .await
            .unwrap();

        // 1. Verify production VoiceAssetCatalog::builtin() exposes every tier from BUILTIN_LOCAL_MODELS
        //    through real status_for_model() and voice_assets_status() JSON.
        let prod_assets_dir = TempDir::new().unwrap();
        let prod_mirror = TempDir::new().unwrap();
        let prod_coord = VoiceAssetsCoordinator::with_root_and_source(
            prod_assets_dir.path().to_path_buf(),
            VoiceAssetCatalog::builtin(),
            Arc::new(LocalFileAssetSource::new(prod_mirror.path().to_path_buf())),
        );
        let prod_status = crate::connections::voice_assets_status(
            &store,
            &prod_coord,
            serde_json::json!({ "verify": false }),
        )
        .await
        .expect("production voice_assets_status must succeed");
        let llm_items: Vec<&serde_json::Value> = prod_status["assets"]
            .as_array()
            .expect("assets array")
            .iter()
            .filter(|item| item["modality"].as_str() == Some("llm"))
            .collect();
        assert_eq!(
            llm_items.len(),
            maka_providers::builtin_local::BUILTIN_LOCAL_MODELS.len(),
            "production voiceAssetsStatus must expose every tier in BUILTIN_LOCAL_MODELS"
        );
        for entry in maka_providers::builtin_local::BUILTIN_LOCAL_MODELS {
            let item = llm_items
                .iter()
                .find(|v| v["id"].as_str() == Some(entry.id))
                .unwrap_or_else(|| panic!("missing tier '{}' in voiceAssetsStatus", entry.id));
            assert_eq!(item["tier"].as_str(), Some(entry.tier));
            assert_eq!(item["license"].as_str(), Some(entry.license));
            assert_eq!(item["expectedBytes"].as_u64(), Some(entry.expected_bytes));
            assert!(prod_coord.is_llm_asset(entry.id));
        }

        // 2. Verify installing Qwen3-4B (Quality) updates status_for_model, installed_llm_model_ids,
        //    and sync_builtin_local_connection cleanly.
        let mirror = TempDir::new().unwrap();
        let payload = b"fake-qwen3-4b-q4km-gguf-payload";
        let sha256 = hex::encode(Sha256::digest(payload));
        let mirror_file = mirror.path().join(QWEN3_4B_Q4KM_RELATIVE_PATH);
        std::fs::create_dir_all(mirror_file.parent().unwrap()).unwrap();
        std::fs::write(&mirror_file, payload).unwrap();

        let mut specs: Vec<VoiceAssetSpec> = maka_providers::builtin_local::BUILTIN_LOCAL_MODELS
            .iter()
            .map(|entry| {
                let mut spec = VoiceAssetSpec::from_builtin_local_entry(entry);
                if entry.id == QWEN3_4B_Q4KM_ASSET_ID {
                    spec.download_url = "https://example.invalid/qwen3-4b.gguf".into();
                    spec.sha256 = sha256.clone();
                    spec.expected_bytes = payload.len() as u64;
                }
                spec
            })
            .collect();
        specs.push(VoiceAssetSpec::silero_vad_v5());
        let catalog = VoiceAssetCatalog::from_specs(specs).unwrap();
        let assets_dir = TempDir::new().unwrap();
        let coordinator = VoiceAssetsCoordinator::with_root_and_source(
            assets_dir.path().to_path_buf(),
            catalog,
            Arc::new(LocalFileAssetSource::new(mirror.path().to_path_buf())),
        );

        let install_res = coordinator
            .install(
                QWEN3_4B_Q4KM_ASSET_ID,
                maka_network::Policy::default(),
                CancellationToken::new(),
            )
            .await
            .expect("installing Qwen3-4B tier must succeed");
        assert_eq!(install_res.status, "installed");
        assert_eq!(
            coordinator.installed_llm_model_ids().await.unwrap(),
            vec![QWEN3_4B_Q4KM_ASSET_ID]
        );

        let conn_id = crate::connections::sync_builtin_local_connection(&store, &coordinator)
            .await
            .expect("sync should succeed")
            .expect("sync should create Built-in Local connection");
        let snap = store.catalog().await.unwrap();
        let conn = snap
            .connections
            .iter()
            .find(|c| c.connection_id == conn_id)
            .expect("Built-in Local connection present");
        assert!(conn.enabled);
        assert_eq!(conn.enabled_model_ids, vec![QWEN3_4B_Q4KM_ASSET_ID]);

        let after_status = coordinator.status_for_model(None, false).await.unwrap();
        let q4_item = after_status
            .assets
            .iter()
            .find(|a| a.id == QWEN3_4B_Q4KM_ASSET_ID)
            .expect("Qwen3-4B present in status_for_model");
        assert_eq!(q4_item.state, VoiceAssetInstallState::Installed);
        assert_eq!(q4_item.tier.as_deref(), Some("quality"));
    }

    fn minimal_qwen3_shard_safetensors(tensor_name: &str, shape: &[usize]) -> Vec<u8> {
        let elems: usize = shape.iter().product();
        let data_bytes: Vec<u8> = vec![0u8; elems * 4];
        let header = serde_json::json!({
            tensor_name: {
                "dtype": "F32",
                "shape": shape,
                "data_offsets": [0, data_bytes.len()]
            }
        });
        let header_bytes = serde_json::to_vec(&header).unwrap();
        let mut out = Vec::with_capacity(8 + header_bytes.len() + data_bytes.len());
        out.extend_from_slice(&(header_bytes.len() as u64).to_le_bytes());
        out.extend_from_slice(&header_bytes);
        out.extend_from_slice(&data_bytes);
        out
    }

    #[tokio::test]
    async fn qwen3_1_7b_multi_shard_install_status_reconcile_and_remove() {
        use crate::dictation::assets::{
            QWEN3_ASR_1_7B_CONFIG_ASSET_ID, QWEN3_ASR_1_7B_CONFIG_RELATIVE_PATH,
            QWEN3_ASR_1_7B_MERGES_ASSET_ID, QWEN3_ASR_1_7B_MERGES_RELATIVE_PATH,
            QWEN3_ASR_1_7B_Q8_GGUF_RELATIVE_PATH, QWEN3_ASR_1_7B_Q8_GGUF_SHA256_RELATIVE_PATH,
            QWEN3_ASR_1_7B_VOCAB_ASSET_ID, QWEN3_ASR_1_7B_VOCAB_RELATIVE_PATH,
            QWEN3_ASR_1_7B_WEIGHTS_1_ASSET_ID, QWEN3_ASR_1_7B_WEIGHTS_1_RELATIVE_PATH,
            QWEN3_ASR_1_7B_WEIGHTS_2_ASSET_ID, QWEN3_ASR_1_7B_WEIGHTS_2_RELATIVE_PATH,
        };
        use crate::dictation::qwen3_asr::{Qwen3AsrWorker, Qwen3InferenceBackend};

        let dir = tempfile::TempDir::new().unwrap();
        let cfg_bytes = br#"{"thinker_config":{"audio_config":{},"text_config":{}}}"#.to_vec();
        let vocab_bytes = br#"{}"#.to_vec();
        let merges_bytes = b"#version: 0.2
"
        .to_vec();
        let shard1_bytes =
            minimal_qwen3_shard_safetensors("thinker.model.embed_tokens.weight", &[2, 32]);
        let shard2_bytes = minimal_qwen3_shard_safetensors("thinker.model.norm.weight", &[32]);

        let mut specs = Vec::new();
        let mut payloads = HashMap::new();
        for (id, rel, bytes) in [
            (
                QWEN3_ASR_1_7B_CONFIG_ASSET_ID,
                QWEN3_ASR_1_7B_CONFIG_RELATIVE_PATH,
                cfg_bytes,
            ),
            (
                QWEN3_ASR_1_7B_VOCAB_ASSET_ID,
                QWEN3_ASR_1_7B_VOCAB_RELATIVE_PATH,
                vocab_bytes,
            ),
            (
                QWEN3_ASR_1_7B_MERGES_ASSET_ID,
                QWEN3_ASR_1_7B_MERGES_RELATIVE_PATH,
                merges_bytes,
            ),
            (
                QWEN3_ASR_1_7B_WEIGHTS_1_ASSET_ID,
                QWEN3_ASR_1_7B_WEIGHTS_1_RELATIVE_PATH,
                shard1_bytes,
            ),
            (
                QWEN3_ASR_1_7B_WEIGHTS_2_ASSET_ID,
                QWEN3_ASR_1_7B_WEIGHTS_2_RELATIVE_PATH,
                shard2_bytes,
            ),
        ] {
            let mut spec = test_spec(id, rel, &bytes);
            spec.license = "Apache-2.0".into();
            spec.platform = None;
            specs.push(spec);
            payloads.insert(id.to_owned(), bytes);
        }
        let catalog = VoiceAssetCatalog::from_specs(specs).unwrap();

        let source = Arc::new(ScriptedAssetSource::new(payloads));
        let coordinator = VoiceAssetsCoordinator::with_root_and_source(dir.path(), catalog, source);

        let before = coordinator
            .status_for_model(Some(QWEN3_ASR_1_7B_Q8_MODEL_ID.into()), false)
            .await
            .unwrap();
        assert!(!before.local_asr.ready);
        assert_eq!(
            before.local_asr.blocked_reason.as_deref(),
            Some("local_assets_not_installed")
        );

        let res = coordinator
            .install(
                QWEN3_ASR_1_7B_Q8_MODEL_ID,
                maka_network::Policy::default(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(res.status, "installed");

        let gguf_path = dir.path().join(QWEN3_ASR_1_7B_Q8_GGUF_RELATIVE_PATH);
        let sha_path = dir.path().join(QWEN3_ASR_1_7B_Q8_GGUF_SHA256_RELATIVE_PATH);
        assert!(gguf_path.is_file(), "1.7B derived GGUF must be published");
        assert!(sha_path.is_file(), "1.7B derived GGUF sidecar must exist");
        assert!(
            !dir.path()
                .join(QWEN3_ASR_1_7B_WEIGHTS_1_RELATIVE_PATH)
                .exists(),
            "raw shard 1 must be removed after quantization"
        );
        assert!(
            !dir.path()
                .join(QWEN3_ASR_1_7B_WEIGHTS_2_RELATIVE_PATH)
                .exists(),
            "raw shard 2 must be removed after quantization"
        );

        let after = coordinator
            .status_for_model(Some(QWEN3_ASR_1_7B_Q8_MODEL_ID.into()), true)
            .await
            .unwrap();
        assert!(after.local_asr.ready);
        assert_eq!(after.local_asr.model_id, QWEN3_ASR_1_7B_Q8_MODEL_ID);
        let w1 = after
            .assets
            .iter()
            .find(|a| a.id == QWEN3_ASR_1_7B_WEIGHTS_1_ASSET_ID)
            .unwrap();
        let w2 = after
            .assets
            .iter()
            .find(|a| a.id == QWEN3_ASR_1_7B_WEIGHTS_2_ASSET_ID)
            .unwrap();
        assert_eq!(w1.state, VoiceAssetInstallState::Installed);
        assert_eq!(w2.state, VoiceAssetInstallState::Installed);
        assert!(w1.verified && w2.verified);
        assert_eq!(
            w1.installed_bytes,
            std::fs::metadata(&gguf_path).unwrap().len()
        );
        assert_eq!(
            w2.installed_bytes, 0,
            "secondary shard must not double-count derived GGUF bytes"
        );

        // Switching between Qwen3 0.6B and 1.7B must evict the stale resident Qwen3 engine.
        struct DummyBackend;
        impl Qwen3InferenceBackend for DummyBackend {
            fn open_session(&mut self, _: u64, _: Option<String>, _: bool) {}
            fn feed_session(
                &mut self,
                _: u64,
                _: &[i16],
                _: &CancellationToken,
            ) -> Result<Option<String>, VoiceError> {
                Ok(None)
            }
            fn flush_session_endpoint(
                &mut self,
                _: u64,
                _: &CancellationToken,
            ) -> Result<Option<String>, VoiceError> {
                Ok(None)
            }
            fn finish_session(
                &mut self,
                _: u64,
                _: &CancellationToken,
            ) -> Result<String, VoiceError> {
                Ok(String::new())
            }
            fn close_session(&mut self, _: u64) {}
            fn transcribe_pcm16(
                &mut self,
                _: &[i16],
                _: Option<&str>,
                _: &CancellationToken,
            ) -> Result<String, VoiceError> {
                Ok("ok".into())
            }
        }
        let dummy_engine = Arc::new(Qwen3AsrEngine::with_worker(
            Qwen3AsrWorker::spawn_with_loader(|_| Ok(DummyBackend)),
        ));
        *coordinator.cached_qwen3_engine.lock().unwrap() =
            Some((QWEN3_ASR_0_6B_Q8_MODEL_ID.to_owned(), dummy_engine.clone()));

        // Staying on 0.6B keeps the cached 0.6B engine.
        coordinator.reconcile_cached_engines_for_target(Some(
            &maka_agent_facts::configuration::policy::DictationTarget::LocalNative {
                model_id: Some(QWEN3_ASR_0_6B_Q8_MODEL_ID.to_owned()),
            },
        ));
        assert!(coordinator.cached_qwen3_engine.lock().unwrap().is_some());

        // Switching to 1.7B evicts the 0.6B engine.
        coordinator.reconcile_cached_engines_for_target(Some(
            &maka_agent_facts::configuration::policy::DictationTarget::LocalNative {
                model_id: Some(QWEN3_ASR_1_7B_Q8_MODEL_ID.to_owned()),
            },
        ));
        assert!(coordinator.cached_qwen3_engine.lock().unwrap().is_none());

        // Removing the 1.7B bundle cleans up derived GGUF and sidecar.
        let removed = coordinator
            .remove(QWEN3_ASR_1_7B_Q8_MODEL_ID)
            .await
            .unwrap();
        assert_eq!(removed.status, "removed");
        assert!(removed.freed_bytes > 0);
        assert!(!gguf_path.exists());
        assert!(!sha_path.exists());
    }

    fn qwen3_1_7b_test_fixture() -> (VoiceAssetCatalog, HashMap<String, Vec<u8>>) {
        use crate::dictation::assets::{
            QWEN3_ASR_1_7B_CONFIG_ASSET_ID, QWEN3_ASR_1_7B_CONFIG_RELATIVE_PATH,
            QWEN3_ASR_1_7B_MERGES_ASSET_ID, QWEN3_ASR_1_7B_MERGES_RELATIVE_PATH,
            QWEN3_ASR_1_7B_VOCAB_ASSET_ID, QWEN3_ASR_1_7B_VOCAB_RELATIVE_PATH,
            QWEN3_ASR_1_7B_WEIGHTS_1_ASSET_ID, QWEN3_ASR_1_7B_WEIGHTS_1_RELATIVE_PATH,
            QWEN3_ASR_1_7B_WEIGHTS_2_ASSET_ID, QWEN3_ASR_1_7B_WEIGHTS_2_RELATIVE_PATH,
        };

        let cfg_bytes = br#"{"thinker_config":{"audio_config":{},"text_config":{}}}"#.to_vec();
        let vocab_bytes = br#"{}"#.to_vec();
        let merges_bytes = b"#version: 0.2
"
        .to_vec();
        let shard1_bytes =
            minimal_qwen3_shard_safetensors("thinker.model.embed_tokens.weight", &[2, 32]);
        let shard2_bytes = minimal_qwen3_shard_safetensors("thinker.model.norm.weight", &[32]);

        let mut specs = Vec::new();
        let mut payloads = HashMap::new();
        for (id, rel, bytes) in [
            (
                QWEN3_ASR_1_7B_CONFIG_ASSET_ID,
                QWEN3_ASR_1_7B_CONFIG_RELATIVE_PATH,
                cfg_bytes,
            ),
            (
                QWEN3_ASR_1_7B_VOCAB_ASSET_ID,
                QWEN3_ASR_1_7B_VOCAB_RELATIVE_PATH,
                vocab_bytes,
            ),
            (
                QWEN3_ASR_1_7B_MERGES_ASSET_ID,
                QWEN3_ASR_1_7B_MERGES_RELATIVE_PATH,
                merges_bytes,
            ),
            (
                QWEN3_ASR_1_7B_WEIGHTS_1_ASSET_ID,
                QWEN3_ASR_1_7B_WEIGHTS_1_RELATIVE_PATH,
                shard1_bytes,
            ),
            (
                QWEN3_ASR_1_7B_WEIGHTS_2_ASSET_ID,
                QWEN3_ASR_1_7B_WEIGHTS_2_RELATIVE_PATH,
                shard2_bytes,
            ),
        ] {
            let mut spec = test_spec(id, rel, &bytes);
            spec.license = "Apache-2.0".into();
            spec.platform = None;
            specs.push(spec);
            payloads.insert(id.to_owned(), bytes);
        }
        (VoiceAssetCatalog::from_specs(specs).unwrap(), payloads)
    }

    #[tokio::test]
    async fn qwen3_1_7b_install_preserves_verified_shards_without_rehash_and_honors_cancel() {
        use crate::dictation::assets::{
            QWEN3_ASR_1_7B_Q8_GGUF_RELATIVE_PATH, QWEN3_ASR_1_7B_WEIGHTS_1_ASSET_ID,
            QWEN3_ASR_1_7B_WEIGHTS_1_RELATIVE_PATH,
        };
        use std::sync::atomic::Ordering;

        // 1. Fresh bundle install must perform 0 full-file verify_raw_asset_on_disk re-hashes.
        let dir1 = tempfile::TempDir::new().unwrap();
        let (catalog1, payloads1) = qwen3_1_7b_test_fixture();
        let coord1 = VoiceAssetsCoordinator::with_root_and_source(
            dir1.path(),
            catalog1,
            Arc::new(ScriptedAssetSource::new(payloads1)),
        );
        let res = coord1
            .install(
                QWEN3_ASR_1_7B_Q8_MODEL_ID,
                maka_network::Policy::default(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(res.status, "installed");
        assert!(
            dir1.path()
                .join(QWEN3_ASR_1_7B_Q8_GGUF_RELATIVE_PATH)
                .is_file()
        );
        assert_eq!(
            coord1.raw_verify_hash_count.load(Ordering::SeqCst),
            0,
            "fresh multi-shard install must reuse verified InstalledAsset without re-hashing shards on disk"
        );

        // 2. Resumed bundle install with shard 1 already verified on disk hashes shard 1 ONCE
        //    (never re-hashing shard 1 or shard 2 after shard 2 downloads).
        let dir2 = tempfile::TempDir::new().unwrap();
        let (catalog2, payloads2) = qwen3_1_7b_test_fixture();
        let shard1_disk = dir2.path().join(QWEN3_ASR_1_7B_WEIGHTS_1_RELATIVE_PATH);
        std::fs::create_dir_all(shard1_disk.parent().unwrap()).unwrap();
        std::fs::write(&shard1_disk, &payloads2[QWEN3_ASR_1_7B_WEIGHTS_1_ASSET_ID]).unwrap();

        let coord2 = VoiceAssetsCoordinator::with_root_and_source(
            dir2.path(),
            catalog2,
            Arc::new(ScriptedAssetSource::new(payloads2)),
        );
        let res2 = coord2
            .install(
                QWEN3_ASR_1_7B_Q8_MODEL_ID,
                maka_network::Policy::default(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(res2.status, "installed");
        assert_eq!(
            coord2.raw_verify_hash_count.load(Ordering::SeqCst),
            1,
            "resumed multi-shard install must hash pre-existing shard 1 exactly once"
        );

        // 3. Pre-cancelled token aborts raw shard verification immediately with 0 hashes.
        let dir3 = tempfile::TempDir::new().unwrap();
        let (catalog3, payloads3) = qwen3_1_7b_test_fixture();
        let shard1_disk3 = dir3.path().join(QWEN3_ASR_1_7B_WEIGHTS_1_RELATIVE_PATH);
        std::fs::create_dir_all(shard1_disk3.parent().unwrap()).unwrap();
        std::fs::write(&shard1_disk3, &payloads3[QWEN3_ASR_1_7B_WEIGHTS_1_ASSET_ID]).unwrap();
        let mgr3 = VoiceAssetManager::new(
            dir3.path(),
            catalog3,
            Arc::new(ScriptedAssetSource::new(payloads3)),
        );
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        let err = mgr3
            .verify_raw_asset_on_disk(QWEN3_ASR_1_7B_WEIGHTS_1_ASSET_ID, &cancelled)
            .unwrap_err();
        assert!(matches!(err, AssetError::Cancelled));
    }

    #[tokio::test]
    async fn qwen3_1_7b_single_shard_install_fails_closed_and_surfaces_sibling_io_errors() {
        use crate::dictation::assets::{
            QWEN3_ASR_1_7B_WEIGHTS_1_ASSET_ID, QWEN3_ASR_1_7B_WEIGHTS_2_ASSET_ID,
            QWEN3_ASR_1_7B_WEIGHTS_2_RELATIVE_PATH,
        };

        // 1. Installing shard 1 alone without shard 2 on disk must return Err, never fake "installed".
        let dir = tempfile::TempDir::new().unwrap();
        let (catalog, payloads) = qwen3_1_7b_test_fixture();
        let coord = VoiceAssetsCoordinator::with_root_and_source(
            dir.path(),
            catalog,
            Arc::new(ScriptedAssetSource::new(payloads)),
        );
        let err = coord
            .install(
                QWEN3_ASR_1_7B_WEIGHTS_1_ASSET_ID,
                maka_network::Policy::default(),
                CancellationToken::new(),
            )
            .await
            .expect_err("standalone single-shard install without sibling must fail closed");
        assert!(
            err.contains(QWEN3_ASR_1_7B_WEIGHTS_2_ASSET_ID),
            "error must name missing sibling shard: {err}"
        );
        let status = coord
            .status_for_model(Some(QWEN3_ASR_1_7B_Q8_MODEL_ID.into()), false)
            .await
            .unwrap();
        assert!(!status.local_asr.ready);

        // 2. Non-regular path (I/O / unsafe path error) at sibling shard must surface Err cleanly.
        let shard2_dir = dir.path().join(QWEN3_ASR_1_7B_WEIGHTS_2_RELATIVE_PATH);
        std::fs::create_dir_all(&shard2_dir).unwrap();
        let io_err = coord
            .install(
                QWEN3_ASR_1_7B_WEIGHTS_1_ASSET_ID,
                maka_network::Policy::default(),
                CancellationToken::new(),
            )
            .await
            .expect_err("sibling verification I/O or unsafe-path error must not be swallowed");
        assert!(
            !io_err.contains("missing:"),
            "non-regular sibling error must propagate original verification error, got: {io_err}"
        );
    }

    #[tokio::test]
    async fn qwen3_1_7b_corrupted_status_does_not_double_count_gguf_bytes() {
        use crate::dictation::assets::{
            QWEN3_ASR_1_7B_Q8_GGUF_RELATIVE_PATH, QWEN3_ASR_1_7B_WEIGHTS_1_ASSET_ID,
            QWEN3_ASR_1_7B_WEIGHTS_2_ASSET_ID,
        };

        let dir = tempfile::TempDir::new().unwrap();
        let (catalog, payloads) = qwen3_1_7b_test_fixture();
        let gguf_path = dir.path().join(QWEN3_ASR_1_7B_Q8_GGUF_RELATIVE_PATH);
        std::fs::create_dir_all(gguf_path.parent().unwrap()).unwrap();
        let corrupt_payload = vec![0xDEu8; 4096];
        std::fs::write(&gguf_path, &corrupt_payload).unwrap();

        let coord = VoiceAssetsCoordinator::with_root_and_source(
            dir.path(),
            catalog,
            Arc::new(ScriptedAssetSource::new(payloads)),
        );
        let status = coord
            .status_for_model(Some(QWEN3_ASR_1_7B_Q8_MODEL_ID.into()), false)
            .await
            .unwrap();
        let w1 = status
            .assets
            .iter()
            .find(|a| a.id == QWEN3_ASR_1_7B_WEIGHTS_1_ASSET_ID)
            .unwrap();
        let w2 = status
            .assets
            .iter()
            .find(|a| a.id == QWEN3_ASR_1_7B_WEIGHTS_2_ASSET_ID)
            .unwrap();
        assert_eq!(w1.state, VoiceAssetInstallState::Corrupted);
        assert_eq!(w2.state, VoiceAssetInstallState::Corrupted);
        assert_eq!(w1.installed_bytes, 4096);
        assert_eq!(
            w2.installed_bytes, 0,
            "secondary shard must report 0 bytes in Corrupted state to avoid double-counting"
        );
    }

    #[tokio::test]
    async fn transcribe_local_wav_awaits_old_qwen3_engine_teardown_before_loading_new_tier() {
        use crate::dictation::qwen3_asr::{Qwen3AsrWorker, Qwen3InferenceBackend};
        use std::sync::atomic::{AtomicBool, Ordering};

        let dir = tempfile::TempDir::new().unwrap();
        let (catalog, payloads) = qwen3_1_7b_test_fixture();
        let coord = VoiceAssetsCoordinator::with_root_and_source(
            dir.path(),
            catalog,
            Arc::new(ScriptedAssetSource::new(payloads)),
        );
        coord
            .install(
                QWEN3_ASR_1_7B_Q8_MODEL_ID,
                maka_network::Policy::default(),
                CancellationToken::new(),
            )
            .await
            .unwrap();

        let old_dropped = Arc::new(AtomicBool::new(false));
        let old_dropped_bg = old_dropped.clone();
        struct SlowDropBackend {
            dropped: Arc<AtomicBool>,
        }
        impl Drop for SlowDropBackend {
            fn drop(&mut self) {
                std::thread::sleep(std::time::Duration::from_millis(60));
                self.dropped.store(true, Ordering::SeqCst);
            }
        }
        impl Qwen3InferenceBackend for SlowDropBackend {
            fn open_session(&mut self, _: u64, _: Option<String>, _: bool) {}
            fn feed_session(
                &mut self,
                _: u64,
                _: &[i16],
                _: &CancellationToken,
            ) -> Result<Option<String>, VoiceError> {
                Ok(None)
            }
            fn flush_session_endpoint(
                &mut self,
                _: u64,
                _: &CancellationToken,
            ) -> Result<Option<String>, VoiceError> {
                Ok(None)
            }
            fn finish_session(
                &mut self,
                _: u64,
                _: &CancellationToken,
            ) -> Result<String, VoiceError> {
                Ok(String::new())
            }
            fn close_session(&mut self, _: u64) {}
            fn transcribe_pcm16(
                &mut self,
                _: &[i16],
                _: Option<&str>,
                _: &CancellationToken,
            ) -> Result<String, VoiceError> {
                Ok("old-0.6b".into())
            }
        }

        let old_engine = Arc::new(Qwen3AsrEngine::with_worker(
            Qwen3AsrWorker::spawn_with_loader(move |_| {
                Ok(SlowDropBackend {
                    dropped: old_dropped_bg.clone(),
                })
            }),
        ));
        // Warm up the cached 0.6B worker so SlowDropBackend is live on its blocking thread.
        assert_eq!(
            old_engine
                .transcribe_pcm16(vec![1; 32], None, CancellationToken::new())
                .await
                .unwrap(),
            "old-0.6b"
        );
        *coord.cached_qwen3_engine.lock().unwrap() =
            Some((QWEN3_ASR_0_6B_Q8_MODEL_ID.to_owned(), old_engine));

        // Build minimal valid 16 kHz mono WAV so transcribe_local_wav reaches tier switch.
        let samples = vec![0i16; 320];
        let data_len = (samples.len() * 2) as u32;
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&16000u32.to_le_bytes());
        wav.extend_from_slice(&32000u32.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        for s in samples {
            wav.extend_from_slice(&s.to_le_bytes());
        }

        // Invoking transcribe_local_wav for 1.7B must await SlowDropBackend drop BEFORE
        // instantiating the 1.7B engine (even though the minimal test GGUF won't run real inference).
        let _ = coord
            .transcribe_local_wav(
                wav,
                Some(QWEN3_ASR_1_7B_Q8_MODEL_ID),
                None,
                CancellationToken::new(),
            )
            .await;
        assert!(
            old_dropped.load(Ordering::SeqCst),
            "old 0.6B backend must be completely dropped before transcribe_local_wav loads 1.7B"
        );
    }
}
