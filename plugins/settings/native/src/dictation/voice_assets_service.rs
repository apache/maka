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
use super::assets::{
    AssetError, AssetInstallStatus, AssetSource, DownloadProgress, VoiceAssetCatalog,
    VoiceAssetKind, VoiceAssetManager, WHISPER_BASE_INT8_ASSET_IDS, WHISPER_BASE_INT8_MODEL_ID,
    default_voice_assets_dir,
};
use super::local_asr::{LocalWhisperEngine, inspect_local_asr_readiness};
use super::silero_vad::{OrtRuntimeSource, inspect_ort_runtime};
use super::streaming::VoiceError;
use crate::contract::{
    DictationLocalNativeStatus, VoiceAssetActionResult, VoiceAssetInstallState,
    VoiceAssetItemSummary, VoiceAssetsStatus, VoiceRuntimeSourceKind, VoiceRuntimeStatus,
};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
struct ActiveDownload {
    cancel: CancellationToken,
    downloaded_bytes: u64,
    total_bytes: u64,
}

/// Manages voice asset inspection, on-demand installation/cancellation/removal,
/// and cached local ASR inference for the Settings service.
pub struct VoiceAssetsCoordinator {
    root_dir: Option<PathBuf>,
    catalog: VoiceAssetCatalog,
    custom_source: Option<Arc<dyn AssetSource>>,
    active_downloads: Arc<Mutex<HashMap<String, ActiveDownload>>>,
    cached_engine: Mutex<Option<Arc<LocalWhisperEngine>>>,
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
            active_downloads: Arc::new(Mutex::new(HashMap::new())),
            cached_engine: Mutex::new(None),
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
            active_downloads: Arc::new(Mutex::new(HashMap::new())),
            cached_engine: Mutex::new(None),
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
        if let Some(source) = &self.custom_source {
            Ok(VoiceAssetManager::new(
                root_dir,
                self.catalog.clone(),
                source.clone(),
            ))
        } else {
            Ok(VoiceAssetManager::with_http(root_dir, network_policy))
        }
    }

    fn expand_target_ids(&self, target_id: &str) -> Result<Vec<String>, String> {
        let trimmed = target_id.trim();
        if trimmed.is_empty() {
            return Err("Asset identifier is required".into());
        }
        if trimmed == WHISPER_BASE_INT8_MODEL_ID {
            return Ok(WHISPER_BASE_INT8_ASSET_IDS
                .iter()
                .map(|id| (*id).to_owned())
                .collect());
        }
        if self.catalog.get(trimmed).is_some() {
            return Ok(vec![trimmed.to_owned()]);
        }
        Err(format!("Unknown voice asset '{trimmed}'"))
    }

    fn invalidate_engine_cache(&self) {
        let mut guard = self
            .cached_engine
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = None;
    }

    /// Inspect local ASR readiness synchronously (used by `dictationStatus`).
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
    /// and total disk usage off the Tokio executor.
    pub async fn status(&self, verify_hashes: bool) -> Result<VoiceAssetsStatus, String> {
        let manager = self.build_manager(maka_network::Policy::default()).ok();
        let active_snapshot: HashMap<String, (u64, u64)> = {
            let guard = self
                .active_downloads
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard
                .iter()
                .map(|(k, v)| (k.clone(), (v.downloaded_bytes, v.total_bytes)))
                .collect()
        };
        let catalog = self.catalog.clone();
        let assets_dir_display = self
            .root_dir
            .as_ref()
            .map(|path| path.display().to_string());

        tokio::task::spawn_blocking(move || {
            let ort_runtime = match inspect_ort_runtime(manager.as_ref()) {
                OrtRuntimeSource::Asset(_) => VoiceRuntimeStatus {
                    ready: true,
                    source: VoiceRuntimeSourceKind::Asset,
                    detail: None,
                },
                OrtRuntimeSource::EnvOverride(_) => VoiceRuntimeStatus {
                    ready: true,
                    source: VoiceRuntimeSourceKind::EnvOverride,
                    detail: None,
                },
                OrtRuntimeSource::Missing(reason) => VoiceRuntimeStatus {
                    ready: false,
                    source: VoiceRuntimeSourceKind::Missing,
                    detail: Some(reason),
                },
            };

            let readiness = inspect_local_asr_readiness(manager.as_ref(), None, verify_hashes);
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
            for spec in catalog.for_current_platform() {
                let kind = match spec.kind {
                    VoiceAssetKind::VadModel => "vad_model",
                    VoiceAssetKind::OnnxRuntime => "onnx_runtime",
                    VoiceAssetKind::AsrModel => "asr_model",
                }
                .to_owned();

                if let Some(&(downloaded_bytes, total_bytes)) = active_snapshot.get(&spec.id) {
                    assets.push(VoiceAssetItemSummary {
                        id: spec.id.clone(),
                        kind,
                        display_name: spec.display_name.clone(),
                        version: spec.version.clone(),
                        license: spec.license.clone(),
                        expected_bytes: total_bytes.max(spec.expected_bytes),
                        installed_bytes: 0,
                        downloaded_bytes,
                        state: VoiceAssetInstallState::Downloading,
                        verified: false,
                        error: None,
                    });
                    continue;
                }

                let (state, item_installed_bytes, verified, error) = match manager
                    .as_ref()
                    .map(|mgr| mgr.status(&spec.id, verify_hashes))
                {
                    Some(Ok(AssetInstallStatus::Installed {
                        size_bytes,
                        verified,
                        ..
                    })) => (
                        VoiceAssetInstallState::Installed,
                        size_bytes,
                        verified,
                        None,
                    ),
                    Some(Ok(AssetInstallStatus::Corrupted { reason, .. })) => {
                        (VoiceAssetInstallState::Corrupted, 0, false, Some(reason))
                    }
                    Some(Ok(AssetInstallStatus::NotInstalled)) | None => {
                        (VoiceAssetInstallState::NotInstalled, 0, false, None)
                    }
                    Some(Err(err)) => (
                        VoiceAssetInstallState::Corrupted,
                        0,
                        false,
                        Some(err.to_string()),
                    ),
                };

                assets.push(VoiceAssetItemSummary {
                    id: spec.id.clone(),
                    kind,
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

            Ok(VoiceAssetsStatus {
                assets_dir: assets_dir_display,
                total_disk_bytes,
                installed_bytes,
                staging_bytes,
                ort_runtime,
                local_asr,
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
        let asset_ids = self.expand_target_ids(target_id)?;
        let manager = self.build_manager(network_policy)?;
        let download_cancel = CancellationToken::new();

        // Register all target asset IDs atomically so concurrent installs never race.
        {
            let mut active = self
                .active_downloads
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for id in &asset_ids {
                if active.contains_key(id) {
                    return Err(format!("Voice asset '{id}' is already downloading"));
                }
            }
            for id in &asset_ids {
                let expected = self
                    .catalog
                    .get(id)
                    .map(|spec| spec.expected_bytes)
                    .unwrap_or(0);
                active.insert(
                    id.clone(),
                    ActiveDownload {
                        cancel: download_cancel.clone(),
                        downloaded_bytes: 0,
                        total_bytes: expected,
                    },
                );
            }
        }

        struct ActiveCleanupGuard {
            active: Arc<Mutex<HashMap<String, ActiveDownload>>>,
            ids: Vec<String>,
        }
        impl Drop for ActiveCleanupGuard {
            fn drop(&mut self) {
                let mut guard = self
                    .active
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                for id in &self.ids {
                    guard.remove(id);
                }
            }
        }
        let _cleanup = ActiveCleanupGuard {
            active: self.active_downloads.clone(),
            ids: asset_ids.clone(),
        };

        // Bridge external RPC cancellation into the shared download cancellation token.
        let cancel_bridge = download_cancel.clone();
        let bridge_handle = tokio::spawn(async move {
            external_cancel.cancelled().await;
            cancel_bridge.cancel();
        });

        let mut installed_any = false;
        let mut outcome: Result<VoiceAssetActionResult, String> = Ok(VoiceAssetActionResult {
            asset_id: target_id.trim().to_owned(),
            status: "installed".into(),
            freed_bytes: 0,
            message: None,
        });

        for id in &asset_ids {
            if download_cancel.is_cancelled() {
                outcome = Ok(VoiceAssetActionResult {
                    asset_id: target_id.trim().to_owned(),
                    status: "cancelled".into(),
                    freed_bytes: 0,
                    message: Some("Download cancelled".into()),
                });
                break;
            }

            // Skip already-verified assets so resuming a partially installed bundle is fast.
            let already_ok = {
                let mgr = manager.clone();
                let check_id = id.clone();
                tokio::task::spawn_blocking(move || {
                    matches!(
                        mgr.status(&check_id, true),
                        Ok(AssetInstallStatus::Installed { verified: true, .. })
                    )
                })
                .await
                .unwrap_or(false)
            };
            if already_ok {
                if let Some(spec) = self.catalog.get(id) {
                    let mut guard = self
                        .active_downloads
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if let Some(entry) = guard.get_mut(id) {
                        entry.downloaded_bytes = spec.expected_bytes;
                    }
                }
                continue;
            }

            let active_ref = self.active_downloads.clone();
            let progress_cb = Arc::new(move |progress: DownloadProgress| {
                let mut guard = active_ref
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if let Some(entry) = guard.get_mut(&progress.asset_id) {
                    entry.downloaded_bytes = progress.downloaded_bytes;
                    entry.total_bytes = progress.total_bytes;
                }
            });

            match manager
                .install(id, download_cancel.clone(), Some(progress_cb))
                .await
            {
                Ok(_) => {
                    installed_any = true;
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

        bridge_handle.abort();
        if installed_any {
            self.invalidate_engine_cache();
        }
        outcome
    }

    /// Cancel an active download for a single asset or bundle.
    pub fn cancel(&self, target_id: &str) -> Result<VoiceAssetActionResult, String> {
        let asset_ids = self.expand_target_ids(target_id)?;
        let mut cancelled_any = false;
        let guard = self
            .active_downloads
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut seen = HashSet::new();
        for id in &asset_ids {
            if seen.insert(id.as_str())
                && let Some(active) = guard.get(id)
            {
                active.cancel.cancel();
                cancelled_any = true;
            }
        }
        Ok(VoiceAssetActionResult {
            asset_id: target_id.trim().to_owned(),
            status: if cancelled_any {
                "cancelling".into()
            } else {
                "idle".into()
            },
            freed_bytes: 0,
            message: None,
        })
    }

    /// Remove a single installed asset or bundle and return reclaimed disk space.
    pub async fn remove(&self, target_id: &str) -> Result<VoiceAssetActionResult, String> {
        let asset_ids = self.expand_target_ids(target_id)?;
        {
            let guard = self
                .active_downloads
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for id in &asset_ids {
                if guard.contains_key(id) {
                    return Err(format!(
                        "Cannot remove voice asset '{id}' while it is downloading; cancel the download first"
                    ));
                }
            }
        }

        let manager = self.build_manager(maka_network::Policy::default())?;
        let ids_for_task = asset_ids.clone();
        let freed_bytes = tokio::task::spawn_blocking(move || -> Result<u64, String> {
            let mut total_freed = 0u64;
            for id in &ids_for_task {
                let removed = manager.remove(id).map_err(|err| err.to_string())?;
                total_freed = total_freed.saturating_add(removed.freed_bytes);
            }
            let _ = manager.cleanup_staging();
            Ok(total_freed)
        })
        .await
        .map_err(|_| "Voice asset removal task panicked".to_owned())??;

        self.invalidate_engine_cache();

        Ok(VoiceAssetActionResult {
            asset_id: target_id.trim().to_owned(),
            status: "removed".into(),
            freed_bytes,
            message: None,
        })
    }

    /// Transcribe WAV audio using the local on-device Whisper Base INT8 engine.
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
        if effective_model != WHISPER_BASE_INT8_MODEL_ID {
            return Err(TranscriptionError::InvalidInput(format!(
                "Unsupported local voice model '{effective_model}'"
            )));
        }

        let manager = self
            .build_manager(maka_network::Policy::default())
            .map_err(TranscriptionError::NetworkConfig)?;

        // Fail fast with clear actionable errors before waking up the inference worker.
        let readiness = self
            .local_asr_readiness(Some(effective_model.to_owned()), false)
            .await;
        if !readiness.ready {
            let message = match readiness.blocked_reason.as_deref() {
                Some("local_assets_not_installed") => {
                    "Local voice model is not installed. Download Whisper Base in Dictation settings."
                        .to_owned()
                }
                Some("local_assets_corrupted") => {
                    "Local voice model failed integrity verification. Reinstall Whisper Base in Dictation settings."
                        .to_owned()
                }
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

        let engine = {
            let mut guard = self
                .cached_engine
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(existing) = guard.as_ref() {
                existing.clone()
            } else {
                let created = Arc::new(LocalWhisperEngine::from_asset_manager(manager));
                *guard = Some(created.clone());
                created
            }
        };

        engine
            .transcribe_wav(wav, language_hint, cancel)
            .await
            .map_err(|err| match err {
                VoiceError::SessionCancelled => {
                    TranscriptionError::InvalidInput("Dictation cancelled".into())
                }
                VoiceError::EmptyAudio => {
                    TranscriptionError::InvalidAudio("Recording is empty".into())
                }
                VoiceError::InvalidAudio(msg) | VoiceError::UnsupportedAudioFormat(msg) => {
                    TranscriptionError::InvalidAudio(msg)
                }
                VoiceError::InvalidConfig(msg) | VoiceError::InvalidState(msg) => {
                    TranscriptionError::InvalidInput(msg)
                }
                VoiceError::BufferLimitExceeded { .. }
                | VoiceError::DurationLimitExceeded { .. } => {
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
    use crate::dictation::assets::{LocalFileAssetSource, SILERO_VAD_V5_ASSET_ID, VoiceAssetSpec};
    use sha2::{Digest, Sha256};
    use std::fs;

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
        }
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
    async fn coordinator_cancel_idle_and_unknown_asset_behave_cleanly() {
        let root = tempfile::tempdir().unwrap();
        let mirror = tempfile::tempdir().unwrap();
        let coordinator = VoiceAssetsCoordinator::with_root_and_source(
            root.path(),
            VoiceAssetCatalog::builtin(),
            Arc::new(LocalFileAssetSource::new(mirror.path())),
        );

        let idle = coordinator.cancel(WHISPER_BASE_INT8_MODEL_ID).unwrap();
        assert_eq!(idle.status, "idle");

        let err = coordinator.cancel("nonexistent-asset").unwrap_err();
        assert!(err.contains("Unknown voice asset"));
    }
}
