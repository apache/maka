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

//! Local on-device ASR inference engine over dynamically loaded ONNX Runtime
//! (`ort/load-dynamic`, `api-17`) using MIT-licensed OpenAI Whisper Base INT8 weights.
//!
//! Design highlights:
//! - Zero C/C++/Metal compile-time dependencies (pure-Rust audio frontend, token decoder,
//!   and KV-cached autoregressive greedy decoder over the PR 2 dynamic ORT loader).
//! - Extensible `LocalAsrRegistry` keeping room for future local backends (such as
//!   Candle Qwen3-ASR `Q8_0` on Metal or Apache-2.0 streaming CPU engines).
//! - Dedicated single-owner off-executor blocking worker (`LocalAsrWorker`) so SHA-256
//!   verification, ONNX session loading, Mel extraction, and inference never block Tokio
//!   worker threads, with explicit panic/disconnect propagation and cancellation checks.

use super::assets::{
    AssetInstallStatus, QWEN3_ASR_0_6B_ASSET_IDS, QWEN3_ASR_0_6B_LICENSE,
    QWEN3_ASR_0_6B_Q8_MODEL_ID, QWEN3_ASR_0_6B_VERSION, VoiceAssetManager,
    WHISPER_BASE_INT8_ASSET_IDS, WHISPER_BASE_INT8_DECODER_ASSET_ID,
    WHISPER_BASE_INT8_ENCODER_ASSET_ID, WHISPER_BASE_INT8_LICENSE, WHISPER_BASE_INT8_MODEL_ID,
    WHISPER_BASE_INT8_TOKENS_ASSET_ID, WHISPER_BASE_INT8_VERSION, WHISPER_SMALL_INT8_ASSET_IDS,
    WHISPER_SMALL_INT8_DECODER_ASSET_ID, WHISPER_SMALL_INT8_ENCODER_ASSET_ID,
    WHISPER_SMALL_INT8_LICENSE, WHISPER_SMALL_INT8_MODEL_ID, WHISPER_SMALL_INT8_TOKENS_ASSET_ID,
    WHISPER_SMALL_INT8_VERSION,
};
use super::qwen3_asr::probe_qwen3_metal_support;
use super::silero_vad::{
    OrtRuntimeSource, ensure_ort_environment, inspect_ort_runtime,
    resolve_ort_dylib_path_with_verification,
};
use super::streaming::{
    AudioChunk, PCM16_BYTES_PER_SAMPLE, TranscriptEvent, UtteranceRangeMs, VOICE_SAMPLE_RATE_HZ,
    VoiceBackendTier, VoiceEngine, VoiceEngineCapabilities, VoiceError, VoiceSession,
    VoiceSessionConfig, VoiceSessionState, VoiceSessionStateMachine,
};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use futures_util::future::BoxFuture;
use ort::session::Session;
use ort::value::TensorRef;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::f32::consts::PI;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

pub const WHISPER_SAMPLE_RATE: usize = VOICE_SAMPLE_RATE_HZ as usize;
pub const WHISPER_N_FFT: usize = 400;
pub const WHISPER_HOP_LENGTH: usize = 160;
pub const WHISPER_N_MELS: usize = 80;
pub const WHISPER_N_FREQ_BINS: usize = WHISPER_N_FFT / 2 + 1;
pub const WHISPER_CHUNK_SECONDS: usize = 30;
pub const WHISPER_CHUNK_SAMPLES: usize = WHISPER_SAMPLE_RATE * WHISPER_CHUNK_SECONDS;
pub const WHISPER_N_FRAMES: usize = WHISPER_CHUNK_SAMPLES / WHISPER_HOP_LENGTH;
pub const WHISPER_DEFAULT_N_AUDIO_CTX: usize = 1500;
pub const WHISPER_DEFAULT_N_TEXT_LAYER: usize = 6;
pub const WHISPER_DEFAULT_N_TEXT_CTX: usize = 448;
pub const WHISPER_DEFAULT_N_TEXT_STATE: usize = 512;
pub const WHISPER_DEFAULT_N_VOCAB: usize = 51_865;
pub const WHISPER_DEFAULT_SOT: i64 = 50_258;
pub const WHISPER_DEFAULT_EOT: i64 = 50_257;
pub const WHISPER_DEFAULT_TRANSCRIBE: i64 = 50_359;
pub const WHISPER_DEFAULT_NO_TIMESTAMPS: i64 = 50_363;
pub const WHISPER_DEFAULT_MAX_TOKENS_PER_CHUNK: usize = 224;
/// Minimum active utterance audio before emitting the first streaming partial (600 ms @ 16 kHz).
pub const DEFAULT_STREAMING_PARTIAL_MIN_SAMPLES: usize = WHISPER_SAMPLE_RATE * 600 / 1000;
/// New audio stride between incremental streaming partial passes (600 ms @ 16 kHz).
pub const DEFAULT_STREAMING_PARTIAL_STEP_SAMPLES: usize = WHISPER_SAMPLE_RATE * 600 / 1000;
/// Minimum bounded pre-speech rolling buffer kept before external VAD confirms speech onset (400 ms @ 16 kHz).
const MIN_STREAMING_PRE_ROLL_SAMPLES: usize = WHISPER_SAMPLE_RATE * 400 / 1000;
/// Extra safety margin added on top of `VadConfig::min_speech_ms` so speech onset is never clipped.
const STREAMING_PRE_ROLL_PADDING_MS: u64 = 200;
/// Maximum audio duration accepted in a single local dictation session (10 minutes @ 16 kHz).
pub const MAX_LOCAL_ASR_SESSION_SAMPLES: usize = WHISPER_SAMPLE_RATE * 600;
pub const MAX_LOCAL_ASR_SESSION_DURATION_MS: u64 =
    ((MAX_LOCAL_ASR_SESSION_SAMPLES as u64) * 1000) / (VOICE_SAMPLE_RATE_HZ as u64);
/// Hard upper bound on Whisper token table IDs to prevent OOM on malformed tokens.txt files.
pub const MAX_WHISPER_TOKEN_ID: usize = 250_000;
const WORKER_QUEUE_CAPACITY: usize = 8;
const MAX_CONSECUTIVE_TOKEN_REPEATS: usize = 8;
const MAX_NGRAM_REPEAT_COUNT: usize = 4;

/// Backend family identifier for extensible local ASR engine registration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalAsrBackendKind {
    /// Dynamically loaded ONNX Runtime Whisper encoder-decoder model (cross-platform CPU fast tier).
    OnnxWhisper,
    /// Candle Metal Q8_0 Qwen3-ASR encoder-decoder model (Apple Silicon GPU high-quality tier).
    CandleQwen3Metal,
}

/// Declarative descriptor for a registered local ASR model.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalAsrModelDescriptor {
    pub id: String,
    pub display_name: String,
    pub version: String,
    pub license: String,
    pub backend: LocalAsrBackendKind,
    pub required_asset_ids: Vec<String>,
    pub supports_language_hint: bool,
}

/// Extensible registry of supported on-device ASR models.
#[derive(Clone, Debug)]
pub struct LocalAsrRegistry {
    models: Vec<LocalAsrModelDescriptor>,
}

impl Default for LocalAsrRegistry {
    fn default() -> Self {
        Self::builtin()
    }
}

/// Returns `true` when `model_id` is a built-in cross-platform ONNX Whisper INT8 model.
pub fn is_onnx_whisper_model_id(model_id: &str) -> bool {
    matches!(
        model_id,
        WHISPER_BASE_INT8_MODEL_ID | WHISPER_SMALL_INT8_MODEL_ID
    )
}

/// Short user-facing name for a built-in ONNX Whisper model tier.
pub fn whisper_model_display_label(model_id: &str) -> &'static str {
    match model_id {
        WHISPER_SMALL_INT8_MODEL_ID => "Whisper Small",
        _ => "Whisper Base",
    }
}

impl LocalAsrRegistry {
    /// Construct the built-in registry containing MIT Whisper Base INT8 (CPU fast tier),
    /// MIT Whisper Small INT8 (CPU balanced quality tier), and Apache-2.0 Qwen3-ASR 0.6B Q8_0
    /// (Apple Silicon Metal GPU flagship tier).
    pub fn builtin() -> Self {
        Self {
            models: vec![
                LocalAsrModelDescriptor {
                    id: WHISPER_BASE_INT8_MODEL_ID.into(),
                    display_name: "Whisper Base (INT8)".into(),
                    version: WHISPER_BASE_INT8_VERSION.into(),
                    license: WHISPER_BASE_INT8_LICENSE.into(),
                    backend: LocalAsrBackendKind::OnnxWhisper,
                    required_asset_ids: WHISPER_BASE_INT8_ASSET_IDS
                        .iter()
                        .map(|id| (*id).to_owned())
                        .collect(),
                    supports_language_hint: true,
                },
                LocalAsrModelDescriptor {
                    id: WHISPER_SMALL_INT8_MODEL_ID.into(),
                    display_name: "Whisper Small (INT8)".into(),
                    version: WHISPER_SMALL_INT8_VERSION.into(),
                    license: WHISPER_SMALL_INT8_LICENSE.into(),
                    backend: LocalAsrBackendKind::OnnxWhisper,
                    required_asset_ids: WHISPER_SMALL_INT8_ASSET_IDS
                        .iter()
                        .map(|id| (*id).to_owned())
                        .collect(),
                    supports_language_hint: true,
                },
                LocalAsrModelDescriptor {
                    id: QWEN3_ASR_0_6B_Q8_MODEL_ID.into(),
                    display_name: "Qwen3-ASR 0.6B (Q8_0 Metal)".into(),
                    version: QWEN3_ASR_0_6B_VERSION.into(),
                    license: QWEN3_ASR_0_6B_LICENSE.into(),
                    backend: LocalAsrBackendKind::CandleQwen3Metal,
                    required_asset_ids: QWEN3_ASR_0_6B_ASSET_IDS
                        .iter()
                        .map(|id| (*id).to_owned())
                        .collect(),
                    supports_language_hint: true,
                },
            ],
        }
    }

    pub fn list(&self) -> &[LocalAsrModelDescriptor] {
        &self.models
    }

    pub fn get(&self, model_id: &str) -> Option<&LocalAsrModelDescriptor> {
        self.models.iter().find(|entry| entry.id == model_id)
    }

    pub fn register(&mut self, descriptor: LocalAsrModelDescriptor) {
        if let Some(existing) = self.models.iter_mut().find(|m| m.id == descriptor.id) {
            *existing = descriptor;
        } else {
            self.models.push(descriptor);
        }
    }
}

/// Verified filesystem paths required to initialize `OrtWhisperBackend`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WhisperAssetPaths {
    pub encoder_path: PathBuf,
    pub decoder_path: PathBuf,
    pub tokens_path: PathBuf,
    pub ort_dylib_path: PathBuf,
}

/// Readiness summary for local on-device ASR execution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalAsrReadiness {
    pub model_id: String,
    pub ready: bool,
    pub assets_ready: bool,
    pub ort_ready: bool,
    pub blocked_reason: Option<String>,
    pub detail: Option<String>,
}

/// Inspect readiness of the requested local ASR model without loading ONNX sessions.
pub fn inspect_local_asr_readiness(
    assets: Option<&VoiceAssetManager>,
    model_id: Option<&str>,
    verify_hashes: bool,
) -> LocalAsrReadiness {
    let ort_inspection = inspect_ort_runtime(assets, verify_hashes);
    inspect_local_asr_readiness_from_statuses(
        assets,
        model_id,
        verify_hashes,
        &ort_inspection,
        None,
    )
}

/// Derive local ASR readiness using a precomputed ORT inspection and optional
/// per-asset status snapshot so a single status query inspects each asset at most once.
pub(crate) fn inspect_local_asr_readiness_from_statuses(
    assets: Option<&VoiceAssetManager>,
    model_id: Option<&str>,
    verify_hashes: bool,
    ort_inspection: &OrtRuntimeSource,
    prefetched: Option<&HashMap<String, Result<AssetInstallStatus, String>>>,
) -> LocalAsrReadiness {
    let resolved_model_id = model_id
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or(WHISPER_BASE_INT8_MODEL_ID)
        .to_owned();

    let registry = LocalAsrRegistry::builtin();
    let Some(descriptor) = registry.get(&resolved_model_id) else {
        return LocalAsrReadiness {
            model_id: resolved_model_id.clone(),
            ready: false,
            assets_ready: false,
            ort_ready: false,
            blocked_reason: Some("local_model_unknown".into()),
            detail: Some(format!("Unknown local ASR model '{resolved_model_id}'")),
        };
    };

    let (ort_ready, ort_detail) = match ort_inspection {
        OrtRuntimeSource::Asset { .. } | OrtRuntimeSource::EnvOverride { .. } => (true, None),
        OrtRuntimeSource::Invalid { detail, .. } | OrtRuntimeSource::Missing(detail) => {
            (false, Some(detail.clone()))
        }
    };

    if descriptor.backend == LocalAsrBackendKind::CandleQwen3Metal
        && let Err(metal_reason) = probe_qwen3_metal_support()
    {
        return LocalAsrReadiness {
            model_id: resolved_model_id,
            ready: false,
            assets_ready: false,
            ort_ready,
            blocked_reason: Some("local_metal_unsupported".into()),
            detail: Some(metal_reason),
        };
    }

    if assets.is_none() && prefetched.is_none() {
        return LocalAsrReadiness {
            model_id: resolved_model_id,
            ready: false,
            assets_ready: false,
            ort_ready,
            blocked_reason: Some("local_assets_not_installed".into()),
            detail: Some("Voice assets directory is unavailable".into()),
        };
    }

    let mut missing = Vec::new();
    let mut corrupted = Vec::new();
    for asset_id in &descriptor.required_asset_ids {
        let owned_status;
        let status_ref = if let Some(map) = prefetched {
            map.get(asset_id)
        } else {
            owned_status = assets.map(|mgr| {
                mgr.status(asset_id, verify_hashes)
                    .map_err(|err| err.to_string())
            });
            owned_status.as_ref()
        };
        match status_ref {
            Some(Ok(AssetInstallStatus::Installed { verified: true, .. })) => {}
            Some(Ok(AssetInstallStatus::Installed {
                verified: false, ..
            })) if !verify_hashes => {}
            Some(Ok(AssetInstallStatus::NotInstalled)) | None => missing.push(asset_id.as_str()),
            Some(Ok(AssetInstallStatus::Corrupted { reason, .. })) => {
                corrupted.push(format!("{asset_id}: {reason}"));
            }
            Some(Ok(AssetInstallStatus::Installed {
                verified: false, ..
            })) => {
                corrupted.push(format!("{asset_id}: checksum verification failed"));
            }
            Some(Err(err)) => {
                corrupted.push(format!("{asset_id}: {err}"));
            }
        }
    }

    let assets_ready = missing.is_empty() && corrupted.is_empty();
    let requires_ort = descriptor.backend == LocalAsrBackendKind::OnnxWhisper;
    let (blocked_reason, detail) = if !corrupted.is_empty() {
        (
            Some("local_assets_corrupted".into()),
            Some(corrupted.join("; ")),
        )
    } else if !missing.is_empty() {
        (
            Some("local_assets_not_installed".into()),
            Some(format!("Missing local ASR assets: {}", missing.join(", "))),
        )
    } else if requires_ort && !ort_ready {
        (Some("local_runtime_missing".into()), ort_detail)
    } else {
        (None, None)
    };

    LocalAsrReadiness {
        model_id: resolved_model_id,
        ready: blocked_reason.is_none(),
        assets_ready,
        ort_ready,
        blocked_reason,
        detail,
    }
}

/// Resolve SHA-256-verified local paths for Whisper Base INT8 assets and ONNX Runtime dylib.
pub fn resolve_whisper_asset_paths(
    assets: &VoiceAssetManager,
) -> Result<WhisperAssetPaths, VoiceError> {
    resolve_whisper_asset_paths_for_model(assets, WHISPER_BASE_INT8_MODEL_ID)
}

type LocalWhisperCacheInvalidator = Arc<dyn Fn(Option<&str>) + Send + Sync>;

static LOCAL_WHISPER_CACHE_EPOCH: AtomicU64 = AtomicU64::new(0);

fn local_whisper_cache_invalidators() -> &'static Mutex<Vec<LocalWhisperCacheInvalidator>> {
    static LISTENERS: OnceLock<Mutex<Vec<LocalWhisperCacheInvalidator>>> = OnceLock::new();
    LISTENERS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Monotonic invalidation epoch incremented whenever local Whisper assets or
/// active dictation targets change in this process.
pub fn local_whisper_cache_epoch() -> u64 {
    LOCAL_WHISPER_CACHE_EPOCH.load(Ordering::Acquire)
}

/// Register a process-local cache invalidator invoked when `VoiceAssetsCoordinator`
/// unloads or reconciles local Whisper engines. `keep_model_id` is `Some(id)` when a
/// specific ONNX Whisper tier remains active, or `None` to evict all cached engines.
pub fn register_local_whisper_cache_invalidator(listener: LocalWhisperCacheInvalidator) {
    let mut guard = local_whisper_cache_invalidators()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.push(listener);
}

/// Broadcast a cache reconciliation/invalidation event to process-local streaming
/// Whisper engine caches (such as the Workbench binding's resident engine cache).
pub fn notify_local_whisper_cache_reconcile(keep_model_id: Option<&str>) {
    LOCAL_WHISPER_CACHE_EPOCH.fetch_add(1, Ordering::AcqRel);
    let listeners: Vec<LocalWhisperCacheInvalidator> = {
        let guard = local_whisper_cache_invalidators()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.clone()
    };
    for listener in listeners {
        listener(keep_model_id);
    }
}

/// Resolve SHA-256-verified local paths for the selected ONNX Whisper model tier
/// (`whisper-base-int8` or `whisper-small-int8`) and the ONNX Runtime dylib.
pub fn resolve_whisper_asset_paths_for_model(
    assets: &VoiceAssetManager,
    model_id: &str,
) -> Result<WhisperAssetPaths, VoiceError> {
    resolve_whisper_asset_paths_for_model_checked(assets, model_id, true)
}

/// Resolve local paths for the selected ONNX Whisper model tier, optionally skipping
/// full SHA-256 reads (`verify_hashes = false`) so callers with a `FileStamp` cache
/// can inspect metadata cheaply on hot paths and run full SHA-256 only on cold load
/// or file change.
pub fn resolve_whisper_asset_paths_for_model_checked(
    assets: &VoiceAssetManager,
    model_id: &str,
    verify_hashes: bool,
) -> Result<WhisperAssetPaths, VoiceError> {
    let (encoder_id, decoder_id, tokens_id, model_label) = match model_id {
        WHISPER_BASE_INT8_MODEL_ID => (
            WHISPER_BASE_INT8_ENCODER_ASSET_ID,
            WHISPER_BASE_INT8_DECODER_ASSET_ID,
            WHISPER_BASE_INT8_TOKENS_ASSET_ID,
            "Whisper Base",
        ),
        WHISPER_SMALL_INT8_MODEL_ID => (
            WHISPER_SMALL_INT8_ENCODER_ASSET_ID,
            WHISPER_SMALL_INT8_DECODER_ASSET_ID,
            WHISPER_SMALL_INT8_TOKENS_ASSET_ID,
            "Whisper Small",
        ),
        other => {
            return Err(VoiceError::InvalidConfig(format!(
                "Unsupported local Whisper model '{other}'"
            )));
        }
    };

    let resolve_asset = |asset_id: &str| -> Result<PathBuf, VoiceError> {
        match assets.status(asset_id, verify_hashes) {
            Ok(AssetInstallStatus::Installed {
                path,
                verified: true,
                ..
            }) => Ok(path),
            Ok(AssetInstallStatus::Installed {
                path,
                verified: false,
                ..
            }) if !verify_hashes => Ok(path),
            Ok(AssetInstallStatus::NotInstalled) => Err(VoiceError::Backend(format!(
                "Local voice asset '{asset_id}' is not installed. Download {model_label} in Dictation settings."
            ))),
            Ok(AssetInstallStatus::Corrupted { reason, .. }) => Err(VoiceError::Backend(format!(
                "Local voice asset '{asset_id}' failed SHA-256 verification: {reason}"
            ))),
            Ok(AssetInstallStatus::Installed {
                verified: false, ..
            }) => Err(VoiceError::Backend(format!(
                "Local voice asset '{asset_id}' could not be verified"
            ))),
            Err(err) => Err(VoiceError::Backend(format!(
                "Local voice asset '{asset_id}' is unavailable: {err}"
            ))),
        }
    };

    let encoder_path = resolve_asset(encoder_id)?;
    let decoder_path = resolve_asset(decoder_id)?;
    let tokens_path = resolve_asset(tokens_id)?;
    let ort_dylib_path = resolve_ort_dylib_path_with_verification(assets, verify_hashes)
        .map_err(VoiceError::Backend)?;

    Ok(WhisperAssetPaths {
        encoder_path,
        decoder_path,
        tokens_path,
        ort_dylib_path,
    })
}

