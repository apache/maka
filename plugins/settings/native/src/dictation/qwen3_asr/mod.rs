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

//! On-device Apple Silicon Metal GPU high-quality ASR engine (`Candle + Qwen3-ASR-0.6B Q8_0`).
//!
//! Architectural boundaries:
//! - Implements the PR 1 `VoiceEngine` / `VoiceSession` contract with
//!   `VoiceBackendTier::QualityGpu` and native incremental streaming support
//! - All Metal inference, Mel extraction, and lazy `model.safetensors -> q8_0.gguf`
//!   quantization run strictly on a dedicated single-owner off-executor blocking worker
//!   (`Qwen3AsrWorker`), never blocking Tokio worker threads
//! - Zero bundled weights (all Apache-2.0 official `Qwen/Qwen3-ASR-0.6B` files managed on
//!   demand with SHA-256 verification via `VoiceAssetManager`)
//! - Strict cross-platform isolation: Candle Metal crates are compiled only on
//!   `aarch64-apple-darwin`; other platforms compile with zero Candle dependencies and
//!   report an explicit `local_metal_unsupported` readiness status.

pub mod mel;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(crate) mod metal_model;
pub mod tokenizer;

use super::assets::{
    AssetInstallStatus, QWEN3_ASR_0_6B_CONFIG_ASSET_ID, QWEN3_ASR_0_6B_MERGES_ASSET_ID,
    QWEN3_ASR_0_6B_Q8_GGUF_RELATIVE_PATH, QWEN3_ASR_0_6B_Q8_MODEL_ID,
    QWEN3_ASR_0_6B_VOCAB_ASSET_ID, QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID, QWEN3_ASR_0_6B_WEIGHTS_SHA256,
    VoiceAssetManager,
};
use super::local_asr::{
    MAX_LOCAL_ASR_SESSION_DURATION_MS, MAX_LOCAL_ASR_SESSION_SAMPLES,
    decode_wav_to_16khz_mono_pcm16,
};
use super::streaming::{
    AudioChunk, PCM16_BYTES_PER_SAMPLE, TranscriptEvent, UtteranceRangeMs, VOICE_SAMPLE_RATE_HZ,
    VoiceBackendTier, VoiceEngine, VoiceEngineCapabilities, VoiceError, VoiceSession,
    VoiceSessionConfig, VoiceSessionState, VoiceSessionStateMachine,
};
use futures_util::future::BoxFuture;
use serde::Deserialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

const WORKER_QUEUE_CAPACITY: usize = 32;

#[derive(Debug, Clone, Deserialize)]
pub struct Qwen3AsrConfig {
    pub thinker_config: ThinkerConfig,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ThinkerConfig {
    pub audio_config: AudioEncoderConfig,
    pub text_config: TextDecoderConfig,
    #[serde(default = "default_audio_token_id")]
    pub audio_token_id: i64,
    #[serde(default = "default_audio_start_token_id")]
    pub audio_start_token_id: i64,
    #[serde(default = "default_audio_end_token_id")]
    pub audio_end_token_id: i64,
}

fn default_audio_token_id() -> i64 {
    151_676
}
fn default_audio_start_token_id() -> i64 {
    151_669
}
fn default_audio_end_token_id() -> i64 {
    151_670
}

#[derive(Debug, Clone, Deserialize)]
pub struct AudioEncoderConfig {
    #[serde(default = "default_d_model")]
    pub d_model: usize,
    #[serde(default = "default_encoder_layers")]
    pub encoder_layers: usize,
    #[serde(default = "default_encoder_attention_heads")]
    pub encoder_attention_heads: usize,
    #[serde(default = "default_encoder_ffn_dim")]
    pub encoder_ffn_dim: usize,
    #[serde(default = "default_num_mel_bins")]
    pub num_mel_bins: usize,
    #[serde(default = "default_max_source_positions")]
    pub max_source_positions: usize,
    #[serde(default = "default_n_window")]
    pub n_window: usize,
    #[serde(default = "default_n_window_infer")]
    pub n_window_infer: usize,
    #[serde(default = "default_conv_chunksize")]
    pub conv_chunksize: usize,
    #[serde(default = "default_output_dim")]
    pub output_dim: usize,
}

fn default_d_model() -> usize {
    896
}
fn default_encoder_layers() -> usize {
    18
}
fn default_encoder_attention_heads() -> usize {
    14
}
fn default_encoder_ffn_dim() -> usize {
    3584
}
fn default_num_mel_bins() -> usize {
    128
}
fn default_max_source_positions() -> usize {
    1500
}
fn default_n_window() -> usize {
    50
}
fn default_n_window_infer() -> usize {
    800
}
fn default_conv_chunksize() -> usize {
    500
}
fn default_output_dim() -> usize {
    1024
}

#[derive(Debug, Clone, Deserialize)]
pub struct TextDecoderConfig {
    #[serde(default = "default_vocab_size")]
    pub vocab_size: usize,
    #[serde(default = "default_hidden_size")]
    pub hidden_size: usize,
    #[serde(default = "default_intermediate_size")]
    pub intermediate_size: usize,
    #[serde(default = "default_num_hidden_layers")]
    pub num_hidden_layers: usize,
    #[serde(default = "default_num_attention_heads")]
    pub num_attention_heads: usize,
    #[serde(default = "default_num_key_value_heads")]
    pub num_key_value_heads: usize,
    #[serde(default = "default_head_dim")]
    pub head_dim: usize,
    #[serde(default = "default_rms_norm_eps")]
    pub rms_norm_eps: f64,
    #[serde(default = "default_rope_theta")]
    pub rope_theta: f64,
    pub rope_scaling: Option<RopeScaling>,
}

fn default_vocab_size() -> usize {
    151_936
}
fn default_hidden_size() -> usize {
    1024
}
fn default_intermediate_size() -> usize {
    3072
}
fn default_num_hidden_layers() -> usize {
    28
}
fn default_num_attention_heads() -> usize {
    16
}
fn default_num_key_value_heads() -> usize {
    8
}
fn default_head_dim() -> usize {
    128
}
fn default_rms_norm_eps() -> f64 {
    1e-6
}
fn default_rope_theta() -> f64 {
    1_000_000.0
}

#[derive(Debug, Clone, Deserialize)]
pub struct RopeScaling {
    #[serde(default)]
    pub rope_type: String,
    #[serde(default = "default_mrope_section")]
    pub mrope_section: Vec<usize>,
    #[serde(default)]
    pub interleaved: bool,
    #[serde(default)]
    pub mrope_interleaved: bool,
}

fn default_mrope_section() -> Vec<usize> {
    vec![24, 20, 20]
}

impl Qwen3AsrConfig {
    pub fn from_file(path: &Path) -> Result<Self, VoiceError> {
        let content = fs::read_to_string(path).map_err(|err| {
            VoiceError::Backend(format!(
                "Failed reading Qwen3-ASR config '{}': {err}",
                path.display()
            ))
        })?;
        serde_json::from_str(&content)
            .map_err(|err| VoiceError::Backend(format!("Invalid Qwen3-ASR config.json: {err}")))
    }
}

impl TextDecoderConfig {
    pub fn mrope_section(&self) -> Vec<usize> {
        self.rope_scaling
            .as_ref()
            .map(|rs| rs.mrope_section.clone())
            .unwrap_or_else(default_mrope_section)
    }

    pub fn mrope_interleaved(&self) -> bool {
        self.rope_scaling
            .as_ref()
            .map(|rs| rs.mrope_interleaved || rs.interleaved)
            .unwrap_or(true)
    }
}

/// Probe whether this host supports Candle Qwen3-ASR Metal GPU acceleration.
pub fn probe_qwen3_metal_support() -> Result<(), String> {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        use std::sync::OnceLock;
        static PROBE: OnceLock<Result<(), String>> = OnceLock::new();
        PROBE.get_or_init(metal_model::probe_metal_device).clone()
    }
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    {
        Err("Qwen3-ASR Metal requires Apple Silicon (macOS arm64)".into())
    }
}

/// Returns `true` when running on Apple Silicon with an available Metal GPU device.
pub fn is_qwen3_metal_supported() -> bool {
    probe_qwen3_metal_support().is_ok()
}

/// Verified filesystem paths required to initialize the Qwen3-ASR Metal backend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Qwen3AsrAssetPaths {
    pub config_path: PathBuf,
    pub vocab_path: PathBuf,
    pub merges_path: PathBuf,
    pub safetensors_path: Option<PathBuf>,
    pub q8_gguf_path: PathBuf,
    pub source_weights_sha256: Option<String>,
}

/// Resolve the sibling derived Q8_0 GGUF cache path inside a `VoiceAssetManager` root.
pub fn qwen3_derived_gguf_path(assets: &VoiceAssetManager) -> PathBuf {
    assets.root_dir().join(QWEN3_ASR_0_6B_Q8_GGUF_RELATIVE_PATH)
}

/// Remove stale temporary quantization files (e.g. `.qwen3-asr-0.6b-q8_0.gguf.tmp.*`)
/// adjacent to `gguf_path`, returning total bytes reclaimed.
pub fn cleanup_stale_qwen3_gguf_temps(gguf_path: &Path) -> u64 {
    let Some(parent) = gguf_path.parent() else {
        return 0;
    };
    let file_name = gguf_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("qwen3-asr-0.6b-q8_0.gguf");
    let prefix = format!(".{file_name}.tmp.");
    let Ok(entries) = fs::read_dir(parent) else {
        return 0;
    };
    let mut reclaimed = 0u64;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.starts_with(&prefix) {
            continue;
        }
        let path = entry.path();
        if let Ok(meta) = fs::symlink_metadata(&path)
            && !meta.file_type().is_symlink()
            && meta.is_file()
            && fs::remove_file(&path).is_ok()
        {
            reclaimed = reclaimed.saturating_add(meta.len());
        }
    }
    reclaimed
}

fn is_cjk_char(c: char) -> bool {
    matches!(
        c as u32,
        0x1100..=0x11FF
            | 0x3000..=0x303F
            | 0x3040..=0x309F
            | 0x30A0..=0x30FF
            | 0x3130..=0x318F
            | 0x31F0..=0x31FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0xFF00..=0xFFEF
    )
}

/// Join consecutive ASR transcript segments without inserting extraneous spaces across
/// CJK boundaries while preserving spaces between Latin/English words.
pub(crate) fn join_transcript_segments<S: AsRef<str>>(segments: &[S]) -> String {
    let mut out = String::new();
    for raw in segments {
        let trimmed = raw.as_ref().trim();
        if trimmed.is_empty() {
            continue;
        }
        if let (Some(last), Some(first)) = (out.chars().next_back(), trimmed.chars().next()) {
            let need_space = !(last.is_whitespace()
                || first.is_whitespace()
                || is_cjk_char(last)
                || is_cjk_char(first)
                || matches!(first, '.' | ',' | '!' | '?' | ';' | ':' | ')' | ']'));
            if need_space {
                out.push(' ');
            }
        }
        out.push_str(trimmed);
    }
    out
}

/// Resolve all verified Qwen3-ASR asset paths from `VoiceAssetManager`.
pub fn resolve_qwen3_asset_paths(
    assets: &VoiceAssetManager,
) -> Result<Qwen3AsrAssetPaths, VoiceError> {
    let resolve_one = |asset_id: &str| -> Result<PathBuf, VoiceError> {
        match assets.status(asset_id, true) {
            Ok(AssetInstallStatus::Installed {
                path,
                verified: true,
                ..
            }) => Ok(path),
            Ok(AssetInstallStatus::Installed {
                verified: false, ..
            })
            | Ok(AssetInstallStatus::Corrupted { .. }) => Err(VoiceError::Backend(format!(
                "Local voice asset '{asset_id}' failed integrity verification; reinstall Qwen3-ASR in Dictation settings"
            ))),
            Ok(AssetInstallStatus::NotInstalled) => Err(VoiceError::Backend(format!(
                "Local voice asset '{asset_id}' is not installed; download Qwen3-ASR in Dictation settings"
            ))),
            Err(err) => Err(VoiceError::Backend(format!(
                "Failed inspecting local voice asset '{asset_id}': {err}"
            ))),
        }
    };

    let config_path = resolve_one(QWEN3_ASR_0_6B_CONFIG_ASSET_ID)?;
    let vocab_path = resolve_one(QWEN3_ASR_0_6B_VOCAB_ASSET_ID)?;
    let merges_path = resolve_one(QWEN3_ASR_0_6B_MERGES_ASSET_ID)?;
    let safetensors_path = resolve_one(QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID)?;
    let q8_gguf_path = qwen3_derived_gguf_path(assets);

    Ok(Qwen3AsrAssetPaths {
        config_path,
        vocab_path,
        merges_path,
        safetensors_path: Some(safetensors_path),
        q8_gguf_path,
        source_weights_sha256: Some(QWEN3_ASR_0_6B_WEIGHTS_SHA256.to_owned()),
    })
}

/// Low-level synchronous backend executed strictly inside `Qwen3AsrWorker`'s blocking thread.
pub trait Qwen3InferenceBackend: Send {
    fn open_session(&mut self, session_id: u64, language_hint: Option<String>);

    fn feed_session(
        &mut self,
        session_id: u64,
        samples_pcm16: &[i16],
        cancel: &CancellationToken,
    ) -> Result<Option<String>, VoiceError>;

    fn flush_session_endpoint(
        &mut self,
        session_id: u64,
        cancel: &CancellationToken,
    ) -> Result<Option<String>, VoiceError>;

    fn finish_session(
        &mut self,
        session_id: u64,
        cancel: &CancellationToken,
    ) -> Result<String, VoiceError>;

    fn close_session(&mut self, session_id: u64);