/// Decode a standard RIFF/WAVE PCM16 buffer into 16 kHz mono PCM16 samples.
///
/// Supports arbitrary channel counts (downmixed by arithmetic mean) and common PCM
/// sample rates (resampled cleanly via linear interpolation to 16 kHz).
pub fn decode_wav_to_16khz_mono_pcm16(wav: &[u8]) -> Result<Vec<i16>, VoiceError> {
    if wav.len() < 44 || &wav[0..4] != b"RIFF" || &wav[8..12] != b"WAVE" {
        return Err(VoiceError::InvalidAudio(
            "Input is not a valid RIFF/WAVE recording".into(),
        ));
    }

    let mut cursor = 12usize;
    let mut audio_format: Option<u16> = None;
    let mut channels: Option<u16> = None;
    let mut sample_rate: Option<u32> = None;
    let mut bits_per_sample: Option<u16> = None;
    let mut data_slice: Option<&[u8]> = None;

    while let Some(header_end) = cursor.checked_add(8)
        && header_end <= wav.len()
    {
        let chunk_id = &wav[cursor..cursor + 4];
        let chunk_len = u32::from_le_bytes(
            wav[cursor + 4..header_end]
                .try_into()
                .expect("4-byte chunk length"),
        ) as usize;
        let payload_start = header_end;
        let payload_end = payload_start.checked_add(chunk_len).ok_or_else(|| {
            VoiceError::InvalidAudio("WAV chunk length overflowed buffer bounds".into())
        })?;
        if payload_end > wav.len() {
            return Err(VoiceError::InvalidAudio(
                "WAV chunk length exceeds recording size".into(),
            ));
        }

        if chunk_id == b"fmt " {
            if chunk_len < 16 {
                return Err(VoiceError::InvalidAudio(
                    "WAV fmt chunk is truncated".into(),
                ));
            }
            let fmt = &wav[payload_start..payload_end];
            audio_format = Some(u16::from_le_bytes([fmt[0], fmt[1]]));
            channels = Some(u16::from_le_bytes([fmt[2], fmt[3]]));
            sample_rate = Some(u32::from_le_bytes([fmt[4], fmt[5], fmt[6], fmt[7]]));
            bits_per_sample = Some(u16::from_le_bytes([fmt[14], fmt[15]]));
        } else if chunk_id == b"data" {
            data_slice = Some(&wav[payload_start..payload_end]);
            break;
        }

        // RIFF chunks are word-aligned (odd sizes include a single pad byte).
        let advance = chunk_len
            .checked_add(chunk_len & 1)
            .ok_or_else(|| VoiceError::InvalidAudio("WAV chunk alignment overflow".into()))?;
        cursor = payload_start
            .checked_add(advance)
            .ok_or_else(|| VoiceError::InvalidAudio("WAV chunk offset overflow".into()))?;
    }

    let fmt =
        audio_format.ok_or_else(|| VoiceError::InvalidAudio("Missing WAV fmt chunk".into()))?;
    let num_channels = channels.unwrap_or(0) as usize;
    let src_rate = sample_rate.unwrap_or(0);
    let bps = bits_per_sample.unwrap_or(0);
    let data =
        data_slice.ok_or_else(|| VoiceError::InvalidAudio("Missing WAV data chunk".into()))?;

    if fmt != 1 {
        return Err(VoiceError::InvalidAudio(format!(
            "Unsupported WAV format code {fmt}; expected PCM (1)"
        )));
    }
    if num_channels == 0 || num_channels > 8 {
        return Err(VoiceError::InvalidAudio(format!(
            "Unsupported WAV channel count {num_channels}"
        )));
    }
    if !(8_000..=192_000).contains(&src_rate) {
        return Err(VoiceError::InvalidAudio(format!(
            "Unsupported WAV sample rate {src_rate} Hz"
        )));
    }
    if bps != 16 {
        return Err(VoiceError::InvalidAudio(format!(
            "Unsupported WAV bit depth {bps}; expected 16-bit PCM"
        )));
    }

    let frame_bytes = num_channels * 2;
    let total_frames = data.len() / frame_bytes;
    if total_frames == 0 {
        return Err(VoiceError::EmptyAudio);
    }

    // Pre-validate duration/sample ceiling BEFORE allocating mono or resampled buffers.
    let estimated_16k_samples =
        ((total_frames as u128) * u128::from(VOICE_SAMPLE_RATE_HZ)).div_ceil(u128::from(src_rate));
    if estimated_16k_samples > MAX_LOCAL_ASR_SESSION_SAMPLES as u128 {
        return Err(VoiceError::DurationLimitExceeded {
            limit_ms: MAX_LOCAL_ASR_SESSION_DURATION_MS,
            attempted_ms: ((total_frames as u64).saturating_mul(1000)) / u64::from(src_rate),
        });
    }

    let mut mono = Vec::with_capacity(total_frames);
    for frame_idx in 0..total_frames {
        let base = frame_idx * frame_bytes;
        if num_channels == 1 {
            mono.push(i16::from_le_bytes([data[base], data[base + 1]]));
        } else {
            let mut sum: i32 = 0;
            for ch in 0..num_channels {
                let offset = base + ch * 2;
                sum += i32::from(i16::from_le_bytes([data[offset], data[offset + 1]]));
            }
            mono.push((sum / num_channels as i32) as i16);
        }
    }

    if src_rate == VOICE_SAMPLE_RATE_HZ {
        return Ok(mono);
    }

    Ok(resample_linear_pcm16(&mono, src_rate, VOICE_SAMPLE_RATE_HZ))
}

fn resample_linear_pcm16(input: &[i16], src_rate: u32, dst_rate: u32) -> Vec<i16> {
    if input.is_empty() || src_rate == dst_rate {
        return input.to_vec();
    }
    let ratio = f64::from(src_rate) / f64::from(dst_rate);
    let out_len = ((input.len() as f64) / ratio).round().max(1.0) as usize;
    let last_idx = input.len() - 1;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = (i as f64) * ratio;
        let idx = (pos.floor() as usize).min(last_idx);
        let next = (idx + 1).min(last_idx);
        let frac = (pos - idx as f64) as f32;
        let interpolated = f32::from(input[idx]) * (1.0 - frac) + f32::from(input[next]) * frac;
        out.push(
            interpolated
                .round()
                .clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16,
        );
    }
    out
}

/// Split arbitrarily long 16 kHz mono PCM16 audio into 30-second windows for Whisper.
pub fn split_into_whisper_windows(samples: &[i16]) -> Vec<&[i16]> {
    if samples.is_empty() {
        return Vec::new();
    }
    samples.chunks(WHISPER_CHUNK_SAMPLES).collect()
}

/// Compute OpenAI Whisper's normalized 80-Mel log-Mel spectrogram of shape `[80, 3000]`
/// (row-major `mel[m * 3000 + frame]`) from up to 30 seconds of 16 kHz mono PCM16 audio.
///
/// Audio shorter than 30 seconds is zero-padded; audio longer than 30 seconds is truncated
/// to the first 30 seconds (callers should chunk longer audio with `split_into_whisper_windows`).
pub fn whisper_log_mel_spectrogram(samples: &[i16]) -> Vec<f32> {
    let filters = whisper_mel_filters();
    let window = whisper_hann_window();

    // Prepare 30s normalized audio with reflection padding of N_FFT / 2 on each side.
    let pad = WHISPER_N_FFT / 2;
    let mut audio = vec![0.0f32; WHISPER_CHUNK_SAMPLES];
    let copy_len = samples.len().min(WHISPER_CHUNK_SAMPLES);
    for (dst, &s) in audio[..copy_len].iter_mut().zip(&samples[..copy_len]) {
        *dst = f32::from(s) / 32768.0;
    }

    let mut padded = vec![0.0f32; WHISPER_CHUNK_SAMPLES + 2 * pad];
    // Left reflection pad: audio[pad], audio[pad-1], ..., audio[1]
    for i in 0..pad {
        padded[i] = audio[pad - i];
    }
    padded[pad..pad + WHISPER_CHUNK_SAMPLES].copy_from_slice(&audio);
    // Right reflection pad: audio[N-2], audio[N-3], ..., audio[N-1-pad]
    for i in 0..pad {
        padded[pad + WHISPER_CHUNK_SAMPLES + i] = audio[WHISPER_CHUNK_SAMPLES - 2 - i];
    }

    let mut mel = vec![0.0f32; WHISPER_N_MELS * WHISPER_N_FRAMES];
    let mut frame_re = [0.0f32; WHISPER_N_FFT];
    let mut power = [0.0f32; WHISPER_N_FREQ_BINS];
    let mut max_log = f32::NEG_INFINITY;

    for frame_idx in 0..WHISPER_N_FRAMES {
        let start = frame_idx * WHISPER_HOP_LENGTH;
        for n in 0..WHISPER_N_FFT {
            frame_re[n] = padded[start + n] * window[n];
        }
        fft_400_real_power(&frame_re, &mut power);

        for m in 0..WHISPER_N_MELS {
            let filter_row = &filters[m * WHISPER_N_FREQ_BINS..(m + 1) * WHISPER_N_FREQ_BINS];
            let mut energy = 0.0f32;
            for k in 0..WHISPER_N_FREQ_BINS {
                energy += filter_row[k] * power[k];
            }
            let log_val = energy.max(1e-10).log10();
            if log_val > max_log {
                max_log = log_val;
            }
            mel[m * WHISPER_N_FRAMES + frame_idx] = log_val;
        }
    }

    let floor = max_log - 8.0;
    for val in &mut mel {
        *val = (val.max(floor) + 4.0) / 4.0;
    }

    mel
}

fn whisper_hann_window() -> &'static [f32; WHISPER_N_FFT] {
    static HANN: OnceLock<[f32; WHISPER_N_FFT]> = OnceLock::new();
    HANN.get_or_init(|| {
        let mut w = [0.0f32; WHISPER_N_FFT];
        for (n, slot) in w.iter_mut().enumerate() {
            *slot = 0.5 * (1.0 - (2.0 * PI * (n as f32) / (WHISPER_N_FFT as f32)).cos());
        }
        w
    })
}

/// Slaney Mel scale conversion matching `librosa.filters.mel(..., htk=False, norm='slaney')`
/// used by OpenAI Whisper.
pub(crate) fn hz_to_mel_slaney(freq_hz: f64) -> f64 {
    const F_MIN: f64 = 0.0;
    const F_SP: f64 = 200.0 / 3.0;
    const MIN_LOG_HZ: f64 = 1000.0;
    const MIN_LOG_MEL: f64 = (MIN_LOG_HZ - F_MIN) / F_SP;
    let logstep = 6.4f64.ln() / 27.0;
    if freq_hz >= MIN_LOG_HZ {
        MIN_LOG_MEL + (freq_hz / MIN_LOG_HZ).ln() / logstep
    } else {
        (freq_hz - F_MIN) / F_SP
    }
}

pub(crate) fn mel_to_hz_slaney(mel: f64) -> f64 {
    const F_MIN: f64 = 0.0;
    const F_SP: f64 = 200.0 / 3.0;
    const MIN_LOG_HZ: f64 = 1000.0;
    const MIN_LOG_MEL: f64 = (MIN_LOG_HZ - F_MIN) / F_SP;
    let logstep = 6.4f64.ln() / 27.0;
    if mel >= MIN_LOG_MEL {
        MIN_LOG_HZ * (logstep * (mel - MIN_LOG_MEL)).exp()
    } else {
        F_MIN + F_SP * mel
    }
}

fn whisper_mel_filters() -> &'static [f32] {
    static FILTERS: OnceLock<Vec<f32>> = OnceLock::new();
    FILTERS.get_or_init(|| {
        let sr = WHISPER_SAMPLE_RATE as f64;
        let f_min = 0.0f64;
        let f_max = sr / 2.0;

        let fft_freqs: Vec<f64> = (0..WHISPER_N_FREQ_BINS)
            .map(|k| (k as f64) * sr / (WHISPER_N_FFT as f64))
            .collect();

        let mel_min = hz_to_mel_slaney(f_min);
        let mel_max = hz_to_mel_slaney(f_max);
        let n_points = WHISPER_N_MELS + 2;
        let mel_f: Vec<f64> = (0..n_points)
            .map(|i| {
                let mel = mel_min + (mel_max - mel_min) * (i as f64) / ((n_points - 1) as f64);
                mel_to_hz_slaney(mel)
            })
            .collect();

        let mut weights = vec![0.0f32; WHISPER_N_MELS * WHISPER_N_FREQ_BINS];
        for m in 0..WHISPER_N_MELS {
            let f_left = mel_f[m];
            let f_center = mel_f[m + 1];
            let f_right = mel_f[m + 2];
            let enorm = 2.0 / (f_right - f_left);
            for (k, &f) in fft_freqs.iter().enumerate() {
                let lower = (f - f_left) / (f_center - f_left);
                let upper = (f_right - f) / (f_right - f_center);
                let w = lower.min(upper).max(0.0) * enorm;
                weights[m * WHISPER_N_FREQ_BINS + k] = w as f32;
            }
        }
        weights
    })
}

#[derive(Clone, Copy, Default)]
struct Complex {
    re: f32,
    im: f32,
}

impl Complex {
    #[inline]
    fn new(re: f32, im: f32) -> Self {
        Self { re, im }
    }

    #[inline]
    fn add(self, other: Self) -> Self {
        Self {
            re: self.re + other.re,
            im: self.im + other.im,
        }
    }

    #[inline]
    fn sub(self, other: Self) -> Self {
        Self {
            re: self.re - other.re,
            im: self.im - other.im,
        }
    }

    #[inline]
    fn mul(self, other: Self) -> Self {
        Self {
            re: self.re * other.re - self.im * other.im,
            im: self.re * other.im + self.im * other.re,
        }
    }
}

struct Fft400Tables {
    twiddle_25x16: [[Complex; 16]; 25],
    twiddle_5x5: [[Complex; 5]; 5],
    twiddle_5: [Complex; 5],
    twiddle_16: [Complex; 8],
}

fn fft_400_tables() -> &'static Fft400Tables {
    static TABLES: OnceLock<Fft400Tables> = OnceLock::new();
    TABLES.get_or_init(|| {
        let mut twiddle_25x16 = [[Complex::default(); 16]; 25];
        for (r, row) in twiddle_25x16.iter_mut().enumerate() {
            for (c, cell) in row.iter_mut().enumerate() {
                let angle = -2.0 * PI * ((r * c) as f32) / 400.0;
                *cell = Complex::new(angle.cos(), angle.sin());
            }
        }
        let mut twiddle_5x5 = [[Complex::default(); 5]; 5];
        for (r, row) in twiddle_5x5.iter_mut().enumerate() {
            for (c, cell) in row.iter_mut().enumerate() {
                let angle = -2.0 * PI * ((r * c) as f32) / 25.0;
                *cell = Complex::new(angle.cos(), angle.sin());
            }
        }
        let mut twiddle_5 = [Complex::default(); 5];
        for (k, cell) in twiddle_5.iter_mut().enumerate() {
            let angle = -2.0 * PI * (k as f32) / 5.0;
            *cell = Complex::new(angle.cos(), angle.sin());
        }
        let mut twiddle_16 = [Complex::default(); 8];
        for (k, cell) in twiddle_16.iter_mut().enumerate() {
            let angle = -2.0 * PI * (k as f32) / 16.0;
            *cell = Complex::new(angle.cos(), angle.sin());
        }
        Fft400Tables {
            twiddle_25x16,
            twiddle_5x5,
            twiddle_5,
            twiddle_16,
        }
    })
}

#[inline]
fn dft_5(inp: [Complex; 5], w: &[Complex; 5]) -> [Complex; 5] {
    let mut out = [Complex::default(); 5];
    for k in 0..5 {
        let mut acc = inp[0];
        for n in 1..5 {
            acc = acc.add(inp[n].mul(w[(k * n) % 5]));
        }
        out[k] = acc;
    }
    out
}

#[inline]
fn fft_25(buf: &mut [Complex; 25], tables: &Fft400Tables) {
    // Cooley-Tukey 5 x 5
    let mut tmp = [[Complex::default(); 5]; 5];
    for c in 0..5 {
        let col = [buf[c], buf[5 + c], buf[10 + c], buf[15 + c], buf[20 + c]];
        let res = dft_5(col, &tables.twiddle_5);
        for r in 0..5 {
            tmp[r][c] = res[r].mul(tables.twiddle_5x5[r][c]);
        }
    }
    for r in 0..5 {
        let row = dft_5(tmp[r], &tables.twiddle_5);
        for c in 0..5 {
            buf[r + 5 * c] = row[c];
        }
    }
}

#[inline]
fn fft_16(buf: &mut [Complex; 16], w16: &[Complex; 8]) {
    // Bit-reversal permutation for N=16
    const REV: [usize; 16] = [0, 8, 4, 12, 2, 10, 6, 14, 1, 9, 5, 13, 3, 11, 7, 15];
    let orig = *buf;
    for (i, &r) in REV.iter().enumerate() {
        buf[i] = orig[r];
    }
    for stage in [2usize, 4, 8, 16] {
        let half = stage / 2;
        let step = 16 / stage;
        for start in (0..16).step_by(stage) {
            for j in 0..half {
                let tw = w16[j * step];
                let u = buf[start + j];
                let v = buf[start + j + half].mul(tw);
                buf[start + j] = u.add(v);
                buf[start + j + half] = u.sub(v);
            }
        }
    }
}

/// Exact 400-point real-to-power-spectrum FFT using Cooley-Tukey 25 x 16 factorization.
pub(crate) fn fft_400_real_power(
    input: &[f32; WHISPER_N_FFT],
    power_out: &mut [f32; WHISPER_N_FREQ_BINS],
) {
    let tables = fft_400_tables();
    // Arrange input[n] with n = 16*n1 + n2 (n1 in 0..25, n2 in 0..16)
    let mut mid = [[Complex::default(); 16]; 25];
    for n2 in 0..16 {
        let mut col = [Complex::default(); 25];
        for n1 in 0..25 {
            col[n1] = Complex::new(input[16 * n1 + n2], 0.0);
        }
        fft_25(&mut col, tables);
        for k1 in 0..25 {
            mid[k1][n2] = col[k1].mul(tables.twiddle_25x16[k1][n2]);
        }
    }

    for (k1, mid_row) in mid.iter().enumerate() {
        let mut row = *mid_row;
        fft_16(&mut row, &tables.twiddle_16);
        for (k2, &c) in row.iter().enumerate() {
            let k = k1 + 25 * k2;
            if k < WHISPER_N_FREQ_BINS {
                power_out[k] = c.re * c.re + c.im * c.im;
            }
        }
    }
}

/// Parsed Whisper token vocabulary loaded from `base-tokens.txt` (`<base64> <id>`).
#[derive(Clone, Debug)]
pub struct WhisperTokenTable {
    id_to_bytes: Vec<Option<Vec<u8>>>,
}