    fn transcribe_pcm16(
        &mut self,
        samples_pcm16: &[i16],
        language_hint: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<String, VoiceError>;
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
use std::collections::HashMap;

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
struct MetalQwen3Backend {
    model: metal_model::Qwen3MetalModel,
    sessions: HashMap<u64, metal_model::Qwen3StreamingState>,
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
impl MetalQwen3Backend {
    fn load(paths: &Qwen3AsrAssetPaths, cancel: &CancellationToken) -> Result<Self, VoiceError> {
        let model = metal_model::Qwen3MetalModel::load(paths, cancel)?;
        Ok(Self {
            model,
            sessions: HashMap::new(),
        })
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
impl Qwen3InferenceBackend for MetalQwen3Backend {
    fn open_session(&mut self, session_id: u64, language_hint: Option<String>) {
        let normalized = language_hint
            .as_deref()
            .and_then(tokenizer::normalize_qwen3_language_hint);
        let options = metal_model::Qwen3StreamingOptions {
            language: normalized,
            ..Default::default()
        };
        self.sessions
            .insert(session_id, metal_model::Qwen3StreamingState::new(options));
    }

    fn feed_session(
        &mut self,
        session_id: u64,
        samples_pcm16: &[i16],
        cancel: &CancellationToken,
    ) -> Result<Option<String>, VoiceError> {
        let Some(state) = self.sessions.get_mut(&session_id) else {
            return Err(VoiceError::InvalidState(
                "Qwen3-ASR streaming session is not open".into(),
            ));
        };
        let floats: Vec<f32> = samples_pcm16
            .iter()
            .map(|&s| f32::from(s) / 32768.0)
            .collect();
        self.model.feed_streaming(state, &floats, cancel)
    }

    fn flush_session_endpoint(
        &mut self,
        session_id: u64,
        cancel: &CancellationToken,
    ) -> Result<Option<String>, VoiceError> {
        let Some(state) = self.sessions.get_mut(&session_id) else {
            return Err(VoiceError::InvalidState(
                "Qwen3-ASR streaming session is not open".into(),
            ));
        };
        if !state.has_audio() {
            return Ok(None);
        }
        let text = self.model.finish_streaming(state, cancel)?;
        state.reset_utterance();
        if text.is_empty() {
            Ok(None)
        } else {
            Ok(Some(text))
        }
    }

    fn finish_session(
        &mut self,
        session_id: u64,
        cancel: &CancellationToken,
    ) -> Result<String, VoiceError> {
        let Some(mut state) = self.sessions.remove(&session_id) else {
            return Err(VoiceError::InvalidState(
                "Qwen3-ASR streaming session is not open".into(),
            ));
        };
        if !state.has_audio() {
            return Ok(String::new());
        }
        self.model.finish_streaming(&mut state, cancel)
    }

    fn close_session(&mut self, session_id: u64) {
        self.sessions.remove(&session_id);
    }

    fn transcribe_pcm16(
        &mut self,
        samples_pcm16: &[i16],
        language_hint: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<String, VoiceError> {
        self.model
            .transcribe_pcm16(samples_pcm16, language_hint, cancel)
    }
}

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
struct UnsupportedMetalBackend;

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
impl Qwen3InferenceBackend for UnsupportedMetalBackend {
    fn open_session(&mut self, _session_id: u64, _language_hint: Option<String>) {}

    fn feed_session(
        &mut self,
        _session_id: u64,
        _samples_pcm16: &[i16],
        _cancel: &CancellationToken,
    ) -> Result<Option<String>, VoiceError> {
        Err(VoiceError::Backend(
            "Qwen3-ASR Metal requires Apple Silicon (macOS arm64)".into(),
        ))
    }

    fn flush_session_endpoint(
        &mut self,
        _session_id: u64,
        _cancel: &CancellationToken,
    ) -> Result<Option<String>, VoiceError> {
        Err(VoiceError::Backend(
            "Qwen3-ASR Metal requires Apple Silicon (macOS arm64)".into(),
        ))
    }

    fn finish_session(
        &mut self,
        _session_id: u64,
        _cancel: &CancellationToken,
    ) -> Result<String, VoiceError> {
        Err(VoiceError::Backend(
            "Qwen3-ASR Metal requires Apple Silicon (macOS arm64)".into(),
        ))
    }

    fn close_session(&mut self, _session_id: u64) {}

    fn transcribe_pcm16(
        &mut self,
        _samples_pcm16: &[i16],
        _language_hint: Option<&str>,
        _cancel: &CancellationToken,
    ) -> Result<String, VoiceError> {
        Err(VoiceError::Backend(
            "Qwen3-ASR Metal requires Apple Silicon (macOS arm64)".into(),
        ))
    }
}

enum WorkerCommand {
    OpenSession {
        session_id: u64,
        language_hint: Option<String>,
        cancel: CancellationToken,
        reply: oneshot::Sender<Result<(), VoiceError>>,
    },
    FeedSession {
        session_id: u64,
        samples: Vec<i16>,
        cancel: CancellationToken,
        reply: oneshot::Sender<Result<Option<String>, VoiceError>>,
    },
    FlushEndpoint {
        session_id: u64,
        cancel: CancellationToken,
        reply: oneshot::Sender<Result<Option<String>, VoiceError>>,
    },
    FinishSession {
        session_id: u64,
        cancel: CancellationToken,
        reply: oneshot::Sender<Result<String, VoiceError>>,
    },
    DrainCloses,
    TranscribeBatch {
        samples: Vec<i16>,
        language_hint: Option<String>,
        cancel: CancellationToken,
        reply: oneshot::Sender<Result<String, VoiceError>>,
    },
}

/// Dedicated single-owner off-executor blocking inference worker for Qwen3-ASR Metal.
#[derive(Clone)]
pub struct Qwen3AsrWorker {
    tx: mpsc::Sender<WorkerCommand>,
    pending_closes: Arc<Mutex<Vec<u64>>>,
    next_session_id: Arc<AtomicU64>,
}

impl Qwen3AsrWorker {
    pub fn from_asset_manager(assets: VoiceAssetManager) -> Self {
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            Self::spawn_with_loader(move |cancel| {
                let paths = resolve_qwen3_asset_paths(&assets)?;
                MetalQwen3Backend::load(&paths, cancel)
            })
        }
        #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
        {
            let _ = assets;
            Self::spawn_with_loader(|_cancel| -> Result<UnsupportedMetalBackend, VoiceError> {
                Err(VoiceError::Backend(
                    "Qwen3-ASR Metal requires Apple Silicon (macOS arm64)".into(),
                ))
            })
        }
    }

    pub fn from_paths(paths: Qwen3AsrAssetPaths) -> Self {
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            Self::spawn_with_loader(move |cancel| MetalQwen3Backend::load(&paths, cancel))
        }
        #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
        {
            let _ = paths;
            Self::spawn_with_loader(|_cancel| -> Result<UnsupportedMetalBackend, VoiceError> {
                Err(VoiceError::Backend(
                    "Qwen3-ASR Metal requires Apple Silicon (macOS arm64)".into(),
                ))
            })
        }
    }

    pub fn spawn_with_loader<B, F>(mut loader: F) -> Self
    where
        B: Qwen3InferenceBackend + 'static,
        F: FnMut(&CancellationToken) -> Result<B, VoiceError> + Send + 'static,
    {
        let (tx, mut rx) = mpsc::channel::<WorkerCommand>(WORKER_QUEUE_CAPACITY);
        let pending_closes = Arc::new(Mutex::new(Vec::<u64>::new()));
        let worker_closes = pending_closes.clone();
        tokio::task::spawn_blocking(move || {
            let mut cached: Option<B> = None;

            fn ensure_loaded<'a, B, F>(
                cached: &'a mut Option<B>,
                loader: &mut F,
                cancel: &CancellationToken,
            ) -> Result<&'a mut B, VoiceError>
            where
                F: FnMut(&CancellationToken) -> Result<B, VoiceError>,
            {
                if cached.is_none() {
                    let loaded = loader(cancel)?;
                    *cached = Some(loaded);
                }
                Ok(cached.as_mut().expect("backend initialized"))
            }

            fn drain_pending_closes<B: Qwen3InferenceBackend>(
                pending: &Mutex<Vec<u64>>,
                cached: &mut Option<B>,
            ) {
                let ids: Vec<u64> = {
                    let mut guard = pending
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if guard.is_empty() {
                        return;
                    }
                    std::mem::take(&mut *guard)
                };
                if let Some(backend) = cached.as_mut() {
                    for session_id in ids {
                        backend.close_session(session_id);
                    }
                }
            }

            while let Some(cmd) = rx.blocking_recv() {
                drain_pending_closes(&worker_closes, &mut cached);
                match cmd {
                    WorkerCommand::OpenSession {
                        session_id,
                        language_hint,
                        cancel,
                        reply,
                    } => {
                        if cancel.is_cancelled() {
                            let _ = reply.send(Err(VoiceError::SessionCancelled));
                        } else {
                            let res =
                                ensure_loaded(&mut cached, &mut loader, &cancel).map(|backend| {
                                    backend.open_session(session_id, language_hint);
                                });
                            let _ = reply.send(res);
                        }
                    }
                    WorkerCommand::FeedSession {
                        session_id,
                        samples,
                        cancel,
                        reply,
                    } => {
                        if cancel.is_cancelled() {
                            let _ = reply.send(Err(VoiceError::SessionCancelled));
                        } else {
                            let res = ensure_loaded(&mut cached, &mut loader, &cancel).and_then(
                                |backend| backend.feed_session(session_id, &samples, &cancel),
                            );
                            let _ = reply.send(res);
                        }
                    }
                    WorkerCommand::FlushEndpoint {
                        session_id,
                        cancel,
                        reply,
                    } => {
                        if cancel.is_cancelled() {
                            let _ = reply.send(Err(VoiceError::SessionCancelled));
                        } else {
                            let res = ensure_loaded(&mut cached, &mut loader, &cancel).and_then(
                                |backend| backend.flush_session_endpoint(session_id, &cancel),
                            );
                            let _ = reply.send(res);
                        }
                    }
                    WorkerCommand::FinishSession {
                        session_id,
                        cancel,
                        reply,
                    } => {
                        if cancel.is_cancelled() {
                            if let Some(backend) = cached.as_mut() {
                                backend.close_session(session_id);
                            }
                            let _ = reply.send(Err(VoiceError::SessionCancelled));
                        } else {
                            let res = ensure_loaded(&mut cached, &mut loader, &cancel)
                                .and_then(|backend| backend.finish_session(session_id, &cancel));
                            let _ = reply.send(res);
                        }
                    }
                    WorkerCommand::DrainCloses => {}
                    WorkerCommand::TranscribeBatch {
                        samples,
                        language_hint,
                        cancel,
                        reply,
                    } => {
                        if cancel.is_cancelled() {
                            let _ = reply.send(Err(VoiceError::SessionCancelled));
                        } else {
                            let res = ensure_loaded(&mut cached, &mut loader, &cancel).and_then(
                                |backend| {
                                    backend.transcribe_pcm16(
                                        &samples,
                                        language_hint.as_deref(),
                                        &cancel,
                                    )
                                },
                            );
                            let _ = reply.send(res);
                        }
                    }
                }
                drain_pending_closes(&worker_closes, &mut cached);
            }
        });
        Self {
            tx,
            pending_closes,
            next_session_id: Arc::new(AtomicU64::new(1)),
        }
    }

    pub fn is_worker_alive(&self) -> bool {
        !self.tx.is_closed()
    }

    fn enqueue_close(&self, session_id: u64) {
        {
            let mut guard = self
                .pending_closes
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.push(session_id);
        }
        // Best-effort wakeup if the worker is idle; if the bounded queue is full,
        // queued commands guarantee the worker will drain pending closes next.
        let _ = self.tx.try_send(WorkerCommand::DrainCloses);
    }

    fn alloc_session_id(&self) -> u64 {
        self.next_session_id.fetch_add(1, Ordering::Relaxed)
    }

    async fn send_command<T>(
        &self,
        cmd: WorkerCommand,
        reply_rx: oneshot::Receiver<Result<T, VoiceError>>,
        cancel: &CancellationToken,
    ) -> Result<T, VoiceError> {
        if cancel.is_cancelled() {
            return Err(VoiceError::SessionCancelled);
        }
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(VoiceError::SessionCancelled),
            sent = self.tx.send(cmd) => {
                sent.map_err(|_| {
                    VoiceError::Backend("Qwen3-ASR worker thread disconnected unexpectedly".into())
                })?;
            }
        }
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(VoiceError::SessionCancelled),
            reply = reply_rx => reply.map_err(|_| {
                VoiceError::Backend("Qwen3-ASR worker panicked or terminated before replying".into())
            })?,
        }
    }

    pub async fn transcribe_pcm16(
        &self,
        samples: Vec<i16>,
        language_hint: Option<String>,
        cancel: CancellationToken,
    ) -> Result<String, VoiceError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.send_command(
            WorkerCommand::TranscribeBatch {
                samples,
                language_hint,
                cancel: cancel.clone(),
                reply: reply_tx,
            },
            reply_rx,
            &cancel,
        )
        .await
    }
}

/// `VoiceEngine` implementation for on-device `Candle + Qwen3-ASR-0.6B Q8_0` Metal GPU tier.
#[derive(Clone)]
pub struct Qwen3AsrEngine {
    model_id: String,
    worker: Qwen3AsrWorker,
}

impl Qwen3AsrEngine {
    pub fn from_asset_manager(assets: VoiceAssetManager) -> Self {
        Self {
            model_id: QWEN3_ASR_0_6B_Q8_MODEL_ID.into(),
            worker: Qwen3AsrWorker::from_asset_manager(assets),
        }
    }

    pub fn from_paths(paths: Qwen3AsrAssetPaths) -> Self {
        Self {
            model_id: QWEN3_ASR_0_6B_Q8_MODEL_ID.into(),
            worker: Qwen3AsrWorker::from_paths(paths),
        }
    }

    pub fn with_worker(worker: Qwen3AsrWorker) -> Self {
        Self {
            model_id: QWEN3_ASR_0_6B_Q8_MODEL_ID.into(),
            worker,
        }
    }

    pub fn model_id(&self) -> &str {
        &self.model_id
    }

    /// Returns `false` if the underlying blocking inference worker thread has exited.
    pub fn is_healthy(&self) -> bool {
        self.worker.is_worker_alive()
    }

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

impl VoiceEngine for Qwen3AsrEngine {
    fn engine_id(&self) -> &str {
        &self.model_id
    }

    fn capabilities(&self) -> VoiceEngineCapabilities {
        VoiceEngineCapabilities {
            tier: VoiceBackendTier::QualityGpu,
            streaming: true,
            built_in_vad: false,
            second_pass_refinement: true,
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
        Box::pin(async move {
            config.validate()?;
            let max_bytes = config.max_audio_bytes.min(caps.max_audio_bytes);
            let max_duration_ms = config.max_duration_ms.min(caps.max_duration_ms);
            let lifecycle =
                VoiceSessionStateMachine::new(config.format, max_bytes, max_duration_ms)?;
            let session_id = worker.alloc_session_id();
            let cancel = CancellationToken::new();
            let (reply_tx, reply_rx) = oneshot::channel();
            worker
                .send_command(
                    WorkerCommand::OpenSession {
                        session_id,
                        language_hint: config.language_hint,
                        cancel: cancel.clone(),
                        reply: reply_tx,
                    },
                    reply_rx,
                    &cancel,
                )
                .await?;
            Ok(Box::new(Qwen3AsrSession {
                worker,
                session_id,
                lifecycle,
                cancel,
                committed_segments: Vec::new(),
                has_unflushed_audio: false,
                utterance_start_samples: 0,
                total_samples: 0,
                latest_partial: None,
                closed_on_worker: false,
            }) as Box<dyn VoiceSession>)
        })
    }
}

struct Qwen3AsrSession {
    worker: Qwen3AsrWorker,
    session_id: u64,
    lifecycle: VoiceSessionStateMachine,
    cancel: CancellationToken,
    committed_segments: Vec<String>,
    has_unflushed_audio: bool,
    utterance_start_samples: usize,
    total_samples: usize,
    latest_partial: Option<TranscriptEvent>,
    closed_on_worker: bool,
}

impl Qwen3AsrSession {
    fn compose_text(&self, active_text: &str) -> String {
        let mut parts: Vec<&str> = self.committed_segments.iter().map(String::as_str).collect();
        let trimmed = active_text.trim();
        if !trimmed.is_empty() {
            parts.push(trimmed);
        }
        join_transcript_segments(&parts)
    }

    fn close_worker_session(&mut self) {
        if !self.closed_on_worker {
            self.closed_on_worker = true;
            self.worker.enqueue_close(self.session_id);
        }
    }
}

impl Drop for Qwen3AsrSession {
    fn drop(&mut self) {
        let _ = self.cancel();
    }
}

impl VoiceSession for Qwen3AsrSession {
    fn state(&self) -> VoiceSessionState {
        self.lifecycle.state()
    }

    fn push_audio(
        &mut self,
        chunk: AudioChunk,
    ) -> BoxFuture<'_, Result<Vec<TranscriptEvent>, VoiceError>> {
        Box::pin(async move {
            if !self.lifecycle.accept_chunk(&chunk)? {
                return Ok(Vec::new());
            }
            self.has_unflushed_audio = true;
            self.total_samples = self.total_samples.saturating_add(chunk.samples().len());
            let (reply_tx, reply_rx) = oneshot::channel();
            let partial = self
                .worker
                .send_command(
                    WorkerCommand::FeedSession {
                        session_id: self.session_id,
                        samples: chunk.samples().to_vec(),
                        cancel: self.cancel.clone(),
                        reply: reply_tx,
                    },
                    reply_rx,
                    &self.cancel,
                )
                .await?;
            let Some(active_text) = partial else {
                return Ok(Vec::new());
            };
            let stable_prefix = join_transcript_segments(&self.committed_segments);
            let unstable_tail = active_text.trim().to_owned();
            if stable_prefix.is_empty() && unstable_tail.is_empty() {
                return Ok(Vec::new());
            }
            let event = self.lifecycle.emit_partial(stable_prefix, unstable_tail)?;
            self.latest_partial = Some(event.clone());
            Ok(vec![event])
        })
    }