impl WhisperTokenTable {
    /// Load and parse a sherpa-onnx Whisper `tokens.txt` file from disk.
    pub fn from_file(path: &Path) -> Result<Self, VoiceError> {
        let content = fs::read_to_string(path).map_err(|err| {
            VoiceError::Backend(format!(
                "Failed reading Whisper token vocabulary at {}: {err}",
                path.display()
            ))
        })?;
        Self::parse(&content)
    }

    /// Parse sherpa-onnx Whisper `tokens.txt` content (`<base64_bytes> <token_id>` per line).
    pub fn parse(content: &str) -> Result<Self, VoiceError> {
        let mut entries: Vec<(usize, Vec<u8>)> = Vec::new();
        let mut max_id = 0usize;

        for (line_no, raw_line) in content.lines().enumerate() {
            let line = raw_line.trim();
            if line.is_empty() {
                continue;
            }
            let mut parts = line.split_whitespace();
            let Some(encoded) = parts.next() else {
                continue;
            };
            let Some(id_str) = parts.next() else {
                return Err(VoiceError::Backend(format!(
                    "Malformed Whisper tokens.txt line {}: missing token ID",
                    line_no + 1
                )));
            };
            let id: usize = id_str.parse().map_err(|err| {
                VoiceError::Backend(format!(
                    "Invalid token ID on Whisper tokens.txt line {}: {err}",
                    line_no + 1
                ))
            })?;
            if id > MAX_WHISPER_TOKEN_ID {
                return Err(VoiceError::Backend(format!(
                    "Whisper token ID {id} on line {} exceeds limit ({MAX_WHISPER_TOKEN_ID})",
                    line_no + 1
                )));
            }
            // Line 50256 in sherpa-onnx Whisper tokens.txt uses `=` for the empty EOT sentinel.
            let decoded = if encoded == "=" {
                Vec::new()
            } else {
                BASE64_STANDARD.decode(encoded).map_err(|err| {
                    VoiceError::Backend(format!(
                        "Invalid base64 token on Whisper tokens.txt line {}: {err}",
                        line_no + 1
                    ))
                })?
            };
            max_id = max_id.max(id);
            entries.push((id, decoded));
        }

        if entries.is_empty() {
            return Err(VoiceError::Backend(
                "Whisper tokens.txt vocabulary is empty".into(),
            ));
        }

        let mut id_to_bytes = vec![None; max_id + 1];
        for (id, bytes) in entries {
            id_to_bytes[id] = Some(bytes);
        }

        Ok(Self { id_to_bytes })
    }

    pub fn len(&self) -> usize {
        self.id_to_bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.id_to_bytes.is_empty()
    }

    /// Decode generated Whisper token IDs into clean UTF-8 text, stripping special
    /// control tokens (`>= eot` or `<|...|>`) and normalizing surrounding whitespace.
    pub fn decode_tokens(&self, token_ids: &[i64], eot_token: i64) -> String {
        let mut raw_bytes = Vec::new();
        for &id in token_ids {
            if id < 0 || id >= eot_token {
                continue;
            }
            if let Some(Some(bytes)) = self.id_to_bytes.get(id as usize) {
                raw_bytes.extend_from_slice(bytes);
            }
        }
        let text = String::from_utf8_lossy(&raw_bytes);
        clean_whisper_transcript(&text)
    }
}

/// Strip any stray Whisper special tags (`<|...|>`) and normalize whitespace.
pub fn clean_whisper_transcript(raw: &str) -> String {
    let mut stripped = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find("<|") {
        stripped.push_str(&rest[..start]);
        let after_start = &rest[start + 2..];
        if let Some(end) = after_start.find("|>") {
            rest = &after_start[end + 2..];
        } else {
            stripped.push_str(&rest[start..]);
            rest = "";
            break;
        }
    }
    stripped.push_str(rest);

    let mut normalized = String::with_capacity(stripped.len());
    let mut prev_space = false;
    for ch in stripped.trim().chars() {
        if ch.is_whitespace() {
            if !prev_space {
                normalized.push(' ');
                prev_space = true;
            }
        } else {
            normalized.push(ch);
            prev_space = false;
        }
    }
    normalized
}

/// Normalize BCP-47 / human language hints (e.g. `zh-CN`, `en_US`, `pt-BR`) to
/// Whisper ISO-639-1 language codes (`zh`, `en`, `pt`).
pub fn normalize_whisper_language_hint(hint: &str) -> Option<String> {
    let trimmed = hint.trim().to_ascii_lowercase();
    if trimmed.is_empty() || trimmed == "auto" {
        return None;
    }
    let primary = trimmed
        .split(['-', '_'])
        .next()
        .unwrap_or(trimmed.as_str())
        .trim();
    if primary.is_empty() {
        return None;
    }
    let mapped = match primary {
        "chinese" | "mandarin" | "cmn" | "zho" => "zh",
        "english" | "eng" => "en",
        "japanese" | "jpn" => "ja",
        "korean" | "kor" => "ko",
        "german" | "deu" | "ger" => "de",
        "french" | "fra" | "fre" => "fr",
        "spanish" | "spa" => "es",
        "italian" | "ita" => "it",
        "portuguese" | "por" => "pt",
        "russian" | "rus" => "ru",
        "cantonese" | "yue" => "yue",
        other => other,
    };
    Some(mapped.to_owned())
}

/// Runtime metadata extracted from the Whisper ONNX encoder (with canonical Whisper Base defaults).
#[derive(Clone, Debug)]
pub struct WhisperModelConfig {
    pub n_mels: usize,
    pub n_text_layer: usize,
    pub n_text_ctx: usize,
    pub n_text_state: usize,
    pub n_vocab: usize,
    pub sot: i64,
    pub eot: i64,
    pub transcribe: i64,
    pub no_timestamps: i64,
    pub language_tokens: HashMap<String, i64>,
    pub all_language_token_ids: Vec<i64>,
}

impl Default for WhisperModelConfig {
    fn default() -> Self {
        let mut language_tokens = HashMap::new();
        // Canonical OpenAI Whisper multilingual language token IDs (v1/v2/base/small/medium).
        let canonical_langs: &[(&str, i64)] = &[
            ("en", 50_259),
            ("zh", 50_260),
            ("de", 50_261),
            ("es", 50_262),
            ("ru", 50_263),
            ("ko", 50_264),
            ("fr", 50_265),
            ("ja", 50_266),
            ("pt", 50_267),
            ("tr", 50_268),
            ("pl", 50_269),
            ("ca", 50_270),
            ("nl", 50_271),
            ("ar", 50_272),
            ("sv", 50_273),
            ("it", 50_274),
            ("id", 50_275),
            ("hi", 50_276),
            ("fi", 50_277),
            ("vi", 50_278),
            ("he", 50_279),
            ("uk", 50_280),
            ("th", 50_289),
            ("yue", 50_358),
        ];
        let mut all_language_token_ids = Vec::with_capacity(canonical_langs.len());
        for &(code, id) in canonical_langs {
            language_tokens.insert(code.to_owned(), id);
            all_language_token_ids.push(id);
        }
        Self {
            n_mels: WHISPER_N_MELS,
            n_text_layer: WHISPER_DEFAULT_N_TEXT_LAYER,
            n_text_ctx: WHISPER_DEFAULT_N_TEXT_CTX,
            n_text_state: WHISPER_DEFAULT_N_TEXT_STATE,
            n_vocab: WHISPER_DEFAULT_N_VOCAB,
            sot: WHISPER_DEFAULT_SOT,
            eot: WHISPER_DEFAULT_EOT,
            transcribe: WHISPER_DEFAULT_TRANSCRIBE,
            no_timestamps: WHISPER_DEFAULT_NO_TIMESTAMPS,
            language_tokens,
            all_language_token_ids,
        }
    }
}

/// Cross-attention KV cache produced by the Whisper encoder for one 30-second audio window.
#[derive(Clone, Debug)]
pub struct WhisperCrossCache {
    pub k: Vec<f32>,
    pub v: Vec<f32>,
    pub layers: usize,
    pub audio_ctx: usize,
    pub state_dim: usize,
}

/// Self-attention KV cache carried across autoregressive Whisper decoder steps.
#[derive(Clone, Debug)]
pub struct WhisperSelfCache {
    pub k: Vec<f32>,
    pub v: Vec<f32>,
    pub layers: usize,
    pub text_ctx: usize,
    pub state_dim: usize,
}

impl WhisperSelfCache {
    pub fn zeros(config: &WhisperModelConfig) -> Result<Self, VoiceError> {
        let len = config
            .n_text_layer
            .checked_mul(config.n_text_ctx)
            .and_then(|v| v.checked_mul(config.n_text_state))
            .ok_or_else(|| {
                VoiceError::Backend(
                    "Whisper self-attention KV cache dimensions overflowed usize".into(),
                )
            })?;
        Ok(Self {
            k: vec![0.0f32; len],
            v: vec![0.0f32; len],
            layers: config.n_text_layer,
            text_ctx: config.n_text_ctx,
            state_dim: config.n_text_state,
        })
    }
}

/// Low-level encoder/decoder inference abstraction for Whisper ONNX models.
///
/// Decoupling ONNX Runtime calls enables deterministic unit tests for auto-language
/// detection, explicit language hints, KV-cache stepping, repetition loop guards,
/// multi-chunk concatenation, cancellation, and error propagation.
pub trait WhisperInferenceBackend: Send {
    fn config(&self) -> &WhisperModelConfig;

    fn encode(
        &mut self,
        mel: &[f32],
        n_mels: usize,
        n_frames: usize,
    ) -> Result<WhisperCrossCache, VoiceError>;

    /// Run one decoder step and return logits for the *last* token in `tokens` (`len == n_vocab`).
    fn decode_step(
        &mut self,
        tokens: &[i64],
        offset: i64,
        self_cache: &mut WhisperSelfCache,
        cross_cache: &WhisperCrossCache,
    ) -> Result<Vec<f32>, VoiceError>;
}

/// Production `WhisperInferenceBackend` powered by `ort` (`load-dynamic`, `api-17`).
pub struct OrtWhisperBackend {
    encoder: Session,
    decoder: Session,
    config: WhisperModelConfig,
}

impl OrtWhisperBackend {
    /// Load Whisper Base encoder and decoder ONNX models via the shared dynamic ORT environment.
    pub fn load(paths: &WhisperAssetPaths) -> Result<Self, VoiceError> {
        for (label, path) in [
            ("Whisper encoder model", &paths.encoder_path),
            ("Whisper decoder model", &paths.decoder_path),
            ("ONNX Runtime shared library", &paths.ort_dylib_path),
        ] {
            if !path.is_file() {
                return Err(VoiceError::Backend(format!(
                    "{label} not found at {}",
                    path.display()
                )));
            }
        }

        let env = ensure_ort_environment(&paths.ort_dylib_path)?;
        let intra_threads = std::thread::available_parallelism()
            .map(|n| n.get().clamp(1, 4))
            .unwrap_or(2);

        let build_session = |model_path: &Path, name: &str| -> Result<Session, VoiceError> {
            let mut builder = Session::builder(&env).map_err(|err| {
                VoiceError::Backend(format!(
                    "Failed creating ONNX session builder for {name}: {err}"
                ))
            })?;
            builder = builder.with_intra_threads(intra_threads).map_err(|err| {
                VoiceError::Backend(format!(
                    "Failed configuring ONNX intra threads for {name}: {err}"
                ))
            })?;
            builder.commit_from_file(model_path).map_err(|err| {
                VoiceError::Backend(format!("Failed loading {name} ONNX model: {err}"))
            })
        };

        let encoder = build_session(&paths.encoder_path, "Whisper encoder")?;
        let decoder = build_session(&paths.decoder_path, "Whisper decoder")?;
        let config = read_whisper_metadata(&encoder)?;

        Ok(Self {
            encoder,
            decoder,
            config,
        })
    }
}

fn read_whisper_metadata(encoder: &Session) -> Result<WhisperModelConfig, VoiceError> {
    let mut cfg = WhisperModelConfig::default();
    let Ok(meta) = encoder.metadata() else {
        return Ok(cfg);
    };

    let read_usize = |key: &str| -> Option<usize> {
        meta.custom(key)
            .and_then(|v| v.trim().parse::<usize>().ok())
    };
    let read_i64 =
        |key: &str| -> Option<i64> { meta.custom(key).and_then(|v| v.trim().parse::<i64>().ok()) };

    if let Some(v) = read_usize("n_mels")
        && v > 0
    {
        cfg.n_mels = v;
    }
    if let Some(v) = read_usize("n_text_layer")
        && v > 0
    {
        cfg.n_text_layer = v;
    }
    if let Some(v) = read_usize("n_text_ctx")
        && v > 0
    {
        cfg.n_text_ctx = v;
    }
    if let Some(v) = read_usize("n_text_state")
        && v > 0
    {
        cfg.n_text_state = v;
    }
    if let Some(v) = read_usize("n_vocab")
        && v > 0
    {
        cfg.n_vocab = v;
    }
    if let Some(v) = read_i64("sot") {
        cfg.sot = v;
    }
    if let Some(v) = read_i64("eot") {
        cfg.eot = v;
    }
    if let Some(v) = read_i64("transcribe") {
        cfg.transcribe = v;
    }
    if let Some(v) = read_i64("no_timestamps") {
        cfg.no_timestamps = v;
    }

    if let (Some(codes_raw), Some(tokens_raw)) = (
        meta.custom("all_language_codes"),
        meta.custom("all_language_tokens"),
    ) {
        let codes: Vec<&str> = codes_raw
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        let ids: Vec<i64> = tokens_raw
            .split(',')
            .filter_map(|s| s.trim().parse::<i64>().ok())
            .collect();
        if !codes.is_empty() && codes.len() == ids.len() {
            let mut map = HashMap::with_capacity(codes.len());
            for (code, id) in codes.into_iter().zip(ids.iter().copied()) {
                map.insert(code.to_ascii_lowercase(), id);
            }
            cfg.language_tokens = map;
            cfg.all_language_token_ids = ids;
        }
    }

    if cfg.n_mels != WHISPER_N_MELS {
        return Err(VoiceError::Backend(format!(
            "Unsupported Whisper encoder n_mels={} (expected {WHISPER_N_MELS})",
            cfg.n_mels
        )));
    }

    Ok(cfg)
}

impl WhisperInferenceBackend for OrtWhisperBackend {
    fn config(&self) -> &WhisperModelConfig {
        &self.config
    }

    fn encode(
        &mut self,
        mel: &[f32],
        n_mels: usize,
        n_frames: usize,
    ) -> Result<WhisperCrossCache, VoiceError> {
        let mel_tensor =
            TensorRef::from_array_view(([1usize, n_mels, n_frames], mel)).map_err(|err| {
                VoiceError::Backend(format!("Failed building Whisper mel tensor: {err}"))
            })?;

        let outputs = self
            .encoder
            .run(ort::inputs!["mel" => mel_tensor])
            .map_err(|err| {
                VoiceError::Backend(format!("Whisper encoder inference failed: {err}"))
            })?;

        let k_val = outputs.get("n_layer_cross_k").ok_or_else(|| {
            VoiceError::Backend("Whisper encoder output 'n_layer_cross_k' is missing".into())
        })?;
        let (k_shape, k_slice) = k_val.try_extract_tensor::<f32>().map_err(|err| {
            VoiceError::Backend(format!("Failed extracting Whisper cross_k tensor: {err}"))
        })?;

        let v_val = outputs.get("n_layer_cross_v").ok_or_else(|| {
            VoiceError::Backend("Whisper encoder output 'n_layer_cross_v' is missing".into())
        })?;
        let (_, v_slice) = v_val.try_extract_tensor::<f32>().map_err(|err| {
            VoiceError::Backend(format!("Failed extracting Whisper cross_v tensor: {err}"))
        })?;

        if k_shape.len() != 4 || k_slice.len() != v_slice.len() {
            return Err(VoiceError::Backend(format!(
                "Unexpected Whisper cross-attention tensor shape: {:?}",
                k_shape
            )));
        }

        let layers = usize::try_from(k_shape[0]).map_err(|_| {
            VoiceError::Backend(format!(
                "Invalid Whisper cross_k layers dim: {}",
                k_shape[0]
            ))
        })?;
        let audio_ctx = usize::try_from(k_shape[2]).map_err(|_| {
            VoiceError::Backend(format!(
                "Invalid Whisper cross_k audio_ctx dim: {}",
                k_shape[2]
            ))
        })?;
        let state_dim = usize::try_from(k_shape[3]).map_err(|_| {
            VoiceError::Backend(format!(
                "Invalid Whisper cross_k state_dim dim: {}",
                k_shape[3]
            ))
        })?;
        if layers == 0 || audio_ctx == 0 || state_dim == 0 {
            return Err(VoiceError::Backend(format!(
                "Whisper cross-attention tensor contains zero dimension: {:?}",
                k_shape
            )));
        }

        Ok(WhisperCrossCache {
            k: k_slice.to_vec(),
            v: v_slice.to_vec(),
            layers,
            audio_ctx,
            state_dim,
        })
    }

    fn decode_step(
        &mut self,
        tokens: &[i64],
        offset: i64,
        self_cache: &mut WhisperSelfCache,
        cross_cache: &WhisperCrossCache,
    ) -> Result<Vec<f32>, VoiceError> {
        if tokens.is_empty() {
            return Err(VoiceError::Backend(
                "Whisper decoder step requires at least one token".into(),
            ));
        }

        let offset_buf = [offset];
        let tokens_tensor =
            TensorRef::from_array_view(([1usize, tokens.len()], tokens)).map_err(|err| {
                VoiceError::Backend(format!("Failed building decoder tokens tensor: {err}"))
            })?;
        let self_k_tensor = TensorRef::from_array_view((
            [
                self_cache.layers,
                1usize,
                self_cache.text_ctx,
                self_cache.state_dim,
            ],
            self_cache.k.as_slice(),
        ))
        .map_err(|err| {
            VoiceError::Backend(format!("Failed building decoder self_k tensor: {err}"))
        })?;
        let self_v_tensor = TensorRef::from_array_view((
            [
                self_cache.layers,
                1usize,
                self_cache.text_ctx,
                self_cache.state_dim,
            ],
            self_cache.v.as_slice(),
        ))
        .map_err(|err| {
            VoiceError::Backend(format!("Failed building decoder self_v tensor: {err}"))
        })?;
        let cross_k_tensor = TensorRef::from_array_view((
            [
                cross_cache.layers,
                1usize,
                cross_cache.audio_ctx,
                cross_cache.state_dim,
            ],
            cross_cache.k.as_slice(),
        ))
        .map_err(|err| {
            VoiceError::Backend(format!("Failed building decoder cross_k tensor: {err}"))
        })?;
        let cross_v_tensor = TensorRef::from_array_view((
            [
                cross_cache.layers,
                1usize,
                cross_cache.audio_ctx,
                cross_cache.state_dim,
            ],
            cross_cache.v.as_slice(),
        ))
        .map_err(|err| {
            VoiceError::Backend(format!("Failed building decoder cross_v tensor: {err}"))
        })?;
        let offset_tensor =
            TensorRef::from_array_view(([1usize], offset_buf.as_slice())).map_err(|err| {
                VoiceError::Backend(format!("Failed building decoder offset tensor: {err}"))
            })?;

        let outputs = self
            .decoder
            .run(ort::inputs![
                "tokens" => tokens_tensor,
                "in_n_layer_self_k_cache" => self_k_tensor,
                "in_n_layer_self_v_cache" => self_v_tensor,
                "n_layer_cross_k" => cross_k_tensor,
                "n_layer_cross_v" => cross_v_tensor,
                "offset" => offset_tensor,
            ])
            .map_err(|err| {
                VoiceError::Backend(format!("Whisper decoder inference failed: {err}"))
            })?;

        let logits_val = outputs.get("logits").ok_or_else(|| {
            VoiceError::Backend("Whisper decoder output 'logits' is missing".into())
        })?;
        let (_, logits_slice) = logits_val.try_extract_tensor::<f32>().map_err(|err| {
            VoiceError::Backend(format!("Failed extracting Whisper logits tensor: {err}"))
        })?;

        let vocab = self.config.n_vocab;
        let expected_logits = tokens.len().saturating_mul(vocab);
        if logits_slice.len() < expected_logits || vocab == 0 {
            return Err(VoiceError::Backend(format!(
                "Whisper decoder logits length mismatch: got {}, expected at least {}",
                logits_slice.len(),
                expected_logits
            )));
        }
        let last_logits = logits_slice[expected_logits - vocab..expected_logits].to_vec();

        let out_k_val = outputs.get("out_n_layer_self_k_cache").ok_or_else(|| {
            VoiceError::Backend(
                "Whisper decoder output 'out_n_layer_self_k_cache' is missing".into(),
            )
        })?;
        let (_, out_k_slice) = out_k_val.try_extract_tensor::<f32>().map_err(|err| {
            VoiceError::Backend(format!(
                "Failed extracting Whisper out_self_k tensor: {err}"
            ))
        })?;

        let out_v_val = outputs.get("out_n_layer_self_v_cache").ok_or_else(|| {
            VoiceError::Backend(
                "Whisper decoder output 'out_n_layer_self_v_cache' is missing".into(),
            )
        })?;
        let (_, out_v_slice) = out_v_val.try_extract_tensor::<f32>().map_err(|err| {
            VoiceError::Backend(format!(
                "Failed extracting Whisper out_self_v tensor: {err}"
            ))
        })?;

        if out_k_slice.len() != self_cache.k.len() || out_v_slice.len() != self_cache.v.len() {
            return Err(VoiceError::Backend(
                "Whisper decoder returned mismatched self-attention KV cache dimensions".into(),
            ));
        }
        self_cache.k.copy_from_slice(out_k_slice);
        self_cache.v.copy_from_slice(out_v_slice);

        Ok(last_logits)
    }
}

/// High-level Whisper transcriber combining Mel frontend, autoregressive KV-cache
/// decoding, repetition loop protection, and token-to-UTF-8 decoding.
pub struct WhisperTranscriber<B: WhisperInferenceBackend = OrtWhisperBackend> {
    backend: B,
    tokens: WhisperTokenTable,
    max_tokens_per_chunk: usize,
}

impl WhisperTranscriber<OrtWhisperBackend> {
    pub fn from_paths(paths: &WhisperAssetPaths) -> Result<Self, VoiceError> {
        let tokens = WhisperTokenTable::from_file(&paths.tokens_path)?;
        let backend = OrtWhisperBackend::load(paths)?;
        Ok(Self::with_backend(backend, tokens))
    }
}

impl<B: WhisperInferenceBackend> WhisperTranscriber<B> {
    pub fn with_backend(backend: B, tokens: WhisperTokenTable) -> Self {
        Self {
            backend,
            tokens,
            max_tokens_per_chunk: WHISPER_DEFAULT_MAX_TOKENS_PER_CHUNK,
        }
    }

    pub fn with_max_tokens_per_chunk(mut self, max_tokens: usize) -> Self {
        self.max_tokens_per_chunk = max_tokens.max(1);
        self
    }

    /// Transcribe 16 kHz mono PCM16 samples with optional language hint and cancellation.
    pub fn transcribe_pcm16(
        &mut self,
        samples: &[i16],
        language_hint: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<String, VoiceError> {
        self.transcribe_pcm16_with_language(samples, language_hint, cancel)
            .map(|out| out.text)
    }

    /// Transcribe 16 kHz mono PCM16 samples and also report any SOT-auto-detected
    /// language code so streaming sessions can cache it across subsequent passes.
    pub fn transcribe_pcm16_with_language(
        &mut self,
        samples: &[i16],
        language_hint: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<LocalDecodeOutput, VoiceError> {
        if samples.is_empty() {
            return Err(VoiceError::EmptyAudio);
        }
        if samples.len() > MAX_LOCAL_ASR_SESSION_SAMPLES {
            return Err(VoiceError::InvalidAudio(format!(
                "Audio exceeds local ASR duration ceiling ({} samples)",
                MAX_LOCAL_ASR_SESSION_SAMPLES
            )));
        }

        let windows = split_into_whisper_windows(samples);
        let mut segments = Vec::with_capacity(windows.len());
        let mut detected_language: Option<String> = None;
        for window in windows {
            if cancel.is_cancelled() {
                return Err(VoiceError::SessionCancelled);
            }
            let effective_hint = language_hint.or(detected_language.as_deref());
            let (text, win_detected) = self.transcribe_window(window, effective_hint, cancel)?;
            if detected_language.is_none() {
                detected_language = win_detected;
            }
            if !text.is_empty() {
                segments.push(text);
            }
        }
        Ok(LocalDecodeOutput {
            text: join_transcript_segments(&segments),
            detected_language,
        })
    }

    fn transcribe_window(
        &mut self,
        window_samples: &[i16],
        language_hint: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<(String, Option<String>), VoiceError> {
        if cancel.is_cancelled() {
            return Err(VoiceError::SessionCancelled);
        }

        let mel = whisper_log_mel_spectrogram(window_samples);
        let config = self.backend.config().clone();
        let cross_cache = self.backend.encode(&mel, config.n_mels, WHISPER_N_FRAMES)?;
        let mut self_cache = WhisperSelfCache::zeros(&config)?;

        if cancel.is_cancelled() {
            return Err(VoiceError::SessionCancelled);
        }

        let requested_lang_token = language_hint
            .and_then(normalize_whisper_language_hint)
            .and_then(|code| config.language_tokens.get(&code).copied());

        let (lang_token, detected_language) = if let Some(lang_token) = requested_lang_token {
            (lang_token, None)
        } else {
            // Auto-detect language from SOT logits on a fresh cache, then run the full
            // 4-token prompt from offset=0 (sherpa-onnx Whisper decoder exports expect
            // either offset=0 for multi-token prompts or single-token steps for offset>0).
            let mut detect_cache = WhisperSelfCache::zeros(&config)?;
            let sot_logits =
                self.backend
                    .decode_step(&[config.sot], 0, &mut detect_cache, &cross_cache)?;
            let best = select_best_language_token(&sot_logits, &config);
            let code = config
                .language_tokens
                .iter()
                .find_map(|(k, &v)| (v == best).then(|| k.clone()));
            (best, code)
        };
        let prompt = [
            config.sot,
            lang_token,
            config.transcribe,
            config.no_timestamps,
        ];
        let mut logits = self
            .backend
            .decode_step(&prompt, 0, &mut self_cache, &cross_cache)?;
        let initial_offset = prompt.len() as i64;

        let mut generated = Vec::new();
        let max_steps = self
            .max_tokens_per_chunk
            .min(config.n_text_ctx.saturating_sub(prompt.len() + 1));

        for offset in (initial_offset..).take(max_steps) {
            if cancel.is_cancelled() {
                return Err(VoiceError::SessionCancelled);
            }
            let next_token = select_next_text_or_eot_token(&logits, &config);
            if next_token == config.eot {
                break;
            }
            generated.push(next_token);
            if has_degenerate_repetition(&generated) {
                break;
            }
            if offset as usize + 1 >= config.n_text_ctx {
                break;
            }
            logits =
                self.backend
                    .decode_step(&[next_token], offset, &mut self_cache, &cross_cache)?;
        }

        Ok((
            self.tokens.decode_tokens(&generated, config.eot),
            detected_language,
        ))
    }
}

fn select_best_language_token(logits: &[f32], config: &WhisperModelConfig) -> i64 {
    let mut best_token = config.language_tokens.get("en").copied().unwrap_or(50_259);
    let mut best_score = f32::NEG_INFINITY;
    for &lang_id in &config.all_language_token_ids {
        if let Some(&score) = logits.get(lang_id as usize)
            && score.is_finite()
            && score > best_score
        {
            best_score = score;
            best_token = lang_id;
        }
    }
    best_token
}

fn select_next_text_or_eot_token(logits: &[f32], config: &WhisperModelConfig) -> i64 {
    let eot_idx = config.eot.max(0) as usize;
    let upper = (eot_idx + 1).min(logits.len());
    let mut best_id = config.eot;
    let mut best_score = f32::NEG_INFINITY;
    for (idx, &score) in logits[..upper].iter().enumerate() {
        if score.is_finite() && score > best_score {
            best_score = score;
            best_id = idx as i64;
        }
    }
    best_id
}

fn has_degenerate_repetition(tokens: &[i64]) -> bool {
    let len = tokens.len();
    if len >= MAX_CONSECUTIVE_TOKEN_REPEATS {
        let last = tokens[len - 1];
        if tokens[len - MAX_CONSECUTIVE_TOKEN_REPEATS..]
            .iter()
            .all(|&t| t == last)
        {
            return true;
        }
    }
    for n in 2..=6 {
        let needed = n * MAX_NGRAM_REPEAT_COUNT;
        if len >= needed {
            let tail = &tokens[len - n..];
            let mut repeated = true;
            for k in 2..=MAX_NGRAM_REPEAT_COUNT {
                let slice = &tokens[len - k * n..len - (k - 1) * n];
                if slice != tail {
                    repeated = false;
                    break;
                }
            }
            if repeated {
                return true;
            }
        }
    }
    false
}

/// Output returned by a local Whisper decode pass, including any SOT-detected language.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalDecodeOutput {
    pub text: String,
    pub detected_language: Option<String>,
}

struct WorkerRequest {
    samples: Vec<i16>,
    language_hint: Option<String>,
    cancel: CancellationToken,
    reply: oneshot::Sender<Result<LocalDecodeOutput, VoiceError>>,
}

/// Dedicated single-owner off-executor blocking inference worker for local ASR.
///
/// Mirrors PR 2's `VadWorker` architecture: keeps asset SHA-256 verification,
/// ONNX Runtime session loading, Mel extraction, and decoding completely off
/// Tokio worker threads while propagating worker panics or disconnects explicitly
/// as `VoiceError::Backend`.
#[derive(Clone)]
pub struct LocalAsrWorker {
    tx: mpsc::Sender<WorkerRequest>,
}

impl LocalAsrWorker {
    /// Spawn a worker backed by a lazy `VoiceAssetManager` loader for Whisper Base INT8.
    pub fn from_asset_manager(assets: VoiceAssetManager) -> Self {
        Self::from_asset_manager_for_model(assets, WHISPER_BASE_INT8_MODEL_ID)
    }

    /// Spawn a worker backed by a lazy `VoiceAssetManager` loader for the requested ONNX Whisper model.
    pub fn from_asset_manager_for_model(
        assets: VoiceAssetManager,
        model_id: impl Into<String>,
    ) -> Self {
        let model_id = model_id.into();
        Self::spawn_with_loader(move || {
            let paths = resolve_whisper_asset_paths_for_model(&assets, &model_id)?;
            WhisperTranscriber::from_paths(&paths)
        })
    }

    /// Spawn a worker directly from SHA-256-verified `WhisperAssetPaths`, avoiding a
    /// duplicate full-file hash scan when the caller already verified the assets on cold load.
    pub fn from_verified_paths(paths: WhisperAssetPaths) -> Self {
        Self::spawn_with_loader(move || WhisperTranscriber::from_paths(&paths))
    }

    /// Spawn a worker backed by a retryable transcriber loader so transient
    /// initialization errors (such as missing runtime/assets later configured)
    /// recover cleanly on subsequent calls.
    pub fn spawn_with_loader<B, F>(mut loader: F) -> Self
    where
        B: WhisperInferenceBackend + 'static,
        F: FnMut() -> Result<WhisperTranscriber<B>, VoiceError> + Send + 'static,
    {
        let (tx, mut rx) = mpsc::channel::<WorkerRequest>(WORKER_QUEUE_CAPACITY);
        tokio::task::spawn_blocking(move || {
            let mut cached: Option<WhisperTranscriber<B>> = None;

            while let Some(req) = rx.blocking_recv() {
                if req.cancel.is_cancelled() {
                    let _ = req.reply.send(Err(VoiceError::SessionCancelled));
                    continue;
                }
                if cached.is_none() {
                    match loader() {
                        Ok(transcriber) => cached = Some(transcriber),
                        Err(err) => {
                            let _ = req.reply.send(Err(err));
                            continue;
                        }
                    }
                }
                let result = cached
                    .as_mut()
                    .expect("transcriber initialized")
                    .transcribe_pcm16_with_language(
                        &req.samples,
                        req.language_hint.as_deref(),
                        &req.cancel,
                    );
                let _ = req.reply.send(result);
            }
        });
        Self { tx }
    }

    /// Transcribe 16 kHz mono PCM16 samples asynchronously without blocking Tokio workers.
    pub async fn transcribe_pcm16(
        &self,
        samples: Vec<i16>,
        language_hint: Option<String>,
        cancel: CancellationToken,
    ) -> Result<String, VoiceError> {
        self.transcribe_pcm16_detailed(samples, language_hint, cancel)
            .await
            .map(|out| out.text)
    }

    /// Transcribe 16 kHz mono PCM16 samples and return both text and any auto-detected language.
    pub async fn transcribe_pcm16_detailed(
        &self,
        samples: Vec<i16>,
        language_hint: Option<String>,
        cancel: CancellationToken,
    ) -> Result<LocalDecodeOutput, VoiceError> {
        if cancel.is_cancelled() {
            return Err(VoiceError::SessionCancelled);
        }
        let (reply_tx, reply_rx) = oneshot::channel();
        let req = WorkerRequest {
            samples,
            language_hint,
            cancel: cancel.clone(),
            reply: reply_tx,
        };

        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(VoiceError::SessionCancelled),
            sent = self.tx.send(req) => {
                sent.map_err(|_| {
                    VoiceError::Backend("Local ASR worker thread disconnected unexpectedly".into())
                })?;
            }
        }

        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(VoiceError::SessionCancelled),
            reply = reply_rx => reply.map_err(|_| {
                VoiceError::Backend("Local ASR worker panicked or terminated before replying".into())
            })?,
        }
    }

    /// Non-blocking single-flight submission used by live partial decoding.
    /// Returns `Ok(None)` if the worker queue is busy instead of blocking audio ingestion.
    pub fn try_submit_pcm16_detailed(
        &self,
        samples: Vec<i16>,
        language_hint: Option<String>,
        cancel: CancellationToken,
    ) -> Result<Option<oneshot::Receiver<Result<LocalDecodeOutput, VoiceError>>>, VoiceError> {
        if cancel.is_cancelled() {
            return Err(VoiceError::SessionCancelled);
        }
        let (reply_tx, reply_rx) = oneshot::channel();
        let req = WorkerRequest {
            samples,
            language_hint,
            cancel,
            reply: reply_tx,
        };
        match self.tx.try_send(req) {
            Ok(()) => Ok(Some(reply_rx)),
            Err(mpsc::error::TrySendError::Full(_)) => Ok(None),
            Err(mpsc::error::TrySendError::Closed(_)) => Err(VoiceError::Backend(
                "Local ASR worker thread disconnected unexpectedly".into(),
            )),
        }
    }
}

fn is_cjk_or_ideograph(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3000..=0x303F
            | 0x3040..=0x30FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0xFF00..=0xFFEF
    )
}

fn is_closing_or_attaching_punctuation(ch: char) -> bool {
    matches!(
        ch,
        ',' | '.'
            | '!'
            | '?'
            | ';'
            | ':'
            | ')'
            | ']'
            | '}'
            | '，'
            | '。'
            | '！'
            | '？'
            | '；'
            | '：'
            | '、'
            | '）'
            | '】'
            | '》'
            | '”'
            | '’'
    )
}

/// Compute the longest safe common prefix shared by two consecutive partial hypotheses
/// without splitting inside an incomplete Latin word.
pub fn longest_stable_prefix(previous: &str, current: &str) -> String {
    if previous.is_empty() || current.is_empty() {
        return String::new();
    }
    let mut prev_chars = previous.char_indices().peekable();
    let mut curr_chars = current.char_indices().peekable();
    let mut matched_end = 0usize;
    let mut safe_end = 0usize;

    while let (Some(&(p_idx, p_ch)), Some(&(_, c_ch))) = (prev_chars.peek(), curr_chars.peek()) {
        if p_ch != c_ch {
            break;
        }
        prev_chars.next();
        curr_chars.next();
        matched_end = p_idx + p_ch.len_utf8();
        if p_ch.is_whitespace()
            || is_cjk_or_ideograph(p_ch)
            || is_closing_or_attaching_punctuation(p_ch)
        {
            safe_end = matched_end;
        }
    }

    if matched_end > safe_end {
        let prev_boundary = prev_chars.peek().is_none_or(|&(_, ch)| {
            ch.is_whitespace() || is_cjk_or_ideograph(ch) || is_closing_or_attaching_punctuation(ch)
        });
        let curr_boundary = curr_chars.peek().is_none_or(|&(_, ch)| {
            ch.is_whitespace() || is_cjk_or_ideograph(ch) || is_closing_or_attaching_punctuation(ch)
        });
        if prev_boundary && curr_boundary {
            safe_end = matched_end;
        }
    }

    previous[..safe_end].to_owned()
}

/// Split a new utterance hypothesis into a monotonic `stable_prefix` and a tentative
/// `unstable_tail` suitable for `VoiceSessionStateMachine::emit_partial`.
pub fn compute_partial_parts(
    frozen_stable: &str,
    previous_hypothesis: &str,
    current_hypothesis: &str,
) -> (String, String) {
    let agreed = longest_stable_prefix(previous_hypothesis, current_hypothesis);
    let next_stable = if agreed.starts_with(frozen_stable) && agreed.len() > frozen_stable.len() {
        agreed
    } else {
        frozen_stable.to_owned()
    };

    if let Some(rest) = current_hypothesis.strip_prefix(&next_stable) {
        return (next_stable, rest.to_owned());
    }

    // Whisper revised earlier tokens after `frozen_stable` had already converged.
    // Keep `next_stable` monotonic and emit only the non-overlapping suffix.
    let mut common_bytes = 0usize;
    for (a, b) in next_stable.chars().zip(current_hypothesis.chars()) {
        if a != b {
            break;
        }
        common_bytes += a.len_utf8();
    }
    (next_stable, current_hypothesis[common_bytes..].to_owned())
}

/// Join multiple finalized utterance segments with CJK- and punctuation-aware spacing.
pub fn join_transcript_segments(segments: &[String]) -> String {
    let mut out = String::new();
    for raw in segments {
        let piece = raw.trim();
        if piece.is_empty() {
            continue;
        }
        if let (Some(prev_ch), Some(next_ch)) = (out.chars().last(), piece.chars().next()) {
            let omit_space = prev_ch.is_whitespace()
                || is_closing_or_attaching_punctuation(next_ch)
                || (is_cjk_or_ideograph(prev_ch) && is_cjk_or_ideograph(next_ch));
            if !omit_space {
                out.push(' ');
            }
        }
        out.push_str(piece);
    }
    out
}

/// `VoiceEngine` implementation wrapping `LocalAsrWorker` so local Whisper Base INT8
/// plugs directly into PR 2's `StreamingVoiceCoordinator` with non-blocking single-flight
/// `Partial` previews, single-source-of-truth external VAD `Endpoint` commits, cached
/// language detection, and zero-duplicate-decode finalization.
#[derive(Clone)]
pub struct LocalWhisperEngine {
    model_id: String,
    worker: LocalAsrWorker,
    partial_min_samples: usize,
    partial_step_samples: usize,
    async_partials: bool,
}

impl LocalWhisperEngine {
    pub fn from_asset_manager(assets: VoiceAssetManager) -> Self {
        Self::from_asset_manager_for_model(assets, WHISPER_BASE_INT8_MODEL_ID)
    }