    fn latest_partial(&self) -> Option<TranscriptEvent> {
        self.latest_partial.clone()
    }

    fn flush_endpoint(&mut self) -> BoxFuture<'_, Result<Option<TranscriptEvent>, VoiceError>> {
        Box::pin(async move {
            self.lifecycle.ensure_active()?;
            if !self.has_unflushed_audio {
                return Ok(None);
            }
            let (reply_tx, reply_rx) = oneshot::channel();
            let flushed = self
                .worker
                .send_command(
                    WorkerCommand::FlushEndpoint {
                        session_id: self.session_id,
                        cancel: self.cancel.clone(),
                        reply: reply_tx,
                    },
                    reply_rx,
                    &self.cancel,
                )
                .await?;
            self.has_unflushed_audio = false;
            let start_ms =
                ((self.utterance_start_samples as u64) * 1000) / u64::from(VOICE_SAMPLE_RATE_HZ);
            let end_ms = ((self.total_samples as u64) * 1000) / u64::from(VOICE_SAMPLE_RATE_HZ);
            self.utterance_start_samples = self.total_samples;
            if let Some(segment) = flushed {
                let trimmed = segment.trim();
                if !trimmed.is_empty() {
                    self.committed_segments.push(trimmed.to_owned());
                    let event = self.lifecycle.emit_endpoint(
                        trimmed.to_owned(),
                        true,
                        UtteranceRangeMs { start_ms, end_ms },
                    )?;
                    self.latest_partial = Some(event.clone());
                    return Ok(Some(event));
                }
            }
            Ok(None)
        })
    }