    pub fn from_asset_manager_for_model(
        assets: VoiceAssetManager,
        model_id: impl Into<String>,
    ) -> Self {
        let model_id = model_id.into();
        let worker = LocalAsrWorker::from_asset_manager_for_model(assets, model_id.clone());
        Self {
            model_id,
            worker,
            partial_min_samples: DEFAULT_STREAMING_PARTIAL_MIN_SAMPLES,
            partial_step_samples: DEFAULT_STREAMING_PARTIAL_STEP_SAMPLES,
            async_partials: true,
        }
    }

    /// Construct an engine from already SHA-256-verified paths so cold initialization
    /// hashes model weights exactly once instead of repeating verification inside the worker.
    pub fn from_verified_paths(model_id: impl Into<String>, paths: WhisperAssetPaths) -> Self {
        let model_id = model_id.into();
        let worker = LocalAsrWorker::from_verified_paths(paths);
        Self {
            model_id,
            worker,
            partial_min_samples: DEFAULT_STREAMING_PARTIAL_MIN_SAMPLES,
            partial_step_samples: DEFAULT_STREAMING_PARTIAL_STEP_SAMPLES,
            async_partials: true,
        }
    }

    pub fn with_worker(worker: LocalAsrWorker) -> Self {
        Self {
            model_id: WHISPER_BASE_INT8_MODEL_ID.into(),
            worker,
            partial_min_samples: DEFAULT_STREAMING_PARTIAL_MIN_SAMPLES,
            partial_step_samples: DEFAULT_STREAMING_PARTIAL_STEP_SAMPLES,
            async_partials: true,
        }
    }

    /// Override the streaming partial decode cadence (in 16 kHz samples).
    pub fn with_partial_cadence(mut self, min_samples: usize, step_samples: usize) -> Self {
        self.partial_min_samples = min_samples.max(1);
        self.partial_step_samples = step_samples.max(1);
        self
    }

    /// Control whether partial decodes run asynchronously without blocking `push_audio`
    /// (default `true` in production; set `false` in deterministic step-by-step tests).
    pub fn with_blocking_partials(mut self, blocking: bool) -> Self {
        self.async_partials = !blocking;
        self
    }

    pub fn model_id(&self) -> &str {
        &self.model_id
    }

    /// Convenience helper for transcribing a WAV buffer directly via the off-executor worker.
    pub async fn transcribe_wav(
        &self,
        wav: Vec<u8>,
        language_hint: Option<String>,
        cancel: CancellationToken,
    ) -> Result<String, VoiceError> {
        if cancel.is_cancelled() {
            return Err(VoiceError::SessionCancelled);
        }
        let samples = tokio::task::spawn_blocking(move || decode_wav_to_16khz_mono_pcm16(&wav))
            .await
            .map_err(|_| VoiceError::Backend("WAV decode worker panicked".into()))??;
        self.worker
            .transcribe_pcm16(samples, language_hint, cancel)
            .await
    }
}

impl VoiceEngine for LocalWhisperEngine {
    fn engine_id(&self) -> &str {
        &self.model_id
    }

    fn capabilities(&self) -> VoiceEngineCapabilities {
        VoiceEngineCapabilities {
            tier: VoiceBackendTier::FastCpu,
            streaming: true,
            built_in_vad: false,
            second_pass_refinement: false,
            vocabulary_biasing: false,
            on_demand_runtime: true,
            max_audio_bytes: MAX_LOCAL_ASR_SESSION_SAMPLES * PCM16_BYTES_PER_SAMPLE,
            max_duration_ms: MAX_LOCAL_ASR_SESSION_DURATION_MS,
        }
    }

    fn start_session(
        &self,
        config: VoiceSessionConfig,
    ) -> BoxFuture<'_, Result<Box<dyn VoiceSession>, VoiceError>> {
        let worker = self.worker.clone();
        let caps = self.capabilities();
        let partial_min_samples = self.partial_min_samples;
        let partial_step_samples = self.partial_step_samples;
        let async_partials = self.async_partials;
        Box::pin(async move {
            config.validate()?;
            let max_bytes = config.max_audio_bytes.min(caps.max_audio_bytes);
            let max_duration_ms = config.max_duration_ms.min(caps.max_duration_ms);
            // Only defer speech activation to `on_speech_started()` once an external VAD
            // driver explicitly binds via `set_external_vad_attached()`. Direct callers of
            // `start_session()` with default `vad: Some(..)` remain self-activating.
            let external_vad = false;
            let pre_roll_samples = config
                .vad
                .as_ref()
                .map(|vad| {
                    config
                        .format
                        .samples_for_duration_ms(
                            vad.min_speech_ms
                                .saturating_add(STREAMING_PRE_ROLL_PADDING_MS),
                        )
                        .max(MIN_STREAMING_PRE_ROLL_SAMPLES)
                })
                .unwrap_or(MIN_STREAMING_PRE_ROLL_SAMPLES);
            let lifecycle =
                VoiceSessionStateMachine::new(config.format, max_bytes, max_duration_ms)?;
            Ok(Box::new(LocalWhisperSession {
                worker,
                language_hint: config.language_hint,
                cached_detected_language: None,
                lifecycle,
                external_vad,
                pre_roll_samples,
                async_partials,
                finishing: false,
                utterance_samples: Vec::new(),
                utterance_has_speech: false,
                utterance_active_samples: 0,
                utterance_start_sample: 0,
                partial_min_samples,
                partial_step_samples,
                last_partial_triggered_samples: 0,
                in_flight_partial: None,
                last_decoded_sample_len: None,
                last_decoded_text: None,
                previous_hypothesis: String::new(),
                current_stable_prefix: String::new(),
                last_emitted_partial: None,
                committed_segments: Vec::new(),
                cancel: CancellationToken::new(),
            }) as Box<dyn VoiceSession>)
        })
    }
}

struct InFlightPartial {
    sample_len: usize,
    cancel: CancellationToken,
    rx: oneshot::Receiver<Result<LocalDecodeOutput, VoiceError>>,
}

struct LocalWhisperSession {
    worker: LocalAsrWorker,
    language_hint: Option<String>,
    cached_detected_language: Option<String>,
    lifecycle: VoiceSessionStateMachine,
    external_vad: bool,
    pre_roll_samples: usize,
    async_partials: bool,
    finishing: bool,
    utterance_samples: Vec<i16>,
    utterance_has_speech: bool,
    utterance_active_samples: usize,
    utterance_start_sample: usize,
    partial_min_samples: usize,
    partial_step_samples: usize,
    last_partial_triggered_samples: usize,
    in_flight_partial: Option<InFlightPartial>,
    last_decoded_sample_len: Option<usize>,
    last_decoded_text: Option<String>,
    previous_hypothesis: String,
    current_stable_prefix: String,
    last_emitted_partial: Option<(String, String)>,
    committed_segments: Vec<String>,
    cancel: CancellationToken,
}

impl LocalWhisperSession {
    fn effective_language_hint(&self) -> Option<String> {
        self.language_hint
            .clone()
            .or_else(|| self.cached_detected_language.clone())
    }

    fn record_detected_language(&mut self, detected: Option<String>) {
        if self.language_hint.is_none() && self.cached_detected_language.is_none() {
            self.cached_detected_language = detected;
        }
    }

    fn cancel_in_flight_partial(&mut self) {
        if let Some(in_flight) = self.in_flight_partial.take() {
            in_flight.cancel.cancel();
        }
    }

    fn reset_active_utterance_state(&mut self) {
        self.cancel_in_flight_partial();
        self.utterance_has_speech = false;
        self.utterance_active_samples = 0;
        self.utterance_start_sample = self.lifecycle.total_samples();
        self.last_partial_triggered_samples = 0;
        self.last_decoded_sample_len = None;
        self.last_decoded_text = None;
        self.previous_hypothesis.clear();
        self.current_stable_prefix.clear();
        self.last_emitted_partial = None;
    }

    fn has_non_zero_audio(samples: &[i16]) -> bool {
        samples.iter().any(|&s| s != 0)
    }

    fn apply_partial_output(
        &mut self,
        sample_len: usize,
        output: LocalDecodeOutput,
    ) -> Result<Option<TranscriptEvent>, VoiceError> {
        self.record_detected_language(output.detected_language);
        let trimmed = output.text.trim().to_owned();
        self.last_decoded_sample_len = Some(sample_len);
        self.last_decoded_text = Some(trimmed.clone());
        if trimmed.is_empty() {
            return Ok(None);
        }

        let (next_stable, unstable_tail) = compute_partial_parts(
            &self.current_stable_prefix,
            &self.previous_hypothesis,
            &trimmed,
        );
        self.previous_hypothesis = trimmed;
        self.current_stable_prefix = next_stable.clone();

        let pair = (next_stable.clone(), unstable_tail.clone());
        if self.last_emitted_partial.as_ref() == Some(&pair) {
            return Ok(None);
        }
        self.last_emitted_partial = Some(pair);
        let ev = self.lifecycle.emit_partial(next_stable, unstable_tail)?;
        Ok(Some(ev))
    }

    fn poll_in_flight_partial(&mut self) -> Result<Option<TranscriptEvent>, VoiceError> {
        let Some(mut in_flight) = self.in_flight_partial.take() else {
            return Ok(None);
        };
        match in_flight.rx.try_recv() {
            Ok(Ok(output)) => self.apply_partial_output(in_flight.sample_len, output),
            Ok(Err(VoiceError::SessionCancelled)) => {
                if self.cancel.is_cancelled() {
                    let _ = self.lifecycle.cancel();
                    Err(VoiceError::SessionCancelled)
                } else {
                    // Partial was superseded by a rollover/finishing cancel; ignore cleanly.
                    Ok(None)
                }
            }
            Ok(Err(err)) => Err(err),
            Err(oneshot::error::TryRecvError::Empty) => {
                self.in_flight_partial = Some(in_flight);
                Ok(None)
            }
            Err(oneshot::error::TryRecvError::Closed) => Err(VoiceError::Backend(
                "Local ASR worker panicked or terminated before replying".into(),
            )),
        }
    }

    async fn decode_final_utterance(
        &mut self,
        samples: Vec<i16>,
        in_flight: Option<InFlightPartial>,
        cached_len: Option<usize>,
        cached_text: Option<String>,
    ) -> Result<String, VoiceError> {
        let sample_len = samples.len();

        // 1. If a partial pass is already decoding the exact same sample buffer, await it
        //    instead of discarding its progress and re-running the 30 s encoder from scratch.
        if let Some(in_flight) = in_flight {
            if in_flight.sample_len == sample_len {
                let res = tokio::select! {
                    biased;
                    _ = self.cancel.cancelled() => {
                        in_flight.cancel.cancel();
                        return Err(VoiceError::SessionCancelled);
                    }
                    reply = in_flight.rx => reply.map_err(|_| {
                        VoiceError::Backend(
                            "Local ASR worker panicked or terminated before replying".into(),
                        )
                    })?,
                };
                match res {
                    Ok(output) => {
                        self.record_detected_language(output.detected_language);
                        return Ok(output.text.trim().to_owned());
                    }
                    Err(VoiceError::SessionCancelled) if !self.cancel.is_cancelled() => {
                        // Fall through to fresh decode below.
                    }
                    Err(err) => return Err(err),
                }
            } else {
                // Abort stale partial pass immediately so the worker frees up for the final pass.
                in_flight.cancel.cancel();
            }
        }

        // 2. If no new samples arrived since the last completed partial decode, reuse its text.
        if cached_len == Some(sample_len)
            && let Some(text) = cached_text
        {
            return Ok(text);
        }

        // 3. Otherwise run one authoritative decode using the cached/configured language hint.
        let output = self
            .worker
            .transcribe_pcm16_detailed(samples, self.effective_language_hint(), self.cancel.clone())
            .await?;
        self.record_detected_language(output.detected_language);
        Ok(output.text.trim().to_owned())
    }
}

impl Drop for LocalWhisperSession {
    fn drop(&mut self) {
        let _ = self.cancel();
    }
}

impl VoiceSession for LocalWhisperSession {
    fn state(&self) -> VoiceSessionState {
        self.lifecycle.state()
    }

    fn set_external_vad_attached(&mut self) {
        self.external_vad = true;
    }

    fn on_speech_started(&mut self) {
        if !self.utterance_has_speech {
            self.utterance_has_speech = true;
            self.utterance_active_samples = 0;
        }
    }

    fn set_finishing(&mut self) {
        self.finishing = true;
        if let Some(in_flight) = &self.in_flight_partial
            && in_flight.sample_len < self.utterance_samples.len()
        {
            self.cancel_in_flight_partial();
        }
    }