    fn finish(&mut self) -> BoxFuture<'_, Result<TranscriptEvent, VoiceError>> {
        Box::pin(async move {
            self.lifecycle.begin_finish()?;
            if !self.has_unflushed_audio && self.committed_segments.is_empty() {
                self.close_worker_session();
                self.lifecycle.fail_finish();
                return Err(VoiceError::EmptyAudio);
            }
            let (reply_tx, reply_rx) = oneshot::channel();
            let tail_res = self
                .worker
                .send_command(
                    WorkerCommand::FinishSession {
                        session_id: self.session_id,
                        cancel: self.cancel.clone(),
                        reply: reply_tx,
                    },
                    reply_rx,
                    &self.cancel,
                )
                .await;
            self.closed_on_worker = true;
            match tail_res {
                Ok(tail) => {
                    let text = self.compose_text(&tail);
                    self.committed_segments.clear();
                    self.has_unflushed_audio = false;
                    self.lifecycle.complete_finish(text, true)
                }
                Err(VoiceError::SessionCancelled) => {
                    let _ = self.lifecycle.cancel();
                    Err(VoiceError::SessionCancelled)
                }
                Err(err) => {
                    self.lifecycle.fail_finish();
                    Err(err)
                }
            }
        })
    }

    fn cancel(&mut self) -> Option<TranscriptEvent> {
        self.cancel.cancel();
        self.close_worker_session();
        self.committed_segments.clear();
        self.has_unflushed_audio = false;
        self.latest_partial = None;
        self.lifecycle.cancel()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dictation::streaming::VOICE_SAMPLE_RATE_HZ;
    use std::collections::HashMap;

    struct ScriptedQwen3Backend {
        chunks_per_partial: usize,
        buffered: HashMap<u64, usize>,
        closed: Arc<Mutex<Vec<u64>>>,
    }

    impl ScriptedQwen3Backend {
        fn new(closed: Arc<Mutex<Vec<u64>>>) -> Self {
            Self {
                chunks_per_partial: 2,
                buffered: HashMap::new(),
                closed,
            }
        }
    }

    impl Qwen3InferenceBackend for ScriptedQwen3Backend {
        fn open_session(&mut self, session_id: u64, _language_hint: Option<String>) {
            self.buffered.insert(session_id, 0);
        }

        fn feed_session(
            &mut self,
            session_id: u64,
            samples_pcm16: &[i16],
            _cancel: &CancellationToken,
        ) -> Result<Option<String>, VoiceError> {
            let count = self.buffered.entry(session_id).or_insert(0);
            *count += samples_pcm16.len();
            if *count >= self.chunks_per_partial * 1600 {
                Ok(Some(format!("partial-{}", *count)))
            } else {
                Ok(None)
            }
        }

        fn flush_session_endpoint(
            &mut self,
            session_id: u64,
            _cancel: &CancellationToken,
        ) -> Result<Option<String>, VoiceError> {
            let count = self.buffered.entry(session_id).or_insert(0);
            if *count == 0 {
                return Ok(None);
            }
            let out = format!("endpoint-{}", *count);
            *count = 0;
            Ok(Some(out))
        }

        fn finish_session(
            &mut self,
            session_id: u64,
            _cancel: &CancellationToken,
        ) -> Result<String, VoiceError> {
            let count = self.buffered.remove(&session_id).unwrap_or(0);
            Ok(if count > 0 {
                format!("tail-{count}")
            } else {
                String::new()
            })
        }

        fn close_session(&mut self, session_id: u64) {
            self.buffered.remove(&session_id);
            self.closed.lock().unwrap().push(session_id);
        }

        fn transcribe_pcm16(
            &mut self,
            samples_pcm16: &[i16],
            language_hint: Option<&str>,
            _cancel: &CancellationToken,
        ) -> Result<String, VoiceError> {
            Ok(format!(
                "batch-{}-{}",
                samples_pcm16.len(),
                language_hint.unwrap_or("auto")
            ))
        }
    }

    #[test]
    fn tokenizer_decodes_and_encodes_without_c_deps() {
        let vocab = r#"{
            "language": 11528,
            "ĠChinese": 8453,
            "ĠEnglish": 6364,
            "Hello": 100,
            "Ġworld": 101,
            "l": 1, "a": 2, "n": 3, "g": 4, "u": 5, "e": 6,
            "Ġ": 7, "C": 8, "h": 9, "i": 10, "s": 11,
            "la": 20, "lan": 21, "lang": 22, "langu": 23, "langua": 24, "languag": 25,
            "ĠC": 30, "ĠCh": 31, "ĠChi": 32, "ĠChin": 33, "ĠChine": 34, "ĠChines": 35
        }"#;
        let merges = "#version: 0.2
l a
la n
lan g
lang u
langu a
langua g
languag e
Ġ C
ĠC h
ĠCh i
ĠChi n
ĠChin e
ĠChine s
ĠChines e
";
        let tok = tokenizer::Qwen3Tokenizer::from_str(vocab, merges).unwrap();
        assert_eq!(tok.encode("language Chinese").unwrap(), vec![11528, 8453]);

        let (lang, text) = tok.parse_transcript(
            &[11528, 8453, tokenizer::ASR_TEXT_SEP_TOKEN_ID, 100, 101],
            None,
        );
        assert_eq!(lang, "Chinese");
        assert_eq!(text, "Hello world");
    }

    #[test]
    fn language_hint_normalization_maps_iso_codes() {
        assert_eq!(
            tokenizer::normalize_qwen3_language_hint("zh-CN").as_deref(),
            Some("Chinese")
        );
        assert_eq!(
            tokenizer::normalize_qwen3_language_hint("zh-HK").as_deref(),
            Some("Cantonese")
        );
        assert_eq!(
            tokenizer::normalize_qwen3_language_hint("en").as_deref(),
            Some("English")
        );
        assert_eq!(tokenizer::normalize_qwen3_language_hint("auto"), None);
        assert_eq!(tokenizer::normalize_qwen3_language_hint("   "), None);
    }

    #[test]
    fn mel_extractor_produces_128_bins_for_1s_audio() {
        let extractor = mel::Qwen3MelExtractor::new(128);
        let samples = vec![0.01f32; 16_000];
        let (data, n_mels, n_frames) = extractor.extract(&samples).unwrap();
        assert_eq!(n_mels, 128);
        assert_eq!(n_frames, 100);
        assert_eq!(data.len(), 128 * 100);
        assert!(data.iter().all(|v| v.is_finite()));
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    fn f16_to_f32_matches_ieee754_vectors() {
        assert_eq!(metal_model::f16_to_f32(0x0000), 0.0f32);
        assert_eq!(metal_model::f16_to_f32(0x3c00), 1.0f32);
        assert_eq!(metal_model::f16_to_f32(0xbc00), -1.0f32);
        assert_eq!(metal_model::f16_to_f32(0x4000), 2.0f32);
        assert_eq!(metal_model::f16_to_f32(0x3800), 0.5f32);
        assert!((metal_model::f16_to_f32(0x0001) - 2.0f32.powi(-24)).abs() < 1e-12);
    }

    #[tokio::test]
    async fn qwen3_engine_streaming_session_emits_partial_endpoint_final() {
        let closed = Arc::new(Mutex::new(Vec::new()));
        let closed_ref = closed.clone();
        let worker = Qwen3AsrWorker::spawn_with_loader(move |_cancel| {
            Ok(ScriptedQwen3Backend::new(closed_ref.clone()))
        });
        let engine = Qwen3AsrEngine::with_worker(worker);

        let caps = engine.capabilities();
        assert_eq!(caps.tier, VoiceBackendTier::QualityGpu);
        assert!(caps.streaming);
        assert!(caps.second_pass_refinement);

        let mut session = engine
            .start_session(VoiceSessionConfig::default())
            .await
            .unwrap();
        let chunk = AudioChunk::pcm_16khz_mono(vec![100i16; 1600], None).unwrap();
        assert!(session.push_audio(chunk.clone()).await.unwrap().is_empty());
        let events = session.push_audio(chunk.clone()).await.unwrap();
        assert_eq!(events.len(), 1);
        assert!(matches!(
            &events[0],
            TranscriptEvent::Partial {
                stable_prefix,
                unstable_tail,
                ..
            } if stable_prefix.is_empty() && unstable_tail == "partial-3200"
        ));

        let ep = session.flush_endpoint().await.unwrap().unwrap();
        assert!(matches!(
            ep,
            TranscriptEvent::Endpoint {
                text,
                refined: true,
                ..
            } if text == "endpoint-3200"
        ));

        let _ = session.push_audio(chunk).await.unwrap();
        let fin = session.finish().await.unwrap();
        assert!(matches!(
            fin,
            TranscriptEvent::Final { text, refined: true, .. } if text == "endpoint-3200 tail-1600"
        ));
        assert_eq!(session.state(), VoiceSessionState::Finished);
    }

    #[tokio::test]
    async fn qwen3_engine_cancel_cleans_up_worker_session() {
        let closed = Arc::new(Mutex::new(Vec::new()));
        let closed_ref = closed.clone();
        let worker = Qwen3AsrWorker::spawn_with_loader(move |_cancel| {
            Ok(ScriptedQwen3Backend::new(closed_ref.clone()))
        });
        let engine = Qwen3AsrEngine::with_worker(worker);

        let mut session = engine
            .start_session(VoiceSessionConfig::default())
            .await
            .unwrap();
        let chunk =
            AudioChunk::pcm_16khz_mono(vec![10i16; VOICE_SAMPLE_RATE_HZ as usize / 10], None)
                .unwrap();
        let _ = session.push_audio(chunk).await.unwrap();
        let cancelled = session.cancel();
        assert!(matches!(cancelled, Some(TranscriptEvent::Cancelled)));
        assert_eq!(session.state(), VoiceSessionState::Cancelled);
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        assert_eq!(closed.lock().unwrap().len(), 1);
    }

    #[test]
    fn builtin_catalog_and_registry_expose_apache2_qwen3_metal_tier() {
        use crate::dictation::assets::{
            AssetPlatform, QWEN3_ASR_0_6B_ASSET_IDS, QWEN3_ASR_0_6B_LICENSE,
            QWEN3_ASR_0_6B_Q8_MODEL_ID, VoiceAssetCatalog,
        };
        use crate::dictation::local_asr::{LocalAsrBackendKind, LocalAsrRegistry};

        let catalog = VoiceAssetCatalog::builtin();
        for asset_id in QWEN3_ASR_0_6B_ASSET_IDS {
            let spec = catalog
                .get(asset_id)
                .unwrap_or_else(|| panic!("missing built-in asset '{asset_id}'"));
            spec.validate().expect("built-in Qwen3 spec must validate");
            assert_eq!(spec.license, QWEN3_ASR_0_6B_LICENSE);
            assert_eq!(spec.platform, Some(AssetPlatform::MacosArm64));
        }

        let registry = LocalAsrRegistry::builtin();
        let desc = registry
            .get(QWEN3_ASR_0_6B_Q8_MODEL_ID)
            .expect("Qwen3-ASR must be registered in LocalAsrRegistry");
        assert_eq!(desc.backend, LocalAsrBackendKind::CandleQwen3Metal);
        assert_eq!(desc.license, "Apache-2.0");
        assert!(desc.supports_language_hint);
    }

    #[tokio::test]
    async fn qwen3_readiness_does_not_require_ort_and_remove_cleans_derived_gguf() {
        use crate::dictation::assets::{
            LocalFileAssetSource, QWEN3_ASR_0_6B_CONFIG_ASSET_ID, QWEN3_ASR_0_6B_MERGES_ASSET_ID,
            QWEN3_ASR_0_6B_Q8_MODEL_ID, QWEN3_ASR_0_6B_VOCAB_ASSET_ID,
            QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID, VoiceAssetCatalog, VoiceAssetKind, VoiceAssetSpec,
        };
        use crate::dictation::voice_assets_service::VoiceAssetsCoordinator;
        use sha2::{Digest, Sha256};

        let mirror = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();

        let make_spec = |id: &str, rel: &str, payload: &[u8]| -> VoiceAssetSpec {
            let full = mirror.path().join(rel);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            fs::write(&full, payload).unwrap();
            VoiceAssetSpec {
                id: id.into(),
                kind: VoiceAssetKind::AsrModel,
                display_name: id.into(),
                version: "test".into(),
                license: "Apache-2.0".into(),
                relative_path: rel.into(),
                download_url: format!("https://example.com/{rel}"),
                sha256: hex::encode(Sha256::digest(payload)),
                expected_bytes: payload.len() as u64,
                platform: None,
                archive_extract: None,
            }
        };

        let catalog = VoiceAssetCatalog::from_specs([
            make_spec(
                QWEN3_ASR_0_6B_CONFIG_ASSET_ID,
                "asr/qwen3-asr-0.6b/config.json",
                b"{}",
            ),
            make_spec(
                QWEN3_ASR_0_6B_VOCAB_ASSET_ID,
                "asr/qwen3-asr-0.6b/vocab.json",
                b"{}",
            ),
            make_spec(
                QWEN3_ASR_0_6B_MERGES_ASSET_ID,
                "asr/qwen3-asr-0.6b/merges.txt",
                b"#version: 0.2\n",
            ),
            make_spec(
                QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID,
                "asr/qwen3-asr-0.6b/model.safetensors",
                b"dummy-weights",
            ),
        ])
        .unwrap();

        let coordinator = VoiceAssetsCoordinator::with_root_and_source(
            root.path(),
            catalog,
            Arc::new(LocalFileAssetSource::new(mirror.path())),
        );

        let before = coordinator
            .local_asr_readiness(Some(QWEN3_ASR_0_6B_Q8_MODEL_ID.into()), false)
            .await;
        assert!(!before.ready);
        if is_qwen3_metal_supported() {
            assert_eq!(
                before.blocked_reason.as_deref(),
                Some("local_assets_not_installed")
            );
        } else {
            assert_eq!(
                before.blocked_reason.as_deref(),
                Some("local_metal_unsupported")
            );
        }

        let install = coordinator
            .install(
                QWEN3_ASR_0_6B_Q8_MODEL_ID,
                maka_network::Policy::default(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(install.status, "installed");

        let after = coordinator
            .local_asr_readiness(Some(QWEN3_ASR_0_6B_Q8_MODEL_ID.into()), true)
            .await;
        if is_qwen3_metal_supported() {
            assert!(
                after.ready,
                "Qwen3-ASR Metal must be ready without ONNX Runtime: {after:?}"
            );
            assert!(after.assets_ready);
            assert!(!after.ort_ready);
        }

        // Simulate a derived Q8_0 GGUF cache sitting beside the verified safetensors weights.
        let derived_gguf = root.path().join(QWEN3_ASR_0_6B_Q8_GGUF_RELATIVE_PATH);
        let derived_bytes = vec![0xABu8; 4096];
        fs::write(&derived_gguf, &derived_bytes).unwrap();
        assert!(derived_gguf.exists());

        let removed = coordinator
            .remove(QWEN3_ASR_0_6B_Q8_MODEL_ID)
            .await
            .unwrap();
        assert_eq!(removed.status, "removed");
        assert!(
            !derived_gguf.exists(),
            "derived Q8_0 GGUF cache must be removed"
        );
        assert!(
            removed.freed_bytes >= derived_bytes.len() as u64,
            "freed_bytes must include reclaimed derived Q8_0 GGUF bytes"
        );
    }

    #[tokio::test]
    async fn qwen3_engine_wires_cleanly_into_streaming_voice_coordinator() {
        use crate::dictation::pipeline::{
            StreamingPipelineConfig, StreamingVoiceCoordinator, StreamingVoiceEvent,
        };
        use crate::dictation::silero_vad::VadSelectionPolicy;
        use crate::dictation::vad::VadConfig;

        let closed = Arc::new(Mutex::new(Vec::new()));
        let closed_ref = closed.clone();
        let worker = Qwen3AsrWorker::spawn_with_loader(move |_cancel| {
            Ok(ScriptedQwen3Backend::new(closed_ref.clone()))
        });
        let engine = Qwen3AsrEngine::with_worker(worker);

        let cfg = StreamingPipelineConfig {
            session: VoiceSessionConfig {
                vad: Some(VadConfig::default()),
                ..VoiceSessionConfig::default()
            },
            vad_policy: VadSelectionPolicy::ForceEnergy,
            ..StreamingPipelineConfig::default()
        };

        let (mut coordinator, mut events) =
            StreamingVoiceCoordinator::start_with_engine(&engine, cfg, None)
                .await
                .unwrap();
        coordinator
            .push_audio(AudioChunk::pcm_16khz_mono(vec![8_000i16; 4_800], Some(0)).unwrap())
            .await
            .unwrap();
        let terminal = coordinator.finish().await.unwrap();
        assert!(matches!(
            terminal,
            TranscriptEvent::Final { ref text, .. } if !text.is_empty()
        ));
        let mut saw_final = false;
        while let Some(ev) = events.recv().await {
            if let StreamingVoiceEvent::Transcript(TranscriptEvent::Final { text, .. }) = ev.event {
                assert!(!text.is_empty());
                saw_final = true;
            }
        }
        assert!(saw_final);
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[tokio::test]
    #[ignore = "requires local Qwen3-ASR Q8_0 GGUF assets (MAKA_QWEN3_MODEL_DIR, MAKA_QWEN3_GGUF_PATH) and MAKA_SMOKE_WAV"]
    async fn real_metal_qwen3_asr_q8_smoke_test() {
        use std::time::Instant;

        let model_dir = PathBuf::from(
            std::env::var("MAKA_QWEN3_MODEL_DIR")
                .expect("set MAKA_QWEN3_MODEL_DIR to Qwen3-ASR model directory"),
        );
        let gguf_path = PathBuf::from(std::env::var("MAKA_QWEN3_GGUF_PATH").unwrap_or_else(|_| {
            model_dir
                .join("qwen3-asr-0.6b-q8_0.gguf")
                .display()
                .to_string()
        }));
        let wav_path = PathBuf::from(
            std::env::var("MAKA_SMOKE_WAV").expect("set MAKA_SMOKE_WAV to 16kHz mono WAV fixture"),
        );

        let wav_bytes = fs::read(&wav_path).expect("read smoke WAV");
        let pcm16 = decode_wav_to_16khz_mono_pcm16(&wav_bytes).expect("decode smoke WAV");

        let paths = Qwen3AsrAssetPaths {
            config_path: model_dir.join("config.json"),
            vocab_path: model_dir.join("vocab.json"),
            merges_path: model_dir.join("merges.txt"),
            safetensors_path: None,
            q8_gguf_path: gguf_path.clone(),
            source_weights_sha256: None,
        };

        // 1. Load & warm up Qwen3AsrEngine (VoiceEngine contract) and run full-WAV batch dictation.
        let engine = Qwen3AsrEngine::from_paths(paths);
        let t_cold = Instant::now();
        let batch_text = engine
            .transcribe_wav(wav_bytes.clone(), None, CancellationToken::new())
            .await
            .unwrap();
        let cold_batch_ms = t_cold.elapsed().as_secs_f64() * 1000.0;
        println!("COLD_LOAD_PLUS_BATCH_MS={cold_batch_ms:.2}");
        println!("BATCH_TEXT={batch_text}");
        assert!(
            batch_text.contains("Rust")
                && batch_text.contains("Metal")
                && batch_text.contains("SQLite"),
            "Expected bilingual technical terms in batch transcript, got: {batch_text}"
        );

        let t_warm_batch = Instant::now();
        let batch_zh = engine
            .transcribe_wav(
                wav_bytes.clone(),
                Some("zh-CN".into()),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let warm_batch_ms = t_warm_batch.elapsed().as_secs_f64() * 1000.0;
        println!("WARM_BATCH_ZH_MS={warm_batch_ms:.2}");
        println!("BATCH_ZH_TEXT={batch_zh}");
        assert!(
            batch_zh.contains("Rust") && batch_zh.contains("Metal") && batch_zh.contains("SQLite"),
            "Expected bilingual technical terms in zh-CN hinted transcript, got: {batch_zh}"
        );

        // Feed utterance segments with 0.8 s streaming chunks + VAD-style endpoints, then measure
        // manual stop -> final latency on the last utterance.
        let mut session = engine
            .start_session(VoiceSessionConfig::default())
            .await
            .unwrap();
        let frame_samples = 320usize; // 20 ms
        let hang_frames = 16usize;
        let pre_frames = 6usize;
        let total_frames = pcm16.len() / frame_samples;
        let mut in_speech = false;
        let mut last_voiced = 0usize;
        let mut floor = 0usize;
        let mut partial_count = 0usize;
        let mut endpoint_count = 0usize;

        for i in 0..total_frames {
            let slice = &pcm16[i * frame_samples..(i + 1) * frame_samples];
            let rms_sq: f32 = slice
                .iter()
                .map(|&s| {
                    let f = f32::from(s) / 32768.0;
                    f * f
                })
                .sum::<f32>()
                / (slice.len() as f32);
            let voiced = rms_sq > 0.008f32.powi(2);
            let mut from = i;
            if voiced {
                last_voiced = i;
                if !in_speech {
                    in_speech = true;
                    from = floor.max(i.saturating_sub(pre_frames));
                }
            }
            if in_speech {
                let chunk_samples = pcm16[from * frame_samples..(i + 1) * frame_samples].to_vec();
                let events = session
                    .push_audio(AudioChunk::pcm_16khz_mono(chunk_samples, None).unwrap())
                    .await
                    .unwrap();
                partial_count += events.len();
                if i.saturating_sub(last_voiced) >= hang_frames {
                    if session.flush_endpoint().await.unwrap().is_some() {
                        endpoint_count += 1;
                    }
                    in_speech = false;
                    floor = i + 1;
                }
            }
        }

        let t_stop = Instant::now();
        let final_ev = session.finish().await.unwrap();
        let stop_to_final_ms = t_stop.elapsed().as_secs_f64() * 1000.0;

        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        let peak_rss_mb = if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } == 0 {
            (usage.ru_maxrss as f64) / 1_000_000.0
        } else {
            0.0
        };

        let final_text = match final_ev {
            TranscriptEvent::Final { text, .. } => text,
            other => panic!("expected Final event, got {other:?}"),
        };
        println!("STREAM_PARTIALS={partial_count} STREAM_ENDPOINTS={endpoint_count}");
        println!("STOP_TO_FINAL_MS={stop_to_final_ms:.2}");
        println!("PEAK_RSS_MB={peak_rss_mb:.1}");
        println!("STREAM_FINAL_TEXT={final_text}");
        assert!(
            final_text.contains("Rust")
                && final_text.contains("Metal")
                && final_text.contains("SQLite"),
            "Expected bilingual technical terms in streaming final transcript, got: {final_text}"
        );
    }

    #[test]
    fn join_transcript_segments_handles_cjk_and_latin_boundaries() {
        assert_eq!(
            join_transcript_segments(&["今天天气不错", "我们去公园"]),
            "今天天气不错我们去公园"
        );
        assert_eq!(
            join_transcript_segments(&["今天测试，", "效果很好。"]),
            "今天测试，效果很好。"
        );
        assert_eq!(join_transcript_segments(&["Hello", "world"]), "Hello world");
        assert_eq!(
            join_transcript_segments(&["OpenAI", "Audio", "API"]),
            "OpenAI Audio API"
        );
        assert_eq!(
            join_transcript_segments(&["Hello", ", world"]),
            "Hello, world"
        );
        assert_eq!(
            join_transcript_segments(&["使用", "Rust", "和", "Metal"]),
            "使用Rust和Metal"
        );
        assert_eq!(
            join_transcript_segments(&["  ", "第一句", "", "第二句  "]),
            "第一句第二句"
        );
    }

    #[test]
    fn cleanup_stale_qwen3_gguf_temps_removes_only_matching_tmp_files() {
        let dir = tempfile::tempdir().unwrap();
        let gguf = dir.path().join("qwen3-asr-0.6b-q8_0.gguf");
        let tmp1 = dir.path().join(".qwen3-asr-0.6b-q8_0.gguf.tmp.111");
        let tmp2 = dir.path().join(".qwen3-asr-0.6b-q8_0.gguf.tmp.222");
        let unrelated = dir.path().join("keep-me.tmp");

        fs::write(&gguf, b"valid-gguf").unwrap();
        fs::write(&tmp1, b"stale-one").unwrap();
        fs::write(&tmp2, b"stale-two-longer").unwrap();
        fs::write(&unrelated, b"keep").unwrap();

        let reclaimed = cleanup_stale_qwen3_gguf_temps(&gguf);
        assert_eq!(
            reclaimed,
            (b"stale-one".len() + b"stale-two-longer".len()) as u64
        );
        assert!(!tmp1.exists());
        assert!(!tmp2.exists());
        assert!(gguf.exists());
        assert!(unrelated.exists());
    }

    #[tokio::test]
    async fn close_session_is_not_lost_when_worker_queue_is_saturated() {
        use std::sync::Barrier;

        struct BlockingBackend {
            gate: Arc<Barrier>,
            first_batch_blocked: bool,
            closed: Arc<Mutex<Vec<u64>>>,
        }

        impl Qwen3InferenceBackend for BlockingBackend {
            fn open_session(&mut self, _session_id: u64, _language_hint: Option<String>) {}
            fn feed_session(
                &mut self,
                _session_id: u64,
                _samples_pcm16: &[i16],
                _cancel: &CancellationToken,
            ) -> Result<Option<String>, VoiceError> {
                Ok(None)
            }
            fn flush_session_endpoint(
                &mut self,
                _session_id: u64,
                _cancel: &CancellationToken,
            ) -> Result<Option<String>, VoiceError> {
                Ok(None)
            }
            fn finish_session(
                &mut self,
                _session_id: u64,
                _cancel: &CancellationToken,
            ) -> Result<String, VoiceError> {
                Ok(String::new())
            }
            fn close_session(&mut self, session_id: u64) {
                self.closed.lock().unwrap().push(session_id);
            }
            fn transcribe_pcm16(
                &mut self,
                _samples_pcm16: &[i16],
                _language_hint: Option<&str>,
                _cancel: &CancellationToken,
            ) -> Result<String, VoiceError> {
                if !self.first_batch_blocked {
                    self.first_batch_blocked = true;
                    self.gate.wait();
                }
                Ok("ok".into())
            }
        }

        let gate = Arc::new(Barrier::new(2));
        let closed = Arc::new(Mutex::new(Vec::new()));
        let gate_for_worker = gate.clone();
        let closed_for_worker = closed.clone();

        let worker = Qwen3AsrWorker::spawn_with_loader(move |_cancel| {
            Ok(BlockingBackend {
                gate: gate_for_worker.clone(),
                first_batch_blocked: false,
                closed: closed_for_worker.clone(),
            })
        });
        let engine = Qwen3AsrEngine::with_worker(worker.clone());

        let mut session = engine
            .start_session(VoiceSessionConfig::default())
            .await
            .unwrap();

        let w_blocker = worker.clone();
        let blocker_task = tokio::spawn(async move {
            w_blocker
                .transcribe_pcm16(vec![1; 16], None, CancellationToken::new())
                .await
        });

        let mut waiters = Vec::new();
        for _ in 0..WORKER_QUEUE_CAPACITY {
            let (reply_tx, reply_rx) = oneshot::channel();
            worker
                .tx
                .send(WorkerCommand::TranscribeBatch {
                    samples: vec![1; 16],
                    language_hint: None,
                    cancel: CancellationToken::new(),
                    reply: reply_tx,
                })
                .await
                .unwrap();
            waiters.push(reply_rx);
        }

        let _ = session.cancel();
        drop(session);

        gate.wait();
        blocker_task.await.unwrap().unwrap();
        for rx in waiters {
            rx.await.unwrap().unwrap();
        }

        let closed_ids = closed.lock().unwrap().clone();
        assert_eq!(
            closed_ids,
            vec![1],
            "CloseSession must be delivered even when the bounded queue is full"
        );
    }

    #[tokio::test]
    async fn engine_reports_unhealthy_after_worker_disconnect() {
        struct PanickingBackend;
        impl Qwen3InferenceBackend for PanickingBackend {
            fn open_session(&mut self, _session_id: u64, _language_hint: Option<String>) {}
            fn feed_session(
                &mut self,
                _session_id: u64,
                _samples_pcm16: &[i16],
                _cancel: &CancellationToken,
            ) -> Result<Option<String>, VoiceError> {
                Ok(None)
            }
            fn flush_session_endpoint(
                &mut self,
                _session_id: u64,
                _cancel: &CancellationToken,
            ) -> Result<Option<String>, VoiceError> {
                Ok(None)
            }
            fn finish_session(
                &mut self,
                _session_id: u64,
                _cancel: &CancellationToken,
            ) -> Result<String, VoiceError> {
                Ok(String::new())
            }
            fn close_session(&mut self, _session_id: u64) {}
            fn transcribe_pcm16(
                &mut self,
                _samples_pcm16: &[i16],
                _language_hint: Option<&str>,
                _cancel: &CancellationToken,
            ) -> Result<String, VoiceError> {
                panic!("simulated worker crash");
            }
        }

        let worker = Qwen3AsrWorker::spawn_with_loader(|_cancel| Ok(PanickingBackend));
        let engine = Qwen3AsrEngine::with_worker(worker.clone());
        assert!(engine.is_healthy());

        let err = worker
            .transcribe_pcm16(vec![1; 16], None, CancellationToken::new())
            .await
            .unwrap_err();
        assert!(matches!(err, VoiceError::Backend(_)));

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while engine.is_healthy() && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(
            !engine.is_healthy(),
            "engine must report unhealthy once its worker thread disconnects"
        );
    }
}