    fn push_audio(
        &mut self,
        chunk: AudioChunk,
    ) -> BoxFuture<'_, Result<Vec<TranscriptEvent>, VoiceError>> {
        Box::pin(async move {
            if !self.lifecycle.accept_chunk(&chunk)? {
                return Ok(Vec::new());
            }

            let mut emitted = Vec::new();
            if let Some(partial_ev) = self.poll_in_flight_partial()? {
                emitted.push(partial_ev);
            }

            // Single-source-of-truth VAD gating:
            // - When external VAD (Silero v5 / Energy) is attached, `on_speech_started()`
            //   exclusively decides speech onset (no conflicting RMS gate drops soft speech).
            // - When no external VAD is attached, any non-zero sample activates the utterance.
            if !self.utterance_has_speech {
                if self.external_vad || !Self::has_non_zero_audio(chunk.samples()) {
                    self.utterance_samples.extend_from_slice(chunk.samples());
                    if self.utterance_samples.len() > self.pre_roll_samples {
                        let excess = self.utterance_samples.len() - self.pre_roll_samples;
                        self.utterance_samples.drain(..excess);
                    }
                    return Ok(emitted);
                }
                self.utterance_has_speech = true;
                self.utterance_active_samples = self.utterance_samples.len();
            }

            self.utterance_samples.extend_from_slice(chunk.samples());
            self.utterance_active_samples = self
                .utterance_active_samples
                .saturating_add(chunk.samples().len());

            // When a single continuous utterance exceeds Whisper's 30 s encoder window,
            // commit each full 30 s head segment as an Endpoint and reset the active
            // utterance prefix so subsequent partials never compare a shifted window
            // against an older window's `current_stable_prefix`.
            while self.utterance_samples.len() > WHISPER_CHUNK_SAMPLES {
                let in_flight = self.in_flight_partial.take();
                let cached_len = self.last_decoded_sample_len.take();
                let cached_text = self.last_decoded_text.take();
                let head: Vec<i16> = self
                    .utterance_samples
                    .drain(..WHISPER_CHUNK_SAMPLES)
                    .collect();
                let start_ms = self
                    .lifecycle
                    .format()
                    .duration_ms_for_samples(self.utterance_start_sample);
                let head_end_sample = self
                    .utterance_start_sample
                    .saturating_add(WHISPER_CHUNK_SAMPLES);
                let end_ms = self
                    .lifecycle
                    .format()
                    .duration_ms_for_samples(head_end_sample)
                    .max(start_ms);
                self.utterance_start_sample = head_end_sample;

                let had_head_speech = self.utterance_has_speech;
                let had_prior_prefix = !self.current_stable_prefix.is_empty();
                self.previous_hypothesis.clear();
                self.current_stable_prefix.clear();
                self.last_emitted_partial = None;
                self.last_partial_triggered_samples = 0;

                // Keep speech active across the rollover if external VAD is still Speaking
                // or non-zero tail samples remain.
                self.utterance_has_speech =
                    self.external_vad || Self::has_non_zero_audio(&self.utterance_samples);
                self.utterance_active_samples = if self.utterance_has_speech {
                    self.utterance_samples.len()
                } else {
                    0
                };

                if had_head_speech {
                    let text = match self
                        .decode_final_utterance(head, in_flight, cached_len, cached_text)
                        .await
                    {
                        Ok(text) => text,
                        Err(VoiceError::SessionCancelled) => {
                            let _ = self.lifecycle.cancel();
                            return Err(VoiceError::SessionCancelled);
                        }
                        Err(err) => return Err(err),
                    };
                    if !text.is_empty() {
                        self.committed_segments.push(text.clone());
                        let ep = self.lifecycle.emit_endpoint(
                            text,
                            false,
                            UtteranceRangeMs { start_ms, end_ms },
                        )?;
                        emitted.push(ep);
                    } else if had_prior_prefix {
                        let ep = self.lifecycle.emit_endpoint(
                            String::new(),
                            false,
                            UtteranceRangeMs { start_ms, end_ms },
                        )?;
                        emitted.push(ep);
                    }
                } else {
                    if let Some(in_flight) = in_flight {
                        in_flight.cancel.cancel();
                    }
                    if had_prior_prefix {
                        let ep = self.lifecycle.emit_endpoint(
                            String::new(),
                            false,
                            UtteranceRangeMs { start_ms, end_ms },
                        )?;
                        emitted.push(ep);
                    }
                }
            }

            // Skip intermediate partial inference once finish() begins draining remaining audio,
            // or if a single-flight partial decode is already running on the worker thread.
            if self.finishing
                || !self.utterance_has_speech
                || self.in_flight_partial.is_some()
                || self.utterance_active_samples < self.partial_min_samples
                || self
                    .utterance_active_samples
                    .saturating_sub(self.last_partial_triggered_samples)
                    < self.partial_step_samples
            {
                return Ok(emitted);
            }

            self.last_partial_triggered_samples = self.utterance_active_samples;
            let sample_len = self.utterance_samples.len();
            let samples = self.utterance_samples.clone();
            let hint = self.effective_language_hint();

            if self.async_partials {
                // Non-blocking single-flight submission: never stalls audio ingestion or VAD.
                let partial_cancel = self.cancel.child_token();
                if let Some(rx) =
                    self.worker
                        .try_submit_pcm16_detailed(samples, hint, partial_cancel.clone())?
                {
                    self.in_flight_partial = Some(InFlightPartial {
                        sample_len,
                        cancel: partial_cancel,
                        rx,
                    });
                }
            } else {
                let output = match self
                    .worker
                    .transcribe_pcm16_detailed(samples, hint, self.cancel.clone())
                    .await
                {
                    Ok(out) => out,
                    Err(VoiceError::SessionCancelled) => {
                        let _ = self.lifecycle.cancel();
                        return Err(VoiceError::SessionCancelled);
                    }
                    Err(err) => return Err(err),
                };
                if let Some(ev) = self.apply_partial_output(sample_len, output)? {
                    emitted.push(ev);
                }
            }
            Ok(emitted)
        })
    }

    fn latest_partial(&self) -> Option<TranscriptEvent> {
        self.lifecycle.latest_partial()
    }

    fn flush_endpoint(&mut self) -> BoxFuture<'_, Result<Option<TranscriptEvent>, VoiceError>> {
        Box::pin(async move {
            self.lifecycle.ensure_active()?;
            let had_speech = self.utterance_has_speech;
            let in_flight = self.in_flight_partial.take();
            let cached_len = self.last_decoded_sample_len.take();
            let cached_text = self.last_decoded_text.take();
            let samples = std::mem::take(&mut self.utterance_samples);
            let start_ms = self
                .lifecycle
                .format()
                .duration_ms_for_samples(self.utterance_start_sample);
            let end_ms = self.lifecycle.total_duration_ms().max(start_ms);
            self.reset_active_utterance_state();

            if !had_speech || samples.is_empty() {
                if let Some(in_flight) = in_flight {
                    in_flight.cancel.cancel();
                }
                return Ok(None);
            }

            let text = match self
                .decode_final_utterance(samples, in_flight, cached_len, cached_text)
                .await
            {
                Ok(text) => text,
                Err(VoiceError::SessionCancelled) => {
                    let _ = self.lifecycle.cancel();
                    return Err(VoiceError::SessionCancelled);
                }
                Err(err) => return Err(err),
            };
            if text.is_empty() {
                return Ok(None);
            }

            self.committed_segments.push(text.clone());
            let event =
                self.lifecycle
                    .emit_endpoint(text, false, UtteranceRangeMs { start_ms, end_ms })?;
            Ok(Some(event))
        })
    }

    fn finish(&mut self) -> BoxFuture<'_, Result<TranscriptEvent, VoiceError>> {
        Box::pin(async move {
            self.lifecycle.begin_finish()?;
            self.finishing = true;
            let had_speech = self.utterance_has_speech;
            let in_flight = self.in_flight_partial.take();
            let cached_len = self.last_decoded_sample_len.take();
            let cached_text = self.last_decoded_text.take();
            let samples = std::mem::take(&mut self.utterance_samples);
            self.utterance_samples.shrink_to_fit();
            self.reset_active_utterance_state();

            if samples.is_empty() && self.committed_segments.is_empty() {
                if let Some(in_flight) = in_flight {
                    in_flight.cancel.cancel();
                }
                self.lifecycle.fail_finish();
                return Err(VoiceError::EmptyAudio);
            }

            if had_speech && !samples.is_empty() {
                match self
                    .decode_final_utterance(samples, in_flight, cached_len, cached_text)
                    .await
                {
                    Ok(text) => {
                        if !text.is_empty() {
                            self.committed_segments.push(text);
                        }
                    }
                    Err(VoiceError::SessionCancelled) => {
                        let _ = self.lifecycle.cancel();
                        return Err(VoiceError::SessionCancelled);
                    }
                    Err(err) => {
                        self.lifecycle.fail_finish();
                        return Err(err);
                    }
                }
            } else if let Some(in_flight) = in_flight {
                in_flight.cancel.cancel();
            }

            let final_text = join_transcript_segments(&self.committed_segments);
            self.committed_segments.clear();
            self.lifecycle.complete_finish(final_text, false)
        })
    }

    fn cancel(&mut self) -> Option<TranscriptEvent> {
        self.cancel.cancel();
        self.cancel_in_flight_partial();
        self.utterance_samples.clear();
        self.utterance_samples.shrink_to_fit();
        self.committed_segments.clear();
        self.committed_segments.shrink_to_fit();
        self.previous_hypothesis.clear();
        self.current_stable_prefix.clear();
        self.last_emitted_partial = None;
        self.last_decoded_sample_len = None;
        self.last_decoded_text = None;
        self.lifecycle.cancel()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dictation::assets::{LocalFileAssetSource, VoiceAssetCatalog};
    use crate::dictation::pipeline::{
        StreamingPipelineConfig, StreamingVoiceCoordinator, StreamingVoiceEvent,
    };
    use crate::dictation::silero_vad::VadSelectionPolicy;
    use crate::dictation::streaming::AudioFormat;
    use crate::dictation::vad::VadConfig;
    use std::collections::VecDeque;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    fn make_wav(sample_rate: u32, channels: u16, samples: &[i16]) -> Vec<u8> {
        let data_bytes = (samples.len() * 2) as u32;
        let byte_rate = sample_rate * u32::from(channels) * 2;
        let block_align = channels * 2;
        let mut out = Vec::with_capacity(44 + data_bytes as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes()); // PCM
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&byte_rate.to_le_bytes());
        out.extend_from_slice(&block_align.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_bytes.to_le_bytes());
        for &s in samples {
            out.extend_from_slice(&s.to_le_bytes());
        }
        out
    }

    type RecordedDecodePrompts = Arc<std::sync::Mutex<Vec<(Vec<i64>, i64)>>>;

    struct MockWhisperBackend {
        config: WhisperModelConfig,
        scripted_tokens: VecDeque<i64>,
        auto_lang_id: i64,
        step_delay: Duration,
        encode_calls: Arc<AtomicUsize>,
        decode_prompts: RecordedDecodePrompts,
        panic_on_encode: bool,
    }

    impl MockWhisperBackend {
        fn new(scripted_tokens: Vec<i64>) -> Self {
            Self {
                config: WhisperModelConfig::default(),
                scripted_tokens: scripted_tokens.into(),
                auto_lang_id: 50_260, // zh
                step_delay: Duration::ZERO,
                encode_calls: Arc::new(AtomicUsize::new(0)),
                decode_prompts: Arc::new(std::sync::Mutex::new(Vec::new())),
                panic_on_encode: false,
            }
        }
    }

    impl WhisperInferenceBackend for MockWhisperBackend {
        fn config(&self) -> &WhisperModelConfig {
            &self.config
        }

        fn encode(
            &mut self,
            mel: &[f32],
            n_mels: usize,
            n_frames: usize,
        ) -> Result<WhisperCrossCache, VoiceError> {
            assert_eq!(mel.len(), n_mels * n_frames);
            assert!(mel.iter().all(|v| v.is_finite()));
            if self.panic_on_encode {
                panic!("simulated worker panic inside local ASR encode");
            }
            self.encode_calls.fetch_add(1, Ordering::SeqCst);
            if !self.step_delay.is_zero() {
                std::thread::sleep(self.step_delay);
            }
            Ok(WhisperCrossCache {
                k: vec![0.0; 2],
                v: vec![0.0; 2],
                layers: 1,
                audio_ctx: 1,
                state_dim: 2,
            })
        }

        fn decode_step(
            &mut self,
            tokens: &[i64],
            offset: i64,
            _self_cache: &mut WhisperSelfCache,
            _cross_cache: &WhisperCrossCache,
        ) -> Result<Vec<f32>, VoiceError> {
            self.decode_prompts
                .lock()
                .unwrap()
                .push((tokens.to_vec(), offset));
            if !self.step_delay.is_zero() {
                std::thread::sleep(self.step_delay);
            }
            let mut logits = vec![-10.0f32; self.config.n_vocab];
            if tokens == [self.config.sot] && offset == 0 {
                logits[self.auto_lang_id as usize] = 10.0;
                return Ok(logits);
            }
            let next = self.scripted_tokens.pop_front().unwrap_or(self.config.eot);
            logits[next as usize] = 10.0;
            Ok(logits)
        }
    }

    fn make_test_token_table() -> WhisperTokenTable {
        // Test multi-byte UTF-8 CJK split across tokens + English word + empty EOT sentinel
        let zh_bytes = "你好".as_bytes();
        let part1 = BASE64_STANDARD.encode(&zh_bytes[..2]); // incomplete UTF-8 lead bytes
        let part2 = BASE64_STANDARD.encode(&zh_bytes[2..]); // remainder completing 你好
        let en = BASE64_STANDARD.encode(b" Rust");
        let tag = BASE64_STANDARD.encode(b"<|nospeech|>");
        let txt = format!(
            "{part1} 10
{part2} 11
{en} 12
{tag} 13
= 50257
"
        );
        WhisperTokenTable::parse(&txt).expect("valid token table")
    }

    #[test]
    fn fft_400_matches_direct_dft_within_tolerance() {
        let mut input = [0.0f32; WHISPER_N_FFT];
        for (n, slot) in input.iter_mut().enumerate() {
            let t = n as f32 / WHISPER_SAMPLE_RATE as f32;
            *slot = 0.6 * (2.0 * PI * 440.0 * t).sin() + 0.3 * (2.0 * PI * 1760.0 * t).cos();
        }
        let mut fast_power = [0.0f32; WHISPER_N_FREQ_BINS];
        fft_400_real_power(&input, &mut fast_power);

        for (k, &observed) in fast_power.iter().enumerate() {
            let mut re = 0.0f64;
            let mut im = 0.0f64;
            for (n, &x) in input.iter().enumerate() {
                let angle = -2.0 * std::f64::consts::PI * ((k * n) as f64) / (WHISPER_N_FFT as f64);
                re += f64::from(x) * angle.cos();
                im += f64::from(x) * angle.sin();
            }
            let expected = (re * re + im * im) as f32;
            let diff = (observed - expected).abs();
            assert!(
                diff < 1e-2,
                "bin {k} mismatch: fast={observed} expected={expected} diff={diff}"
            );
        }
    }

    #[test]
    fn whisper_mel_spectrogram_preserves_shape_finiteness_and_dynamic_range() {
        let mut sine = Vec::with_capacity(WHISPER_SAMPLE_RATE);
        for n in 0..WHISPER_SAMPLE_RATE {
            let v = ((2.0 * PI * 1000.0 * (n as f32) / WHISPER_SAMPLE_RATE as f32).sin() * 16_000.0)
                as i16;
            sine.push(v);
        }
        let mel = whisper_log_mel_spectrogram(&sine);
        assert_eq!(mel.len(), WHISPER_N_MELS * WHISPER_N_FRAMES);
        assert!(mel.iter().all(|v| v.is_finite()));

        // Whisper normalization clamps to [max - 8, max] then maps (v + 4) / 4,
        // so peak - min must be <= 2.0.
        let max_v = mel.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let min_v = mel.iter().copied().fold(f32::INFINITY, f32::min);
        assert!(
            max_v - min_v <= 2.0001,
            "dynamic range too wide: {min_v}..{max_v}"
        );

        // Silence produces constant finite values.
        let silence_mel = whisper_log_mel_spectrogram(&[0i16; 1600]);
        assert_eq!(silence_mel.len(), WHISPER_N_MELS * WHISPER_N_FRAMES);
        assert!(silence_mel.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn wav_decoder_handles_mono_stereo_resampling_and_rejects_invalid_headers() {
        let mono_16k = vec![100i16, -200, 300, -400];
        let wav = make_wav(16_000, 1, &mono_16k);
        assert_eq!(decode_wav_to_16khz_mono_pcm16(&wav).unwrap(), mono_16k);

        // Stereo downmix (average of L and R)
        let stereo = vec![1000i16, 3000, -4000, -2000];
        let wav_stereo = make_wav(16_000, 2, &stereo);
        assert_eq!(
            decode_wav_to_16khz_mono_pcm16(&wav_stereo).unwrap(),
            vec![2000, -3000]
        );

        // 48 kHz -> 16 kHz resampling reduces length by ~3x
        let samples_48k = vec![1234i16; 4800];
        let wav_48k = make_wav(48_000, 1, &samples_48k);
        let resampled = decode_wav_to_16khz_mono_pcm16(&wav_48k).unwrap();
        assert_eq!(resampled.len(), 1600);
        assert!(resampled.iter().all(|&s| (s - 1234).abs() <= 1));

        // Corrupt header fails cleanly
        assert!(matches!(
            decode_wav_to_16khz_mono_pcm16(b"not a wav"),
            Err(VoiceError::InvalidAudio(_))
        ));
    }

    #[test]
    fn token_table_decodes_multibyte_cjk_and_strips_special_tags() {
        let table = make_test_token_table();
        let text = table.decode_tokens(&[50_258, 10, 11, 13, 12, 50_257], WHISPER_DEFAULT_EOT);
        assert_eq!(text, "你好 Rust");

        assert_eq!(
            clean_whisper_transcript("  <|zh|><|transcribe|> Hello   world <|endoftext|> "),
            "Hello world"
        );
        assert_eq!(normalize_whisper_language_hint("zh-CN"), Some("zh".into()));
        assert_eq!(normalize_whisper_language_hint("en_US"), Some("en".into()));
        assert_eq!(normalize_whisper_language_hint("auto"), None);
    }

    #[test]
    fn whisper_transcriber_auto_detects_language_respects_hint_and_guards_repetition() {
        let table = make_test_token_table();
        let backend = MockWhisperBackend::new(vec![10, 11, 12, WHISPER_DEFAULT_EOT]);
        let prompts = backend.decode_prompts.clone();
        let mut transcriber = WhisperTranscriber::with_backend(backend, table.clone());
        let cancel = CancellationToken::new();

        // Auto-detect path: first step is [sot] at offset 0 on a fresh cache,
        // then full 4-token prompt [sot, zh, transcribe, no_timestamps] at offset 0.
        let text = transcriber
            .transcribe_pcm16(&vec![100i16; 3200], None, &cancel)
            .expect("auto-detect transcription");
        assert_eq!(text, "你好 Rust");
        let calls = prompts.lock().unwrap();
        assert_eq!(calls[0], (vec![WHISPER_DEFAULT_SOT], 0));
        assert_eq!(
            calls[1],
            (
                vec![
                    WHISPER_DEFAULT_SOT,
                    50_260,
                    WHISPER_DEFAULT_TRANSCRIBE,
                    WHISPER_DEFAULT_NO_TIMESTAMPS
                ],
                0
            )
        );
        drop(calls);

        // Explicit English hint path: single 4-token prompt prefill at offset 0
        let backend_en = MockWhisperBackend::new(vec![12, WHISPER_DEFAULT_EOT]);
        let prompts_en = backend_en.decode_prompts.clone();
        let mut transcriber_en = WhisperTranscriber::with_backend(backend_en, table.clone());
        let text_en = transcriber_en
            .transcribe_pcm16(&vec![100i16; 3200], Some("en-US"), &cancel)
            .expect("explicit hint transcription");
        assert_eq!(text_en, "Rust");
        assert_eq!(
            prompts_en.lock().unwrap()[0],
            (
                vec![
                    WHISPER_DEFAULT_SOT,
                    50_259,
                    WHISPER_DEFAULT_TRANSCRIBE,
                    WHISPER_DEFAULT_NO_TIMESTAMPS,
                ],
                0
            )
        );

        // Repetition loop guard stops infinite token loops well below max_tokens
        let loop_backend = MockWhisperBackend::new(vec![12; 100]);
        let mut loop_transcriber =
            WhisperTranscriber::with_backend(loop_backend, table).with_max_tokens_per_chunk(100);
        let loop_text = loop_transcriber
            .transcribe_pcm16(&vec![100i16; 3200], Some("en"), &cancel)
            .expect("repetition guard must terminate cleanly");
        assert_eq!(
            loop_text.split_whitespace().count(),
            MAX_CONSECUTIVE_TOKEN_REPEATS
        );
    }

    #[test]
    fn readiness_and_resolution_fail_closed_when_assets_or_runtime_missing_or_corrupted() {
        let dir = tempfile::tempdir().unwrap();
        let mirror = tempfile::tempdir().unwrap();
        let manager = VoiceAssetManager::new(
            dir.path(),
            VoiceAssetCatalog::builtin(),
            Arc::new(LocalFileAssetSource::new(mirror.path())),
        );

        let readiness = inspect_local_asr_readiness(Some(&manager), None, false);
        assert!(!readiness.ready);
        assert!(!readiness.assets_ready);
        assert_eq!(
            readiness.blocked_reason.as_deref(),
            Some("local_assets_not_installed")
        );

        // Corrupt one installed file and ensure SHA-256 verification catches it
        let enc_path = manager
            .resolve_asset_path(WHISPER_BASE_INT8_ENCODER_ASSET_ID)
            .unwrap();
        fs::create_dir_all(enc_path.parent().unwrap()).unwrap();
        fs::write(&enc_path, b"corrupted bytes").unwrap();

        let corrupt_readiness = inspect_local_asr_readiness(Some(&manager), None, true);
        assert!(!corrupt_readiness.ready);
        assert_eq!(
            corrupt_readiness.blocked_reason.as_deref(),
            Some("local_assets_corrupted")
        );
        let err = resolve_whisper_asset_paths(&manager).unwrap_err();
        assert!(matches!(err, VoiceError::Backend(msg) if msg.contains("SHA-256")));
    }

    #[test]
    fn wav_decoder_rejects_malformed_chunks_non_pcm_zero_rates_and_overduration_before_alloc() {
        // 0 channels
        let zero_ch = make_wav(16_000, 0, &[100, 200]);
        assert!(matches!(
            decode_wav_to_16khz_mono_pcm16(&zero_ch),
            Err(VoiceError::InvalidAudio(msg)) if msg.contains("channel count")
        ));

        // 0 sample rate
        let zero_sr = make_wav(0, 1, &[100, 200]);
        assert!(matches!(
            decode_wav_to_16khz_mono_pcm16(&zero_sr),
            Err(VoiceError::InvalidAudio(msg)) if msg.contains("sample rate")
        ));

        // IEEE float format code (3) rejected
        let mut float_wav = make_wav(16_000, 1, &[100, 200]);
        float_wav[20..22].copy_from_slice(&3u16.to_le_bytes());
        assert!(matches!(
            decode_wav_to_16khz_mono_pcm16(&float_wav),
            Err(VoiceError::InvalidAudio(msg)) if msg.contains("format code 3")
        ));

        // Odd-length unknown chunk (JUNK length 3 + 1 pad byte) before data is parsed cleanly
        let samples = vec![111i16, -222, 333];
        let data_bytes = (samples.len() * 2) as u32;
        let mut odd_chunk_wav = Vec::new();
        odd_chunk_wav.extend_from_slice(b"RIFF");
        odd_chunk_wav.extend_from_slice(&(4u32 + 24 + 12 + 8 + data_bytes).to_le_bytes());
        odd_chunk_wav.extend_from_slice(b"WAVE");
        odd_chunk_wav.extend_from_slice(b"fmt ");
        odd_chunk_wav.extend_from_slice(&16u32.to_le_bytes());
        odd_chunk_wav.extend_from_slice(&1u16.to_le_bytes());
        odd_chunk_wav.extend_from_slice(&1u16.to_le_bytes());
        odd_chunk_wav.extend_from_slice(&16_000u32.to_le_bytes());
        odd_chunk_wav.extend_from_slice(&32_000u32.to_le_bytes());
        odd_chunk_wav.extend_from_slice(&2u16.to_le_bytes());
        odd_chunk_wav.extend_from_slice(&16u16.to_le_bytes());
        odd_chunk_wav.extend_from_slice(b"JUNK");
        odd_chunk_wav.extend_from_slice(&3u32.to_le_bytes());
        odd_chunk_wav.extend_from_slice(&[1u8, 2, 3, 0]);
        odd_chunk_wav.extend_from_slice(b"data");
        odd_chunk_wav.extend_from_slice(&data_bytes.to_le_bytes());
        for &s in &samples {
            odd_chunk_wav.extend_from_slice(&s.to_le_bytes());
        }
        assert_eq!(
            decode_wav_to_16khz_mono_pcm16(&odd_chunk_wav).unwrap(),
            samples
        );

        // Huge / overflowing chunk_len (u32::MAX) rejected without panic
        let mut overflow_wav = make_wav(16_000, 1, &[100, 200]);
        overflow_wav[40..44].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(
            decode_wav_to_16khz_mono_pcm16(&overflow_wav),
            Err(VoiceError::InvalidAudio(_))
        ));

        // Over-duration WAV (8 kHz -> >10 minutes of 16 kHz audio) rejected pre-allocation
        let over_frames_8k = (MAX_LOCAL_ASR_SESSION_SAMPLES / 2) + 16;
        let over_wav = make_wav(8_000, 1, &vec![0i16; over_frames_8k]);
        assert!(matches!(
            decode_wav_to_16khz_mono_pcm16(&over_wav),
            Err(VoiceError::DurationLimitExceeded { limit_ms, .. })
                if limit_ms == MAX_LOCAL_ASR_SESSION_DURATION_MS
        ));
    }

    #[test]
    fn token_table_rejects_oversized_id_and_self_cache_checks_overflow() {
        let huge = format!("IQ== {}\n", MAX_WHISPER_TOKEN_ID + 1);
        assert!(matches!(
            WhisperTokenTable::parse(&huge),
            Err(VoiceError::Backend(msg)) if msg.contains("exceeds limit")
        ));

        let bad_cfg = WhisperModelConfig {
            n_text_layer: usize::MAX,
            n_text_ctx: 4,
            ..Default::default()
        };
        assert!(matches!(
            WhisperSelfCache::zeros(&bad_cfg),
            Err(VoiceError::Backend(msg)) if msg.contains("overflowed")
        ));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn local_asr_worker_stays_off_tokio_executor_retries_transient_init_propagates_panic_and_honors_cancel()
     {
        // Retryable loader: first call fails transiently, second call succeeds cleanly
        let attempts = Arc::new(AtomicUsize::new(0));
        let attempts_ref = attempts.clone();
        let retry_worker = LocalAsrWorker::spawn_with_loader(move || {
            let n = attempts_ref.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                return Err(VoiceError::Backend("transient ORT init error".into()));
            }
            let table = make_test_token_table();
            let backend = MockWhisperBackend::new(vec![10, 11, 12, WHISPER_DEFAULT_EOT]);
            Ok(WhisperTranscriber::with_backend(backend, table))
        });
        let first_err = retry_worker
            .transcribe_pcm16(
                vec![500i16; 1600],
                Some("zh".into()),
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(matches!(first_err, VoiceError::Backend(msg) if msg.contains("transient")));
        let recovered = retry_worker
            .transcribe_pcm16(
                vec![500i16; 1600],
                Some("zh".into()),
                CancellationToken::new(),
            )
            .await
            .expect("worker must recover after transient initialization failure");
        assert_eq!(recovered, "你好 Rust");
        assert_eq!(attempts.load(Ordering::SeqCst), 2);

        // Concurrent lightweight task must continue ticking on single-threaded Tokio runtime
        // while the blocking ASR inference runs off-executor.
        let worker = LocalAsrWorker::spawn_with_loader(|| {
            let table = make_test_token_table();
            let mut slow_backend = MockWhisperBackend::new(vec![10, 11, 12, WHISPER_DEFAULT_EOT]);
            slow_backend.step_delay = Duration::from_millis(35);
            Ok(WhisperTranscriber::with_backend(slow_backend, table))
        });
        let engine_for_caps = LocalWhisperEngine::with_worker(worker.clone());
        let caps = engine_for_caps.capabilities();
        assert_eq!(
            caps.max_audio_bytes,
            ((caps.max_duration_ms as usize) * WHISPER_SAMPLE_RATE / 1000) * PCM16_BYTES_PER_SAMPLE
        );

        let ticks = Arc::new(AtomicUsize::new(0));
        let ticks_clone = ticks.clone();
        let ticker = tokio::spawn(async move {
            for _ in 0..8 {
                tokio::time::sleep(Duration::from_millis(10)).await;
                ticks_clone.fetch_add(1, Ordering::SeqCst);
            }
        });

        let text = worker
            .transcribe_pcm16(
                vec![500i16; 3200],
                Some("zh".into()),
                CancellationToken::new(),
            )
            .await
            .expect("worker transcription succeeds");
        ticker.await.unwrap();
        assert_eq!(text, "你好 Rust");
        assert!(
            ticks.load(Ordering::SeqCst) >= 4,
            "Tokio single-threaded executor was blocked during local ASR inference"
        );

        // Cancellation returns SessionCancelled promptly without waiting for full decode
        let cancel_worker = LocalAsrWorker::spawn_with_loader(|| {
            let table2 = make_test_token_table();
            let mut slow_backend2 = MockWhisperBackend::new(vec![12; 40]);
            slow_backend2.step_delay = Duration::from_millis(40);
            Ok(WhisperTranscriber::with_backend(slow_backend2, table2))
        });
        let cancel = CancellationToken::new();
        let cancel_trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(15)).await;
            cancel_trigger.cancel();
        });
        let cancelled = cancel_worker
            .transcribe_pcm16(vec![500i16; 3200], Some("en".into()), cancel)
            .await;
        assert!(matches!(cancelled, Err(VoiceError::SessionCancelled)));

        // Worker panic propagates explicitly as VoiceError::Backend (never hangs)
        let panic_worker = LocalAsrWorker::spawn_with_loader(|| {
            let table3 = make_test_token_table();
            let mut panic_backend = MockWhisperBackend::new(vec![12]);
            panic_backend.panic_on_encode = true;
            Ok(WhisperTranscriber::with_backend(panic_backend, table3))
        });
        let panicked = panic_worker
            .transcribe_pcm16(
                vec![500i16; 3200],
                Some("en".into()),
                CancellationToken::new(),
            )
            .await;
        assert!(matches!(panicked, Err(VoiceError::Backend(_))));
    }

    #[tokio::test]
    async fn local_whisper_engine_wires_cleanly_into_streaming_voice_coordinator() {
        let worker = LocalAsrWorker::spawn_with_loader(|| {
            let table = make_test_token_table();
            let backend = MockWhisperBackend::new(vec![10, 11, 12, WHISPER_DEFAULT_EOT]);
            Ok(WhisperTranscriber::with_backend(backend, table))
        });
        let engine = LocalWhisperEngine::with_worker(worker);

        let config = StreamingPipelineConfig {
            session: VoiceSessionConfig {
                language_hint: Some("zh".into()),
                vad: Some(VadConfig::default()),
                ..VoiceSessionConfig::default()
            },
            vad_policy: VadSelectionPolicy::ForceEnergy,
            ..StreamingPipelineConfig::default()
        };

        let (mut coordinator, mut events) =
            StreamingVoiceCoordinator::start_with_engine(&engine, config, None)
                .await
                .expect("start streaming coordinator with LocalWhisperEngine");

        coordinator
            .push_audio(
                AudioChunk::new(AudioFormat::PCM_16KHZ_MONO, vec![2000i16; 4800], Some(0))
                    .expect("valid audio chunk"),
            )
            .await
            .expect("push audio");
        let terminal = coordinator.finish().await.expect("finish coordinator");
        assert!(matches!(
            terminal,
            TranscriptEvent::Final { ref text, .. } if text == "你好 Rust"
        ));

        let mut saw_final = false;
        while let Some(ev) = events.recv().await {
            if let StreamingVoiceEvent::Transcript(TranscriptEvent::Final { text, .. }) = ev.event {
                assert_eq!(text, "你好 Rust");
                saw_final = true;
            }
        }
        assert!(saw_final);
    }

    #[test]
    fn streaming_prefix_stabilization_and_segment_joining_rules() {
        // Latin word boundary: never split inside an incomplete word
        assert_eq!(longest_stable_prefix("hel", "hello"), "");
        assert_eq!(longest_stable_prefix("hello wor", "hello world"), "hello ");
        assert_eq!(
            longest_stable_prefix("hello world", "hello world"),
            "hello world"
        );

        // CJK character boundary: commits every agreed CJK character
        assert_eq!(
            longest_stable_prefix("今天天气", "今天天气不错"),
            "今天天气"
        );

        // Monotonic convergence even if Whisper revises earlier tokens
        let (s1, u1) = compute_partial_parts("", "", "今天天气");
        assert_eq!(s1, "");
        assert_eq!(u1, "今天天气");

        let (s2, u2) = compute_partial_parts(&s1, "今天天气", "今天天气不错");
        assert_eq!(s2, "今天天气");
        assert_eq!(u2, "不错");

        let (s3, u3) = compute_partial_parts(&s2, "今天天气不错", "今天太阳真好");
        assert!(s3.starts_with(&s2), "stable_prefix must stay monotonic");
        assert_eq!(s3, "今天天气");
        assert_eq!(u3, "太阳真好");

        // CJK and Latin segment joining
        assert_eq!(
            join_transcript_segments(&["你好".into(), "世界".into()]),
            "你好世界"
        );
        assert_eq!(
            join_transcript_segments(&["Hello".into(), "world".into()]),
            "Hello world"
        );
        assert_eq!(
            join_transcript_segments(&["Hello".into(), "!".into(), "Next.".into()]),
            "Hello! Next."
        );
        assert_eq!(
            join_transcript_segments(&["你好".into(), "Rust".into()]),
            "你好 Rust"
        );
    }

    #[tokio::test]
    async fn local_whisper_streaming_emits_partials_vad_endpoints_and_stitches_final() {
        // Script 4 decode passes:
        // Pass 1 (partial 1): "你好"
        // Pass 2 (partial 2): "你好 Rust" -> stable_prefix converges to "你好", unstable_tail " Rust"
        // Pass 3 (VAD endpoint 1): "你好 Rust"
        // Pass 4 (finish trailing utterance 2): "你好"
        let worker = LocalAsrWorker::spawn_with_loader(|| {
            let table = make_test_token_table();
            let backend = MockWhisperBackend::new(vec![
                10,
                11,
                WHISPER_DEFAULT_EOT,
                10,
                11,
                12,
                WHISPER_DEFAULT_EOT,
                10,
                11,
                12,
                WHISPER_DEFAULT_EOT,
                10,
                11,
                WHISPER_DEFAULT_EOT,
            ]);
            Ok(WhisperTranscriber::with_backend(backend, table))
        });
        let engine = LocalWhisperEngine::with_worker(worker)
            .with_partial_cadence(3200, 3200)
            .with_blocking_partials(true);
        assert!(engine.capabilities().streaming);

        let config = StreamingPipelineConfig {
            session: VoiceSessionConfig {
                language_hint: Some("zh".into()),
                vad: Some(VadConfig {
                    min_speech_ms: 96,
                    silence_hangover_ms: 192,
                    ..VadConfig::default()
                }),
                ..VoiceSessionConfig::default()
            },
            vad_policy: VadSelectionPolicy::ForceEnergy,
            ..StreamingPipelineConfig::default()
        };

        let (mut coordinator, events) =
            StreamingVoiceCoordinator::start_with_engine(&engine, config, None)
                .await
                .expect("start streaming coordinator");

        // Utterance 1: two 200 ms voiced chunks -> triggers partial 1 and partial 2
        coordinator
            .push_audio(AudioChunk::pcm_16khz_mono(vec![4000i16; 3200], Some(0)).unwrap())
            .await
            .unwrap();
        coordinator
            .push_audio(AudioChunk::pcm_16khz_mono(vec![4000i16; 3200], Some(200)).unwrap())
            .await
            .unwrap();

        // 600 ms silence -> triggers VAD endpoint + flush_endpoint (pass 3)
        coordinator
            .push_audio(AudioChunk::pcm_16khz_mono(vec![0i16; 9600], Some(400)).unwrap())
            .await
            .unwrap();

        // Utterance 2: 150 ms voiced (< partial cadence, committed on finish pass 4)
        coordinator
            .push_audio(AudioChunk::pcm_16khz_mono(vec![4000i16; 2400], Some(1000)).unwrap())
            .await
            .unwrap();

        let final_ev = coordinator.finish().await.expect("finish multi-utterance");
        assert_eq!(
            final_ev,
            TranscriptEvent::Final {
                text: "你好 Rust 你好".to_owned(),
                refined: false,
            }
        );

        let all = events.collect_all().await;
        let partials: Vec<(String, String)> = all
            .iter()
            .filter_map(|e| match &e.event {
                StreamingVoiceEvent::Transcript(TranscriptEvent::Partial {
                    stable_prefix,
                    unstable_tail,
                    ..
                }) => Some((stable_prefix.clone(), unstable_tail.clone())),
                _ => None,
            })
            .collect();
        assert!(
            partials.len() >= 2
                && partials[0] == ("".to_owned(), "你好".to_owned())
                && partials[1] == ("你好".to_owned(), " Rust".to_owned()),
            "expected monotonic partials starting with 你好 -> 你好| Rust, got {partials:?}"
        );

        let endpoints: Vec<String> = all
            .iter()
            .filter_map(|e| match &e.event {
                StreamingVoiceEvent::Transcript(TranscriptEvent::Endpoint { text, .. }) => {
                    Some(text.clone())
                }
                _ => None,
            })
            .collect();
        assert_eq!(endpoints, vec!["你好 Rust".to_owned()]);
    }

    #[tokio::test]
    async fn local_whisper_streaming_skips_pure_silence_and_cancels_cleanly() {
        let worker = LocalAsrWorker::spawn_with_loader(|| {
            let table = make_test_token_table();
            let backend = MockWhisperBackend::new(vec![10, 11, WHISPER_DEFAULT_EOT]);
            Ok(WhisperTranscriber::with_backend(backend, table))
        });
        let engine = LocalWhisperEngine::with_worker(worker).with_partial_cadence(1600, 1600);
        let (mut coordinator, events) = StreamingVoiceCoordinator::start_with_engine(
            &engine,
            StreamingPipelineConfig {
                session: VoiceSessionConfig {
                    vad: Some(VadConfig::default()),
                    ..VoiceSessionConfig::default()
                },
                vad_policy: VadSelectionPolicy::ForceEnergy,
                ..StreamingPipelineConfig::default()
            },
            None,
        )
        .await
        .unwrap();

        // Push pure silence: must not emit hallucinated partials or text on finish
        coordinator
            .push_audio(AudioChunk::pcm_16khz_mono(vec![0i16; 4800], Some(0)).unwrap())
            .await
            .unwrap();
        let finished = coordinator.finish().await.unwrap();
        assert!(matches!(
            finished,
            TranscriptEvent::Final { ref text, .. } if text.is_empty()
        ));
        let collected = events.collect_all().await;
        assert!(
            !collected.iter().any(|e| matches!(
                e.event,
                StreamingVoiceEvent::Transcript(TranscriptEvent::Partial { .. })
            )),
            "pure silence must not emit partial transcripts"
        );

        // Instant cancel emits Cancelled and never commits Final
        let cancel_worker = LocalAsrWorker::spawn_with_loader(|| {
            let table = make_test_token_table();
            let mut backend = MockWhisperBackend::new(vec![12; 40]);
            backend.step_delay = Duration::from_millis(25);
            Ok(WhisperTranscriber::with_backend(backend, table))
        });
        let cancel_engine =
            LocalWhisperEngine::with_worker(cancel_worker).with_partial_cadence(1600, 1600);
        let (mut cancel_coord, cancel_events) = StreamingVoiceCoordinator::start_with_engine(
            &cancel_engine,
            StreamingPipelineConfig {
                session: VoiceSessionConfig {
                    vad: Some(VadConfig::default()),
                    ..VoiceSessionConfig::default()
                },
                vad_policy: VadSelectionPolicy::ForceEnergy,
                ..StreamingPipelineConfig::default()
            },
            None,
        )
        .await
        .unwrap();
        let cancel_handle = cancel_coord.cancellation_handle();
        let push_task = tokio::spawn(async move {
            let _ = cancel_coord
                .push_audio(AudioChunk::pcm_16khz_mono(vec![3000i16; 3200], Some(0)).unwrap())
                .await;
            cancel_coord.cancel().await
        });
        tokio::time::sleep(Duration::from_millis(15)).await;
        cancel_handle.cancel();
        let _ = push_task.await;
        let evs = cancel_events.collect_all().await;
        assert!(evs.iter().any(|e| matches!(
            e.event,
            StreamingVoiceEvent::Transcript(TranscriptEvent::Cancelled)
        )));
        assert!(!evs.iter().any(|e| matches!(
            e.event,
            StreamingVoiceEvent::Transcript(TranscriptEvent::Final { .. })
        )));
    }

    #[tokio::test]
    async fn local_whisper_preserves_short_soft_speech_followed_by_long_silence() {
        // 1 s soft speech (amplitude 200 -> RMS ~0.0061 >= 0.004) + 9 s silence
        // Whole-utterance RMS would be ~0.0019 < 0.004, so flush_endpoint and finish
        // must preserve the remembered `utterance_has_speech` flag instead of dropping it.
        let soft_speech = vec![200i16; WHISPER_SAMPLE_RATE];
        let long_silence = vec![0i16; WHISPER_SAMPLE_RATE * 9];

        // Path 1: explicit flush_endpoint
        let worker_ep = LocalAsrWorker::spawn_with_loader(|| {
            let table = make_test_token_table();
            let backend = MockWhisperBackend::new(vec![10, 11, WHISPER_DEFAULT_EOT]);
            Ok(WhisperTranscriber::with_backend(backend, table))
        });
        let engine_ep = LocalWhisperEngine::with_worker(worker_ep)
            .with_partial_cadence(WHISPER_CHUNK_SAMPLES, WHISPER_CHUNK_SAMPLES);
        let mut sess_ep = engine_ep
            .start_session(VoiceSessionConfig {
                vad: None,
                ..VoiceSessionConfig::default()
            })
            .await
            .unwrap();
        sess_ep
            .push_audio(AudioChunk::pcm_16khz_mono(soft_speech.clone(), Some(0)).unwrap())
            .await
            .unwrap();
        sess_ep
            .push_audio(AudioChunk::pcm_16khz_mono(long_silence.clone(), Some(1000)).unwrap())
            .await
            .unwrap();
        let ep = sess_ep
            .flush_endpoint()
            .await
            .unwrap()
            .expect("1s soft speech + 9s silence must not be dropped by flush_endpoint");
        assert!(matches!(
            ep,
            TranscriptEvent::Endpoint { ref text, .. } if text == "你好"
        ));
        let fin_ep = sess_ep.finish().await.unwrap();
        assert_eq!(
            fin_ep,
            TranscriptEvent::Final {
                text: "你好".to_owned(),
                refined: false,
            }
        );

        // Path 2: finish() directly without prior flush_endpoint
        let worker_fin = LocalAsrWorker::spawn_with_loader(|| {
            let table = make_test_token_table();
            let backend = MockWhisperBackend::new(vec![10, 11, WHISPER_DEFAULT_EOT]);
            Ok(WhisperTranscriber::with_backend(backend, table))
        });
        let engine_fin = LocalWhisperEngine::with_worker(worker_fin)
            .with_partial_cadence(WHISPER_CHUNK_SAMPLES, WHISPER_CHUNK_SAMPLES);
        let mut sess_fin = engine_fin
            .start_session(VoiceSessionConfig {
                vad: None,
                ..VoiceSessionConfig::default()
            })
            .await
            .unwrap();
        sess_fin
            .push_audio(AudioChunk::pcm_16khz_mono(soft_speech, Some(0)).unwrap())
            .await
            .unwrap();
        sess_fin
            .push_audio(AudioChunk::pcm_16khz_mono(long_silence, Some(1000)).unwrap())
            .await
            .unwrap();
        let fin = sess_fin.finish().await.unwrap();
        assert_eq!(
            fin,
            TranscriptEvent::Final {
                text: "你好".to_owned(),
                refined: false,
            }
        );
    }

    #[tokio::test]
    async fn local_whisper_rolls_over_30s_utterance_without_prefix_duplication_and_joins_cjk_cleanly()
     {
        // Part A: batch transcribe_pcm16 across >30s CJK windows must not insert an ASCII space.
        let mut batch_transcriber = WhisperTranscriber::with_backend(
            MockWhisperBackend::new(vec![
                10,
                11,
                WHISPER_DEFAULT_EOT,
                10,
                11,
                WHISPER_DEFAULT_EOT,
            ]),
            make_test_token_table(),
        );
        let two_windows = vec![2000i16; WHISPER_CHUNK_SAMPLES + 16_000];
        let joined_cjk = batch_transcriber
            .transcribe_pcm16(&two_windows, Some("zh"), &CancellationToken::new())
            .expect("multi-window CJK transcription succeeds");
        assert_eq!(joined_cjk, "你好你好");

        // Part B: streaming single utterance crossing 30s commits the 30s head as an Endpoint,
        // resets active prefix, and emits a clean post-rollover Partial without duplication.
        // Scripted passes:
        // 1) Partial 1 @ 10s -> "你好"
        // 2) Partial 2 @ 20s -> "你好 Rust" (stable_prefix = "你好")
        // 3) 30s head rollover Endpoint -> "你好 Rust"
        // 4) Post-rollover Partial @ 35s (5s into window 2) -> "你好" (stable_prefix = "")
        // 5) Final window 2 -> "你好"
        // Scripted passes (zero duplicate re-decodes on exact-length 30s rollover & finish):
        // 1) Partial 1 @ 10s -> "你好"
        // 2) Partial 2 @ 20s -> "你好 Rust" (stable_prefix = "你好")
        // 3) Partial 3 @ 30s -> "你好 Rust" (reused verbatim by 30s Endpoint rollover!)
        // 4) Post-rollover Partial @ 35s (5s into window 2) -> "你好" (reused verbatim by finish()!)
        let worker = LocalAsrWorker::spawn_with_loader(|| {
            let backend = MockWhisperBackend::new(vec![
                10,
                11,
                WHISPER_DEFAULT_EOT,
                10,
                11,
                12,
                WHISPER_DEFAULT_EOT,
                10,
                11,
                12,
                WHISPER_DEFAULT_EOT,
                10,
                11,
                WHISPER_DEFAULT_EOT,
            ]);
            Ok(WhisperTranscriber::with_backend(
                backend,
                make_test_token_table(),
            ))
        });
        let engine = LocalWhisperEngine::with_worker(worker)
            .with_partial_cadence(WHISPER_SAMPLE_RATE * 5, WHISPER_SAMPLE_RATE * 5)
            .with_blocking_partials(true);
        let mut session = engine
            .start_session(VoiceSessionConfig {
                language_hint: Some("zh".into()),
                vad: None,
                ..VoiceSessionConfig::default()
            })
            .await
            .unwrap();

        let ev1 = session
            .push_audio(
                AudioChunk::pcm_16khz_mono(vec![3000i16; WHISPER_SAMPLE_RATE * 10], Some(0))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            ev1,
            vec![TranscriptEvent::Partial {
                stable_prefix: "".into(),
                unstable_tail: "你好".into(),
                seq: 1,
            }]
        );

        let ev2 = session
            .push_audio(
                AudioChunk::pcm_16khz_mono(vec![3000i16; WHISPER_SAMPLE_RATE * 10], Some(10_000))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            ev2,
            vec![TranscriptEvent::Partial {
                stable_prefix: "你好".into(),
                unstable_tail: " Rust".into(),
                seq: 2,
            }]
        );

        // Push up to 30s (within single window)
        let _ev_at_30 = session
            .push_audio(
                AudioChunk::pcm_16khz_mono(vec![3000i16; WHISPER_SAMPLE_RATE * 10], Some(20_000))
                    .unwrap(),
            )
            .await
            .unwrap();

        // Push 5s more (total 35s): crosses 30s -> emits Endpoint for [0..30s],
        // resets prefix, then emits clean Partial for remaining 5s window [30..35s].
        let ev3 = session
            .push_audio(
                AudioChunk::pcm_16khz_mono(vec![3000i16; WHISPER_SAMPLE_RATE * 5], Some(30_000))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ev3.len(), 2);
        assert!(matches!(
            &ev3[0],
            TranscriptEvent::Endpoint {
                utterance_id: 1,
                text,
                range_ms: UtteranceRangeMs { start_ms: 0, end_ms: 30_000 },
                ..
            } if text == "你好 Rust"
        ));
        assert_eq!(
            ev3[1],
            TranscriptEvent::Partial {
                stable_prefix: "".into(),
                unstable_tail: "你好".into(),
                seq: 4,
            }
        );

        let final_ev = session.finish().await.unwrap();
        assert_eq!(
            final_ev,
            TranscriptEvent::Final {
                text: "你好 Rust 你好".into(),
                refined: false,
            }
        );
    }

    #[tokio::test]
    async fn local_whisper_single_flight_async_partial_never_blocks_and_reuses_exact_decode_on_finish()
     {
        let encode_calls = Arc::new(AtomicUsize::new(0));
        let encode_calls_ref = encode_calls.clone();
        let worker = LocalAsrWorker::spawn_with_loader(move || {
            let mut backend = MockWhisperBackend::new(vec![
                10,
                11,
                WHISPER_DEFAULT_EOT,
                10,
                11,
                12,
                WHISPER_DEFAULT_EOT,
            ]);
            backend.step_delay = Duration::from_millis(25);
            backend.encode_calls = encode_calls_ref.clone();
            Ok(WhisperTranscriber::with_backend(
                backend,
                make_test_token_table(),
            ))
        });

        // Default async_partials == true (single-flight non-blocking)
        let engine = LocalWhisperEngine::with_worker(worker).with_partial_cadence(1600, 1600);
        let (mut coordinator, events) = StreamingVoiceCoordinator::start_with_engine(
            &engine,
            StreamingPipelineConfig {
                session: VoiceSessionConfig {
                    language_hint: Some("zh".into()),
                    vad: Some(VadConfig::default()),
                    ..VoiceSessionConfig::default()
                },
                vad_policy: VadSelectionPolicy::ForceEnergy,
                ..StreamingPipelineConfig::default()
            },
            None,
        )
        .await
        .unwrap();

        // Push 3 chunks rapidly while the single-flight partial (taking >75 ms) is running;
        // push_audio must return promptly without blocking ingestion or queuing O(N^2) passes.
        let started = std::time::Instant::now();
        coordinator
            .push_audio(AudioChunk::pcm_16khz_mono(vec![3000i16; 1600], Some(0)).unwrap())
            .await
            .unwrap();
        coordinator
            .push_audio(AudioChunk::pcm_16khz_mono(vec![3000i16; 1600], Some(100)).unwrap())
            .await
            .unwrap();
        assert!(
            started.elapsed() < Duration::from_millis(75),
            "single-flight async partial blocked audio ingestion ({:?})",
            started.elapsed()
        );

        // Wait for the in-flight partial to complete, then push a fresh chunk to harvest it
        // and launch one more exact-size pass, then finish() immediately without new audio.
        tokio::time::sleep(Duration::from_millis(180)).await;
        coordinator.mark_finishing();
        let final_ev = coordinator.finish().await.unwrap();
        assert!(matches!(final_ev, TranscriptEvent::Final { .. }));
        let _ = events.collect_all().await;

        // Verify finish() did not redundantly re-encode an identical already-decoded buffer:
        // at most 2 encodes total (1 partial + 1 final for the extra chunk, never 3).
        assert!(
            encode_calls.load(Ordering::SeqCst) <= 2,
            "expected <= 2 encode passes (no duplicate finish re-decode), got {}",
            encode_calls.load(Ordering::SeqCst)
        );

        // Exact-buffer reuse case: 1 partial decode followed by finish() with zero new samples
        // must execute exactly 1 encode call total.
        let exact_encodes = Arc::new(AtomicUsize::new(0));
        let exact_encodes_ref = exact_encodes.clone();
        let worker2 = LocalAsrWorker::spawn_with_loader(move || {
            let mut backend = MockWhisperBackend::new(vec![10, 11, WHISPER_DEFAULT_EOT]);
            backend.encode_calls = exact_encodes_ref.clone();
            Ok(WhisperTranscriber::with_backend(
                backend,
                make_test_token_table(),
            ))
        });
        let engine2 = LocalWhisperEngine::with_worker(worker2)
            .with_partial_cadence(1600, 1600)
            .with_blocking_partials(true);
        let mut sess2 = engine2
            .start_session(VoiceSessionConfig {
                language_hint: Some("zh".into()),
                vad: None,
                ..VoiceSessionConfig::default()
            })
            .await
            .unwrap();
        let p = sess2
            .push_audio(AudioChunk::pcm_16khz_mono(vec![3000i16; 1600], Some(0)).unwrap())
            .await
            .unwrap();
        assert_eq!(p.len(), 1);
        let fin2 = sess2.finish().await.unwrap();
        assert_eq!(
            fin2,
            TranscriptEvent::Final {
                text: "你好".into(),
                refined: false,
            }
        );
        assert_eq!(
            exact_encodes.load(Ordering::SeqCst),
            1,
            "finish() must reuse last completed decode when no new samples arrived"
        );
    }

    #[tokio::test]
    async fn local_whisper_caches_auto_detected_language_across_streaming_passes() {
        let recorded_prompts: RecordedDecodePrompts = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded_ref = recorded_prompts.clone();
        let worker = LocalAsrWorker::spawn_with_loader(move || {
            let mut backend = MockWhisperBackend::new(vec![
                10,
                11,
                WHISPER_DEFAULT_EOT,
                10,
                11,
                12,
                WHISPER_DEFAULT_EOT,
                10,
                11,
                12,
                WHISPER_DEFAULT_EOT,
            ]);
            backend.decode_prompts = recorded_ref.clone();
            Ok(WhisperTranscriber::with_backend(
                backend,
                make_test_token_table(),
            ))
        });
        let engine = LocalWhisperEngine::with_worker(worker)
            .with_partial_cadence(1600, 1600)
            .with_blocking_partials(true);
        let mut session = engine
            .start_session(VoiceSessionConfig {
                language_hint: None, // auto-detect on pass 1, cache for passes 2 & 3
                vad: None,
                ..VoiceSessionConfig::default()
            })
            .await
            .unwrap();

        session
            .push_audio(AudioChunk::pcm_16khz_mono(vec![3000i16; 1600], Some(0)).unwrap())
            .await
            .unwrap();
        session
            .push_audio(AudioChunk::pcm_16khz_mono(vec![3000i16; 1600], Some(100)).unwrap())
            .await
            .unwrap();
        session
            .push_audio(AudioChunk::pcm_16khz_mono(vec![3000i16; 800], Some(200)).unwrap())
            .await
            .unwrap();
        let fin = session.finish().await.unwrap();
        assert_eq!(
            fin,
            TranscriptEvent::Final {
                text: "你好 Rust".into(),
                refined: false,
            }
        );

        let sot_probes = recorded_prompts
            .lock()
            .unwrap()
            .iter()
            .filter(|(tokens, offset)| tokens.as_slice() == [WHISPER_DEFAULT_SOT] && *offset == 0)
            .count();
        assert_eq!(
            sot_probes, 1,
            "SOT language detection probe must run only once per session and be cached"
        );
    }

    #[tokio::test]
    async fn local_whisper_with_silero_like_vad_preserves_whispered_speech_below_0004_rms() {
        use crate::dictation::silero_vad::{ActiveVadInfo, VadBackendKind};
        use crate::dictation::vad::{VadDecision, VadDetector};

        struct SensitiveNeuralLikeVad;
        impl VadDetector for SensitiveNeuralLikeVad {
            fn frame_samples(&self) -> usize {
                320
            }
            fn detect(&mut self, samples: &[i16]) -> VadDecision {
                if samples.iter().any(|&s| s.abs() >= 30) {
                    VadDecision {
                        is_speech: true,
                        confidence: 0.92,
                        rms_energy: 0.0015,
                    }
                } else {
                    VadDecision {
                        is_speech: false,
                        confidence: 0.05,
                        rms_energy: 0.0,
                    }
                }
            }
            fn reset(&mut self) {}
        }

        let worker = LocalAsrWorker::spawn_with_loader(|| {
            let backend = MockWhisperBackend::new(vec![10, 11, WHISPER_DEFAULT_EOT]);
            Ok(WhisperTranscriber::with_backend(
                backend,
                make_test_token_table(),
            ))
        });
        let engine = LocalWhisperEngine::with_worker(worker);

        let (mut coordinator, _events) = StreamingVoiceCoordinator::start_with_custom_vad(
            &engine,
            StreamingPipelineConfig {
                session: VoiceSessionConfig {
                    language_hint: Some("zh".into()),
                    vad: Some(VadConfig::default()),
                    ..VoiceSessionConfig::default()
                },
                ..StreamingPipelineConfig::default()
            },
            Box::new(SensitiveNeuralLikeVad),
            ActiveVadInfo {
                backend: VadBackendKind::Custom,
                frame_samples: 320,
                speech_threshold: 0.5,
                fallback_reason: None,
            },
        )
        .await
        .unwrap();

        // Ultra-quiet whispered voice: amplitude 50 -> RMS ~0.0015 (far below old 0.004 gate)
        let whispered = vec![50i16; WHISPER_SAMPLE_RATE];
        coordinator
            .push_audio(AudioChunk::pcm_16khz_mono(whispered, Some(0)).unwrap())
            .await
            .unwrap();
        let fin = coordinator.finish().await.unwrap();
        assert_eq!(
            fin,
            TranscriptEvent::Final {
                text: "你好".into(),
                refined: false,
            }
        );
    }

    #[tokio::test]
    async fn local_whisper_direct_start_session_with_default_vad_config_does_not_drop_audio() {
        let worker = LocalAsrWorker::spawn_with_loader(|| {
            let backend = MockWhisperBackend::new(vec![10, 11, WHISPER_DEFAULT_EOT]);
            Ok(WhisperTranscriber::with_backend(
                backend,
                make_test_token_table(),
            ))
        });
        let engine = LocalWhisperEngine::with_worker(worker);

        // Caller uses default VoiceSessionConfig (vad: Some(..)) directly without attaching
        // an external VAD driver via set_external_vad_attached(): audio beyond pre_roll_samples
        // must still be transcribed rather than silently dropped.
        let mut session = engine
            .start_session(VoiceSessionConfig {
                language_hint: Some("zh".into()),
                ..VoiceSessionConfig::default()
            })
            .await
            .unwrap();

        let speech = vec![1200i16; WHISPER_SAMPLE_RATE];
        session
            .push_audio(AudioChunk::pcm_16khz_mono(speech, Some(0)).unwrap())
            .await
            .unwrap();
        let fin = session.finish().await.unwrap();
        assert_eq!(
            fin,
            TranscriptEvent::Final {
                text: "你好".into(),
                refined: false,
            }
        );
    }

    #[test]
    fn builtin_registry_and_whisper_small_asset_paths_work_independently() {
        let registry = LocalAsrRegistry::builtin();
        let small = registry
            .get(WHISPER_SMALL_INT8_MODEL_ID)
            .expect("whisper-small-int8 registered");
        assert_eq!(small.backend, LocalAsrBackendKind::OnnxWhisper);
        assert_eq!(small.license, WHISPER_SMALL_INT8_LICENSE);
        assert_eq!(small.required_asset_ids.len(), 3);
        assert!(is_onnx_whisper_model_id(WHISPER_BASE_INT8_MODEL_ID));
        assert!(is_onnx_whisper_model_id(WHISPER_SMALL_INT8_MODEL_ID));
        assert!(!is_onnx_whisper_model_id(QWEN3_ASR_0_6B_Q8_MODEL_ID));
        assert_eq!(
            whisper_model_display_label(WHISPER_SMALL_INT8_MODEL_ID),
            "Whisper Small"
        );
        assert_eq!(
            whisper_model_display_label(WHISPER_BASE_INT8_MODEL_ID),
            "Whisper Base"
        );

        let root = tempfile::tempdir().unwrap();
        let manager = VoiceAssetManager::for_local_reads(root.path().to_path_buf());
        let missing_err =
            resolve_whisper_asset_paths_for_model(&manager, WHISPER_SMALL_INT8_MODEL_ID)
                .unwrap_err();
        assert!(
            missing_err.to_string().contains("Download Whisper Small"),
            "expected Whisper Small missing message, got: {missing_err}"
        );
        let unknown_err =
            resolve_whisper_asset_paths_for_model(&manager, "unknown-whisper-model").unwrap_err();
        assert!(matches!(unknown_err, VoiceError::InvalidConfig(_)));

        // Whisper Small 12-layer / 768-dim self-attention cache allocates cleanly.
        let small_cfg = WhisperModelConfig {
            n_mels: WHISPER_N_MELS,
            n_text_layer: 12,
            n_text_ctx: 448,
            n_text_state: 768,
            n_vocab: 51_865,
            ..WhisperModelConfig::default()
        };
        let cache = WhisperSelfCache::zeros(&small_cfg).expect("whisper-small self cache");
        assert_eq!(cache.layers, 12);
        assert_eq!(cache.text_ctx, 448);
        assert_eq!(cache.state_dim, 768);
        assert_eq!(cache.k.len(), 12 * 448 * 768);
        assert_eq!(cache.v.len(), 12 * 448 * 768);
    }

    #[test]
    #[ignore = "requires local ORT_DYLIB_PATH, downloaded Whisper Base INT8 ONNX assets, and MAKA_SMOKE_WAV"]
    fn real_ort_whisper_base_int8_smoke_test() {
        let ort_dylib =
            PathBuf::from(std::env::var("ORT_DYLIB_PATH").expect("ORT_DYLIB_PATH must be set"));
        let dir =
            PathBuf::from(std::env::var("MAKA_WHISPER_DIR").expect("MAKA_WHISPER_DIR must be set"));
        let wav_path =
            PathBuf::from(std::env::var("MAKA_SMOKE_WAV").expect("MAKA_SMOKE_WAV must be set"));
        let paths = WhisperAssetPaths {
            encoder_path: dir.join("base-encoder.int8.onnx"),
            decoder_path: dir.join("base-decoder.int8.onnx"),
            tokens_path: dir.join("base-tokens.txt"),
            ort_dylib_path: ort_dylib,
        };
        let wav = fs::read(&wav_path).expect("read smoke wav");
        let pcm16 = decode_wav_to_16khz_mono_pcm16(&wav).expect("decode smoke wav");
        let mut transcriber =
            WhisperTranscriber::from_paths(&paths).expect("load OrtWhisperBackend");
        let started = std::time::Instant::now();
        let text = transcriber
            .transcribe_pcm16(&pcm16, Some("zh"), &CancellationToken::new())
            .expect("real whisper transcription");
        let elapsed_ms = started.elapsed().as_millis();
        eprintln!("REAL_WHISPER_OUTPUT ({elapsed_ms} ms): {text}");
        assert!(!text.trim().is_empty(), "transcript should be non-empty");
    }

    #[test]
    #[ignore = "requires local ORT_DYLIB_PATH, downloaded Whisper Small INT8 ONNX assets, and MAKA_SMOKE_WAV"]
    fn real_ort_whisper_small_int8_smoke_test() {
        let ort_dylib =
            PathBuf::from(std::env::var("ORT_DYLIB_PATH").expect("ORT_DYLIB_PATH must be set"));
        let dir = PathBuf::from(
            std::env::var("MAKA_WHISPER_SMALL_DIR")
                .or_else(|_| std::env::var("MAKA_WHISPER_DIR"))
                .expect("MAKA_WHISPER_SMALL_DIR or MAKA_WHISPER_DIR must be set"),
        );
        let wav_path =
            PathBuf::from(std::env::var("MAKA_SMOKE_WAV").expect("MAKA_SMOKE_WAV must be set"));
        let lang_hint = std::env::var("MAKA_SMOKE_LANG").ok();
        let paths = WhisperAssetPaths {
            encoder_path: dir.join("small-encoder.int8.onnx"),
            decoder_path: dir.join("small-decoder.int8.onnx"),
            tokens_path: dir.join("small-tokens.txt"),
            ort_dylib_path: ort_dylib,
        };
        let wav = fs::read(&wav_path).expect("read smoke wav");
        let pcm16 = decode_wav_to_16khz_mono_pcm16(&wav).expect("decode smoke wav");

        let load_started = std::time::Instant::now();
        let mut transcriber =
            WhisperTranscriber::from_paths(&paths).expect("load OrtWhisperBackend (Small)");
        let load_ms = load_started.elapsed().as_millis();

        assert_eq!(transcriber.backend.config().n_text_layer, 12);
        assert_eq!(transcriber.backend.config().n_text_state, 768);
        assert_eq!(transcriber.backend.config().n_mels, 80);

        let cold_infer_started = std::time::Instant::now();
        let cold_text = transcriber
            .transcribe_pcm16(&pcm16, lang_hint.as_deref(), &CancellationToken::new())
            .expect("real whisper small cold transcription");
        let cold_infer_ms = cold_infer_started.elapsed().as_millis();

        let warm_infer_started = std::time::Instant::now();
        let warm_text = transcriber
            .transcribe_pcm16(&pcm16, lang_hint.as_deref(), &CancellationToken::new())
            .expect("real whisper small warm transcription");
        let warm_infer_ms = warm_infer_started.elapsed().as_millis();

        eprintln!(
            "REAL_WHISPER_SMALL_SMOKE: load={load_ms}ms, cold_infer={cold_infer_ms}ms, warm_infer={warm_infer_ms}ms, text={cold_text}"
        );
        assert!(
            !cold_text.trim().is_empty(),
            "transcript should be non-empty"
        );
        assert_eq!(
            cold_text, warm_text,
            "deterministic greedy decode must match on warm pass"
        );
    }
}
