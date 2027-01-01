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

//! Cross-platform on-device high-quality ASR engine (`Candle + Qwen3-ASR-0.6B Q8_0`).
//!
//! Architectural boundaries:
//! - Implements the `VoiceEngine` / `VoiceSession` contract with `VoiceBackendTier::QualityGpu`
//!   on Apple Silicon Metal GPU and `VoiceBackendTier::QualityCpu` on cross-platform CPU
//!   (Windows, Linux, Intel Mac, or headless fallback), with native incremental streaming support
//! - All inference, Mel extraction, and lazy `model.safetensors -> q8_0.gguf` quantization run
//!   strictly on a dedicated single-owner off-executor blocking worker (`Qwen3AsrWorker`),
//!   never blocking Tokio worker threads
//! - Zero bundled weights (all Apache-2.0 official `Qwen/Qwen3-ASR-0.6B` files managed on
//!   demand with SHA-256 verification via `VoiceAssetManager`)
//! - Zero external GPU driver requirements: pure-Rust Candle runs everywhere, enabling
//!   Metal GPU acceleration only on `aarch64-apple-darwin`.

pub(crate) mod candle_model;
pub mod mel;
pub mod tokenizer;

#[cfg(test)]
use super::assets::QWEN3_ASR_0_6B_Q8_GGUF_RELATIVE_PATH;
use super::assets::{
    AssetInstallStatus, QWEN3_ASR_0_6B_Q8_MODEL_ID, VoiceAssetManager,
    qwen3_derived_gguf_spec_for_model, qwen3_expected_source_sha256,
};
use super::local_asr::decode_wav_to_16khz_mono_pcm16;
use super::streaming::{
    AudioChunk, TranscriptEvent, UtteranceRangeMs, VOICE_SAMPLE_RATE_HZ, VoiceBackendTier,
    VoiceEngine, VoiceEngineCapabilities, VoiceError, VoiceSession, VoiceSessionConfig,
    VoiceSessionState, VoiceSessionStateMachine,
};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

const WORKER_QUEUE_CAPACITY: usize = 32;
/// Unload the ~1.8 GB resident Metal model after 5 minutes of idle inactivity.
pub const DEFAULT_WORKER_IDLE_UNLOAD_TIMEOUT: Duration = Duration::from_secs(300);
pub(crate) const GGUF_META_ARCH: &str = "general.architecture";
pub(crate) const GGUF_META_PRESET: &str = "qwen3_asr.quant_preset";
pub(crate) const GGUF_META_SOURCE_SHA256: &str = "qwen3_asr.source_sha256";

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

/// Execution device mode selected for on-device Candle Qwen3-ASR inference.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Qwen3DeviceMode {
    /// Apple Silicon Metal GPU acceleration (`macos` + `aarch64` with working Metal device).
    Metal,
    /// Cross-platform multi-threaded CPU execution (Windows, Linux, Intel Mac, or Metal fallback).
    Cpu,
}

impl Qwen3DeviceMode {
    /// Short stable backend identifier (`"metal"` or `"cpu"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Metal => "metal",
            Self::Cpu => "cpu",
        }
    }

    /// Human-readable acceleration backend label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Metal => "Apple Silicon Metal GPU",
            Self::Cpu => "Cross-platform CPU",
        }
    }

    /// Returns `true` when executing on Apple Silicon Metal GPU.
    pub const fn is_metal(self) -> bool {
        matches!(self, Self::Metal)
    }

    /// Returns the corresponding `VoiceBackendTier` for capability reporting.
    pub const fn backend_tier(self) -> VoiceBackendTier {
        match self {
            Self::Metal => VoiceBackendTier::QualityGpu,
            Self::Cpu => VoiceBackendTier::QualityCpu,
        }
    }
}

/// Probe the best available Qwen3-ASR execution device on this host (`Metal` on Apple Silicon
/// when available, `Cpu` cross-platform fallback on Windows, Linux, Intel Mac, or headless hosts).
pub fn probe_qwen3_device() -> Qwen3DeviceMode {
    use std::sync::OnceLock;
    static PROBE: OnceLock<Qwen3DeviceMode> = OnceLock::new();
    *PROBE.get_or_init(candle_model::probe_device)
}

/// Probe Qwen3-ASR acceleration support on this host, returning the available backend label
/// (`"Apple Silicon Metal GPU"` or `"Cross-platform CPU"`). Never blocks non-Apple platforms.
pub fn probe_qwen3_support() -> Result<&'static str, String> {
    Ok(probe_qwen3_device().label())
}

/// Returns `true` when running on Apple Silicon with an available Metal GPU device.
pub fn is_qwen3_metal_supported() -> bool {
    probe_qwen3_device().is_metal()
}

/// Verified filesystem paths required to initialize the Qwen3-ASR Candle backend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Qwen3AsrAssetPaths {
    pub config_path: PathBuf,
    pub vocab_path: PathBuf,
    pub merges_path: PathBuf,
    pub q8_gguf_path: PathBuf,
    pub source_weights_sha256: Option<String>,
}

/// Resolve the sibling derived Q8_0 GGUF cache path for a specific Qwen3-ASR model tier.
pub fn qwen3_derived_gguf_path_for_model(
    assets: &VoiceAssetManager,
    model_id: &str,
) -> Option<PathBuf> {
    let spec = qwen3_derived_gguf_spec_for_model(model_id)?;
    Some(assets.root_dir().join(spec.gguf_rel_path))
}

/// Resolve the sibling SHA-256 sidecar path for a specific Qwen3-ASR model tier.
pub fn qwen3_derived_gguf_sha256_path_for_model(
    assets: &VoiceAssetManager,
    model_id: &str,
) -> Option<PathBuf> {
    let spec = qwen3_derived_gguf_spec_for_model(model_id)?;
    Some(assets.root_dir().join(spec.gguf_sha256_rel_path))
}

/// Resolve the sibling derived Q8_0 GGUF cache path inside a `VoiceAssetManager` root (0.6B default).
pub fn qwen3_derived_gguf_path(assets: &VoiceAssetManager) -> PathBuf {
    qwen3_derived_gguf_path_for_model(assets, QWEN3_ASR_0_6B_Q8_MODEL_ID)
        .expect("0.6B derived GGUF spec must exist")
}

/// Resolve the sibling SHA-256 sidecar path for the derived Q8_0 GGUF cache (0.6B default).
pub fn qwen3_derived_gguf_sha256_path(assets: &VoiceAssetManager) -> PathBuf {
    qwen3_derived_gguf_sha256_path_for_model(assets, QWEN3_ASR_0_6B_Q8_MODEL_ID)
        .expect("0.6B derived GGUF SHA-256 spec must exist")
}

/// Compute the streaming SHA-256 of `gguf_path` and atomically write it to `sha_path`.
pub(crate) fn write_derived_gguf_sha256_sidecar(
    gguf_path: &Path,
    sha_path: &Path,
) -> Result<String, VoiceError> {
    use sha2::{Digest, Sha256};
    use std::io::Write;
    use uuid::Uuid;

    let mut file = File::open(gguf_path).map_err(|err| {
        VoiceError::Backend(format!(
            "Failed opening derived Q8_0 GGUF '{}' for hashing: {err}",
            gguf_path.display()
        ))
    })?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|err| {
            VoiceError::Backend(format!(
                "Failed reading derived Q8_0 GGUF '{}' for hashing: {err}",
                gguf_path.display()
            ))
        })?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let hex = hex::encode(hasher.finalize());

    let tmp_name = format!(
        ".{}.tmp.{}",
        sha_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("qwen3-asr-0.6b-q8_0.gguf.sha256"),
        Uuid::new_v4()
    );
    let tmp_path = sha_path.with_file_name(tmp_name);
    let write_res = (|| -> std::io::Result<()> {
        let mut out = File::create(&tmp_path)?;
        writeln!(out, "{hex}")?;
        out.sync_all()?;
        fs::rename(&tmp_path, sha_path)?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(VoiceError::Backend(format!(
            "Failed writing derived Q8_0 GGUF checksum sidecar '{}': {err}",
            sha_path.display()
        )));
    }
    Ok(hex)
}

/// Remove stale temporary quantization files (e.g. `.qwen3-asr-0.6b-q8_0.gguf.tmp.*`
/// and `.qwen3-asr-0.6b-q8_0.gguf.sha256.tmp.*`) adjacent to `gguf_path`, returning
/// total bytes reclaimed.
pub fn cleanup_stale_qwen3_gguf_temps(gguf_path: &Path) -> u64 {
    let Some(parent) = gguf_path.parent() else {
        return 0;
    };
    let file_name = gguf_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("qwen3-asr-0.6b-q8_0.gguf");
    let gguf_prefix = format!(".{file_name}.tmp.");
    let sha_prefix = format!(".{file_name}.sha256.tmp.");
    let Ok(entries) = fs::read_dir(parent) else {
        return 0;
    };
    let mut reclaimed = 0u64;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.starts_with(&gguf_prefix) && !name_str.starts_with(&sha_prefix) {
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

fn read_u32_le<R: Read>(r: &mut R) -> Result<u32, String> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)
        .map_err(|e| format!("GGUF read u32: {e}"))?;
    Ok(u32::from_le_bytes(b))
}

fn read_u64_le<R: Read>(r: &mut R) -> Result<u64, String> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b)
        .map_err(|e| format!("GGUF read u64: {e}"))?;
    Ok(u64::from_le_bytes(b))
}

fn read_gguf_string<R: Read>(r: &mut R) -> Result<String, String> {
    let len = read_u64_le(r)?;
    if len > 16 * 1024 * 1024 {
        return Err(format!("GGUF string length exceeds limit: {len}"));
    }
    let mut buf = vec![0u8; len as usize];
    r.read_exact(&mut buf)
        .map_err(|e| format!("GGUF read string: {e}"))?;
    String::from_utf8(buf).map_err(|e| format!("GGUF invalid UTF-8 string: {e}"))
}

fn skip_gguf_value<R: Read + Seek>(r: &mut R, vtype: u32, depth: usize) -> Result<(), String> {
    if depth > 4 {
        return Err("GGUF metadata nesting depth exceeded".into());
    }
    let skip_bytes: i64 = match vtype {
        0 | 1 | 7 => 1,
        2 | 3 => 2,
        4..=6 => 4,
        10..=12 => 8,
        8 => {
            let len = read_u64_le(r)?;
            if len > 64 * 1024 * 1024 {
                return Err(format!("GGUF string value too large: {len}"));
            }
            len as i64
        }
        9 => {
            let elem_type = read_u32_le(r)?;
            let count = read_u64_le(r)?;
            if count > 10_000_000 {
                return Err(format!("GGUF array count too large: {count}"));
            }
            let fixed = match elem_type {
                0 | 1 | 7 => Some(1u64),
                2 | 3 => Some(2u64),
                4..=6 => Some(4u64),
                10..=12 => Some(8u64),
                _ => None,
            };
            if let Some(elem_size) = fixed {
                let total = count
                    .checked_mul(elem_size)
                    .ok_or_else(|| "GGUF array byte length overflow".to_owned())?;
                r.seek(SeekFrom::Current(total as i64))
                    .map_err(|e| format!("GGUF skip array: {e}"))?;
            } else {
                for _ in 0..count {
                    skip_gguf_value(r, elem_type, depth + 1)?;
                }
            }
            return Ok(());
        }
        other => return Err(format!("Unknown GGUF metadata value type {other}")),
    };
    r.seek(SeekFrom::Current(skip_bytes))
        .map_err(|e| format!("GGUF skip value: {e}"))?;
    Ok(())
}

fn ggml_type_bytes(ggml_type: u32, n_elems: u64) -> Option<u64> {
    let (block_elems, block_bytes): (u64, u64) = match ggml_type {
        0 => (1, 4),   // F32
        1 => (1, 2),   // F16
        2 => (32, 18), // Q4_0
        3 => (32, 20), // Q4_1
        6 => (32, 22), // Q5_0
        7 => (32, 24), // Q5_1
        8 => (32, 34), // Q8_0
        9 => (32, 36), // Q8_1
        28 => (1, 8),  // F64
        30 => (1, 2),  // BF16
        _ => return None,
    };
    if n_elems == 0 {
        return Some(0);
    }
    let blocks = n_elems.div_ceil(block_elems);
    blocks.checked_mul(block_bytes)
}

/// Fail-closed pure-Rust validator for a locally derived Qwen3-ASR Q8_0 GGUF file.
///
/// Verifies GGUF v2/v3 header, architecture (`qwen3_asr`), quantization preset (`q8_0`),
/// optional `source_sha256` provenance, presence of `thinker.model.embed_tokens.weight`,
/// and that the file is not truncated relative to declared tensor byte offsets.
pub fn validate_qwen3_q8_gguf_header(
    gguf_path: &Path,
    expected_source_sha256: Option<&str>,
) -> Result<(), String> {
    let meta =
        fs::symlink_metadata(gguf_path).map_err(|e| format!("GGUF metadata unavailable: {e}"))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err("GGUF path is not a regular file".into());
    }
    let file_len = meta.len();
    let file = File::open(gguf_path).map_err(|e| format!("Failed opening GGUF: {e}"))?;
    let mut r = BufReader::new(file);

    let mut magic = [0u8; 4];
    r.read_exact(&mut magic)
        .map_err(|e| format!("Failed reading GGUF magic: {e}"))?;
    if &magic != b"GGUF" {
        return Err("Invalid GGUF magic header".into());
    }
    let version = read_u32_le(&mut r)?;
    if !(2..=3).contains(&version) {
        return Err(format!("Unsupported GGUF version {version}"));
    }
    let tensor_count = read_u64_le(&mut r)?;
    let kv_count = read_u64_le(&mut r)?;
    if tensor_count == 0 || tensor_count > 100_000 {
        return Err(format!("Invalid GGUF tensor count {tensor_count}"));
    }
    if kv_count > 100_000 {
        return Err(format!("Invalid GGUF metadata count {kv_count}"));
    }

    let mut arch: Option<String> = None;
    let mut preset: Option<String> = None;
    let mut source_sha: Option<String> = None;
    let mut alignment: u64 = 32;

    for _ in 0..kv_count {
        let key = read_gguf_string(&mut r)?;
        let vtype = read_u32_le(&mut r)?;
        if key == GGUF_META_ARCH && vtype == 8 {
            arch = Some(read_gguf_string(&mut r)?);
        } else if key == GGUF_META_PRESET && vtype == 8 {
            preset = Some(read_gguf_string(&mut r)?);
        } else if key == GGUF_META_SOURCE_SHA256 && vtype == 8 {
            source_sha = Some(read_gguf_string(&mut r)?);
        } else if key == "general.alignment" && vtype == 4 {
            let a = u64::from(read_u32_le(&mut r)?);
            if a > 0 {
                alignment = a;
            }
        } else {
            skip_gguf_value(&mut r, vtype, 0)?;
        }
    }

    if arch.as_deref() != Some("qwen3_asr") {
        return Err(format!("Unexpected GGUF architecture: {arch:?}"));
    }
    if preset.as_deref() != Some("q8_0") {
        return Err(format!("Unexpected GGUF quantization preset: {preset:?}"));
    }
    if let Some(expected) = expected_source_sha256
        && source_sha.as_deref() != Some(expected)
    {
        return Err("GGUF source_sha256 missing or mismatched".into());
    }

    let mut has_embed_tokens = false;
    let mut max_tensor_end: u64 = 0;
    for _ in 0..tensor_count {
        let name = read_gguf_string(&mut r)?;
        let n_dims = read_u32_le(&mut r)?;
        if n_dims > 8 {
            return Err(format!("GGUF tensor '{name}' has invalid rank {n_dims}"));
        }
        let mut n_elems: u64 = 1;
        for _ in 0..n_dims {
            let dim = read_u64_le(&mut r)?;
            n_elems = n_elems
                .checked_mul(dim)
                .ok_or_else(|| format!("GGUF tensor '{name}' element count overflow"))?;
        }
        let ggml_type = read_u32_le(&mut r)?;
        let offset = read_u64_le(&mut r)?;
        if name == "thinker.model.embed_tokens.weight" {
            has_embed_tokens = true;
        }
        let byte_len = ggml_type_bytes(ggml_type, n_elems)
            .ok_or_else(|| format!("GGUF tensor '{name}' has unsupported ggml_type {ggml_type}"))?;
        let end = offset
            .checked_add(byte_len)
            .ok_or_else(|| format!("GGUF tensor '{name}' offset overflow"))?;
        if end > max_tensor_end {
            max_tensor_end = end;
        }
    }

    if !has_embed_tokens {
        return Err("GGUF missing thinker.model.embed_tokens.weight".into());
    }

    let pos = r
        .stream_position()
        .map_err(|e| format!("Failed reading GGUF stream offset: {e}"))?;
    let rem = pos % alignment;
    let data_start = if rem == 0 {
        pos
    } else {
        pos + (alignment - rem)
    };
    let required_len = data_start
        .checked_add(max_tensor_end)
        .ok_or_else(|| "GGUF total byte length overflow".to_owned())?;
    if file_len < required_len {
        return Err(format!(
            "GGUF appears truncated ({file_len} < {required_len} bytes)"
        ));
    }

    Ok(())
}

/// Resolve all Qwen3-ASR asset paths from `VoiceAssetManager`.
///
/// When `verify_hashes` is `false`, performs a fast stat/header check (0 SHA-256 reads) suitable
/// for hot-path `FileStamp` cache checks. When `verify_hashes` is `true`, validates full
/// SHA-256 digests for all 4 Qwen3 assets (including the derived Q8_0 GGUF sidecar digest).
pub fn resolve_qwen3_asset_paths_for_model_checked(
    assets: &VoiceAssetManager,
    model_id: &str,
    verify_hashes: bool,
) -> Result<Qwen3AsrAssetPaths, VoiceError> {
    let Some(gguf_spec) = qwen3_derived_gguf_spec_for_model(model_id) else {
        return Err(VoiceError::InvalidConfig(format!(
            "Unsupported local Qwen3-ASR model '{model_id}'"
        )));
    };
    let resolve_one = |asset_id: &str| -> Result<PathBuf, VoiceError> {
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

    let config_path = resolve_one(gguf_spec.config_asset_id)?;
    let vocab_path = resolve_one(gguf_spec.vocab_asset_id)?;
    let merges_path = resolve_one(gguf_spec.merges_asset_id)?;
    let primary_weight_id = gguf_spec.weight_asset_ids.first().copied().ok_or_else(|| {
        VoiceError::InvalidConfig(format!("Model '{model_id}' has no weight assets"))
    })?;
    let q8_gguf_path = resolve_one(primary_weight_id)?;
    let source_weights_sha256 = qwen3_expected_source_sha256(assets.catalog(), gguf_spec);

    Ok(Qwen3AsrAssetPaths {
        config_path,
        vocab_path,
        merges_path,
        q8_gguf_path,
        source_weights_sha256,
    })
}

pub fn resolve_qwen3_asset_paths_for_model(
    assets: &VoiceAssetManager,
    model_id: &str,
) -> Result<Qwen3AsrAssetPaths, VoiceError> {
    resolve_qwen3_asset_paths_for_model_checked(assets, model_id, true)
}

pub fn resolve_qwen3_asset_paths_checked(
    assets: &VoiceAssetManager,
    verify_hashes: bool,
) -> Result<Qwen3AsrAssetPaths, VoiceError> {
    resolve_qwen3_asset_paths_for_model_checked(assets, QWEN3_ASR_0_6B_Q8_MODEL_ID, verify_hashes)
}

/// Resolve all verified Qwen3-ASR asset paths from `VoiceAssetManager` (0.6B default).
pub fn resolve_qwen3_asset_paths(
    assets: &VoiceAssetManager,
) -> Result<Qwen3AsrAssetPaths, VoiceError> {
    resolve_qwen3_asset_paths_for_model_checked(assets, QWEN3_ASR_0_6B_Q8_MODEL_ID, true)
}

/// Low-level synchronous backend executed strictly inside `Qwen3AsrWorker`'s blocking thread.
pub trait Qwen3InferenceBackend: Send {
    fn open_session(
        &mut self,
        session_id: u64,
        language_hint: Option<String>,
        enable_second_pass: bool,
    );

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

struct CandleQwen3Backend {
    model: candle_model::Qwen3CandleModel,
    sessions: HashMap<u64, candle_model::Qwen3StreamingState>,
}

impl CandleQwen3Backend {
    fn load(
        paths: &Qwen3AsrAssetPaths,
        requested_device: Option<Qwen3DeviceMode>,
        cancel: &CancellationToken,
    ) -> Result<Self, VoiceError> {
        let model =
            candle_model::Qwen3CandleModel::load_with_device(paths, requested_device, cancel)?;
        Ok(Self {
            model,
            sessions: HashMap::new(),
        })
    }
}

impl Qwen3InferenceBackend for CandleQwen3Backend {
    fn open_session(
        &mut self,
        session_id: u64,
        language_hint: Option<String>,
        enable_second_pass: bool,
    ) {
        let normalized = language_hint
            .as_deref()
            .and_then(tokenizer::normalize_qwen3_language_hint);
        let mut options = candle_model::Qwen3StreamingOptions::for_device(self.model.device_mode());
        options.language = normalized;
        options.enable_second_pass = enable_second_pass;
        self.sessions
            .insert(session_id, candle_model::Qwen3StreamingState::new(options));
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

enum WorkerCommand {
    OpenSession {
        session_id: u64,
        language_hint: Option<String>,
        enable_second_pass: bool,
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
    Unload {
        reply: Option<oneshot::Sender<()>>,
    },
    Shutdown {
        reply: Option<oneshot::Sender<()>>,
    },
    TranscribeBatch {
        samples: Vec<i16>,
        language_hint: Option<String>,
        cancel: CancellationToken,
        reply: oneshot::Sender<Result<String, VoiceError>>,
    },
}

/// Dedicated single-owner off-executor blocking inference worker for Candle Qwen3-ASR.
#[derive(Clone)]
pub struct Qwen3AsrWorker {
    tx: mpsc::Sender<WorkerCommand>,
    pending_closes: Arc<Mutex<Vec<u64>>>,
    pending_unload: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
    next_session_id: Arc<AtomicU64>,
}

impl Qwen3AsrWorker {
    pub fn from_asset_manager(assets: VoiceAssetManager) -> Self {
        Self::from_asset_manager_for_model(assets, QWEN3_ASR_0_6B_Q8_MODEL_ID)
    }

    pub fn from_asset_manager_for_model(
        assets: VoiceAssetManager,
        model_id: impl Into<String>,
    ) -> Self {
        let model_id = model_id.into();
        Self::spawn_with_loader(move |cancel| {
            let paths = resolve_qwen3_asset_paths_for_model(&assets, &model_id)?;
            CandleQwen3Backend::load(&paths, None, cancel)
        })
    }

    pub fn from_paths(paths: Qwen3AsrAssetPaths) -> Self {
        Self::spawn_with_loader(move |cancel| CandleQwen3Backend::load(&paths, None, cancel))
    }

    pub fn from_paths_with_device(paths: Qwen3AsrAssetPaths, device: Qwen3DeviceMode) -> Self {
        Self::spawn_with_loader(move |cancel| {
            CandleQwen3Backend::load(&paths, Some(device), cancel)
        })
    }

    pub fn spawn_with_loader<B, F>(loader: F) -> Self
    where
        B: Qwen3InferenceBackend + 'static,
        F: FnMut(&CancellationToken) -> Result<B, VoiceError> + Send + 'static,
    {
        Self::spawn_with_loader_and_idle_timeout(loader, Some(DEFAULT_WORKER_IDLE_UNLOAD_TIMEOUT))
    }

    pub fn spawn_with_loader_and_idle_timeout<B, F>(
        mut loader: F,
        idle_timeout: Option<Duration>,
    ) -> Self
    where
        B: Qwen3InferenceBackend + 'static,
        F: FnMut(&CancellationToken) -> Result<B, VoiceError> + Send + 'static,
    {
        let (tx, mut rx) = mpsc::channel::<WorkerCommand>(WORKER_QUEUE_CAPACITY);
        let pending_closes = Arc::new(Mutex::new(Vec::<u64>::new()));
        let worker_closes = pending_closes.clone();
        let pending_unload = Arc::new(AtomicBool::new(false));
        let worker_pending_unload = pending_unload.clone();
        let closed = Arc::new(AtomicBool::new(false));
        let worker_closed = closed.clone();
        let rt_handle = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            let mut cached: Option<B> = None;
            let mut active_sessions: HashSet<u64> = HashSet::new();
            let mut unload_waiters: Vec<oneshot::Sender<()>> = Vec::new();
            let mut shutdown_waiters: Vec<oneshot::Sender<()>> = Vec::new();
            let mut shutting_down = false;

            fn ensure_loaded<'a, B, F>(
                cached: &'a mut Option<B>,
                loader: &mut F,
                cancel: &CancellationToken,
                closed: &AtomicBool,
            ) -> Result<&'a mut B, VoiceError>
            where
                F: FnMut(&CancellationToken) -> Result<B, VoiceError>,
            {
                if cached.is_none() {
                    if closed.load(Ordering::Acquire) {
                        return Err(VoiceError::Backend(
                            "Qwen3-ASR worker has been shut down".into(),
                        ));
                    }
                    let loaded = loader(cancel)?;
                    *cached = Some(loaded);
                }
                Ok(cached.as_mut().expect("backend initialized"))
            }

            fn drain_pending_closes<B: Qwen3InferenceBackend>(
                pending: &Mutex<Vec<u64>>,
                cached: &mut Option<B>,
                active_sessions: &mut HashSet<u64>,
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
                for session_id in ids {
                    if active_sessions.remove(&session_id)
                        && let Some(backend) = cached.as_mut()
                    {
                        backend.close_session(session_id);
                    }
                }
            }

            loop {
                let next_cmd = if cached.is_some() && active_sessions.is_empty() {
                    if let Some(timeout) = idle_timeout {
                        match rt_handle.block_on(tokio::time::timeout(timeout, rx.recv())) {
                            Ok(Some(cmd)) => Some(cmd),
                            Ok(None) => None,
                            Err(_) => {
                                drain_pending_closes(
                                    &worker_closes,
                                    &mut cached,
                                    &mut active_sessions,
                                );
                                if active_sessions.is_empty() {
                                    cached = None;
                                    worker_pending_unload.store(false, Ordering::Release);
                                    for waiter in unload_waiters.drain(..) {
                                        let _ = waiter.send(());
                                    }
                                }
                                continue;
                            }
                        }
                    } else {
                        rx.blocking_recv()
                    }
                } else {
                    rx.blocking_recv()
                };

                let Some(cmd) = next_cmd else {
                    break;
                };

                drain_pending_closes(&worker_closes, &mut cached, &mut active_sessions);
                match cmd {
                    WorkerCommand::OpenSession {
                        session_id,
                        language_hint,
                        enable_second_pass,
                        cancel,
                        reply,
                    } => {
                        if cancel.is_cancelled() || reply.is_closed() {
                            let _ = reply.send(Err(VoiceError::SessionCancelled));
                        } else if worker_closed.load(Ordering::Acquire) {
                            let _ = reply.send(Err(VoiceError::Backend(
                                "Qwen3-ASR worker has been shut down".into(),
                            )));
                        } else {
                            let res =
                                ensure_loaded(&mut cached, &mut loader, &cancel, &worker_closed)
                                    .map(|backend| {
                                        backend.open_session(
                                            session_id,
                                            language_hint,
                                            enable_second_pass,
                                        );
                                        active_sessions.insert(session_id);
                                    });
                            if reply.send(res).is_err() {
                                // Caller dropped `start_session()` while OpenSession was running;
                                // remove the session immediately so idle unload never stalls.
                                active_sessions.remove(&session_id);
                                if let Some(backend) = cached.as_mut() {
                                    backend.close_session(session_id);
                                }
                            }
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
                            let res =
                                ensure_loaded(&mut cached, &mut loader, &cancel, &worker_closed)
                                    .and_then(|backend| {
                                        backend.feed_session(session_id, &samples, &cancel)
                                    });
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
                            let res =
                                ensure_loaded(&mut cached, &mut loader, &cancel, &worker_closed)
                                    .and_then(|backend| {
                                        backend.flush_session_endpoint(session_id, &cancel)
                                    });
                            let _ = reply.send(res);
                        }
                    }
                    WorkerCommand::FinishSession {
                        session_id,
                        cancel,
                        reply,
                    } => {
                        if cancel.is_cancelled() {
                            if active_sessions.remove(&session_id)
                                && let Some(backend) = cached.as_mut()
                            {
                                backend.close_session(session_id);
                            }
                            let _ = reply.send(Err(VoiceError::SessionCancelled));
                        } else {
                            let res =
                                ensure_loaded(&mut cached, &mut loader, &cancel, &worker_closed)
                                    .and_then(|backend| {
                                        backend.finish_session(session_id, &cancel)
                                    });
                            let was_active = active_sessions.remove(&session_id);
                            if res.is_err()
                                && was_active
                                && let Some(backend) = cached.as_mut()
                            {
                                backend.close_session(session_id);
                            }
                            let _ = reply.send(res);
                        }
                    }
                    WorkerCommand::DrainCloses => {}
                    WorkerCommand::Unload { reply } => {
                        worker_pending_unload.store(true, Ordering::Release);
                        if let Some(tx) = reply {
                            unload_waiters.push(tx);
                        }
                    }
                    WorkerCommand::Shutdown { reply } => {
                        worker_closed.store(true, Ordering::Release);
                        worker_pending_unload.store(true, Ordering::Release);
                        shutting_down = true;
                        if let Some(tx) = reply {
                            shutdown_waiters.push(tx);
                        }
                    }
                    WorkerCommand::TranscribeBatch {
                        samples,
                        language_hint,
                        cancel,
                        reply,
                    } => {
                        if cancel.is_cancelled() {
                            let _ = reply.send(Err(VoiceError::SessionCancelled));
                        } else if worker_closed.load(Ordering::Acquire) {
                            let _ = reply.send(Err(VoiceError::Backend(
                                "Qwen3-ASR worker has been shut down".into(),
                            )));
                        } else {
                            let res =
                                ensure_loaded(&mut cached, &mut loader, &cancel, &worker_closed)
                                    .and_then(|backend| {
                                        backend.transcribe_pcm16(
                                            &samples,
                                            language_hint.as_deref(),
                                            &cancel,
                                        )
                                    });
                            let _ = reply.send(res);
                        }
                    }
                }
                drain_pending_closes(&worker_closes, &mut cached, &mut active_sessions);
                if active_sessions.is_empty()
                    && (shutting_down || worker_closed.load(Ordering::Acquire))
                {
                    drop(cached.take());
                    worker_pending_unload.store(false, Ordering::Release);
                    for waiter in unload_waiters.drain(..) {
                        let _ = waiter.send(());
                    }
                    for waiter in shutdown_waiters.drain(..) {
                        let _ = waiter.send(());
                    }
                    break;
                }
                if active_sessions.is_empty() && worker_pending_unload.swap(false, Ordering::AcqRel)
                {
                    cached = None;
                    for waiter in unload_waiters.drain(..) {
                        let _ = waiter.send(());
                    }
                }
            }
        });
        Self {
            tx,
            pending_closes,
            pending_unload,
            closed,
            next_session_id: Arc::new(AtomicU64::new(1)),
        }
    }

    pub fn is_worker_alive(&self) -> bool {
        !self.closed.load(Ordering::Acquire) && !self.tx.is_closed()
    }

    /// Ask the worker to drop its resident model weights once no sessions are active.
    ///
    /// Uses an atomic flag paired with a best-effort wakeup so unload requests are never
    /// lost even when the bounded command channel is temporarily full.
    pub fn unload(&self) {
        self.pending_unload.store(true, Ordering::Release);
        let _ = self.tx.try_send(WorkerCommand::Unload { reply: None });
    }

    /// Ask the worker to drop its resident model weights and await confirmation once all
    /// in-flight operations and active sessions have completed.
    pub async fn unload_and_wait(&self) {
        self.pending_unload.store(true, Ordering::Release);
        let (reply_tx, reply_rx) = oneshot::channel();
        if self
            .tx
            .send(WorkerCommand::Unload {
                reply: Some(reply_tx),
            })
            .await
            .is_ok()
        {
            let _ = reply_rx.await;
        }
    }

    /// Permanently mark this worker closed so it drops resident model weights once idle
    /// and never reloads weights for stale `Arc` / cloned handles.
    pub fn shutdown(&self) {
        self.closed.store(true, Ordering::Release);
        self.pending_unload.store(true, Ordering::Release);
        let _ = self.tx.try_send(WorkerCommand::Shutdown { reply: None });
    }

    /// Permanently close this worker, wait until all in-flight operations drain and the
    /// resident backend is dropped, and reject any future `ensure_loaded` attempts from
    /// stale handles that raced with cache eviction.
    pub async fn shutdown_and_wait(&self) {
        self.closed.store(true, Ordering::Release);
        self.pending_unload.store(true, Ordering::Release);
        let (reply_tx, reply_rx) = oneshot::channel();
        if self
            .tx
            .send(WorkerCommand::Shutdown {
                reply: Some(reply_tx),
            })
            .await
            .is_ok()
        {
            let _ = reply_rx.await;
        }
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
        if self.closed.load(Ordering::Acquire) {
            return Err(VoiceError::Backend(
                "Qwen3-ASR worker has been shut down".into(),
            ));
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

/// `VoiceEngine` implementation for on-device `Candle + Qwen3-ASR-0.6B Q8_0`
/// (Apple Silicon Metal GPU or cross-platform CPU).
#[derive(Clone)]
pub struct Qwen3AsrEngine {
    model_id: String,
    device_mode: Qwen3DeviceMode,
    worker: Qwen3AsrWorker,
}

impl Qwen3AsrEngine {
    pub fn from_asset_manager(assets: VoiceAssetManager) -> Self {
        Self::from_asset_manager_for_model(assets, QWEN3_ASR_0_6B_Q8_MODEL_ID)
    }

    pub fn from_asset_manager_for_model(
        assets: VoiceAssetManager,
        model_id: impl Into<String>,
    ) -> Self {
        let model_id = model_id.into();
        let worker = Qwen3AsrWorker::from_asset_manager_for_model(assets, model_id.clone());
        Self {
            model_id,
            device_mode: probe_qwen3_device(),
            worker,
        }
    }

    pub fn from_paths(paths: Qwen3AsrAssetPaths) -> Self {
        Self::from_paths_for_model(QWEN3_ASR_0_6B_Q8_MODEL_ID, paths)
    }

    pub fn from_paths_for_model(model_id: impl Into<String>, paths: Qwen3AsrAssetPaths) -> Self {
        Self {
            model_id: model_id.into(),
            device_mode: probe_qwen3_device(),
            worker: Qwen3AsrWorker::from_paths(paths),
        }
    }

    pub fn from_paths_with_device(paths: Qwen3AsrAssetPaths, device_mode: Qwen3DeviceMode) -> Self {
        Self {
            model_id: QWEN3_ASR_0_6B_Q8_MODEL_ID.into(),
            device_mode,
            worker: Qwen3AsrWorker::from_paths_with_device(paths, device_mode),
        }
    }

    pub fn with_worker(worker: Qwen3AsrWorker) -> Self {
        Self {
            model_id: QWEN3_ASR_0_6B_Q8_MODEL_ID.into(),
            device_mode: probe_qwen3_device(),
            worker,
        }
    }

    pub fn with_worker_and_device(worker: Qwen3AsrWorker, device_mode: Qwen3DeviceMode) -> Self {
        Self {
            model_id: QWEN3_ASR_0_6B_Q8_MODEL_ID.into(),
            device_mode,
            worker,
        }
    }

    pub fn model_id(&self) -> &str {
        &self.model_id
    }

    pub fn device_mode(&self) -> Qwen3DeviceMode {
        self.device_mode
    }

    /// Returns `false` if the underlying blocking inference worker thread has exited or shut down.
    pub fn is_healthy(&self) -> bool {
        self.worker.is_worker_alive()
    }

    /// Release resident GPU/CPU weights on the worker thread once idle.
    pub fn unload(&self) {
        self.worker.unload();
    }

    /// Release resident GPU/CPU weights and wait until the worker thread has dropped the
    /// backend and closed any open GGUF file handles.
    pub async fn unload_and_wait(&self) {
        self.worker.unload_and_wait().await;
    }

    /// Permanently retire this engine's worker so resident weights drop once idle and stale
    /// handles can never reopen model files.
    pub fn shutdown(&self) {
        self.worker.shutdown();
    }

    /// Permanently retire this engine's worker, awaiting backend drop so stale handles that
    /// raced with cache eviction cannot trigger `ensure_loaded()` during asset removal/reinstall.
    pub async fn shutdown_and_wait(&self) {
        self.worker.shutdown_and_wait().await;
    }

    pub async fn transcribe_pcm16(
        &self,
        samples: Vec<i16>,
        language_hint: Option<String>,
        cancel: CancellationToken,
    ) -> Result<String, VoiceError> {
        self.worker
            .transcribe_pcm16(samples, language_hint, cancel)
            .await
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
        self.transcribe_pcm16(samples, language_hint, cancel).await
    }
}

impl VoiceEngine for Qwen3AsrEngine {
    fn engine_id(&self) -> &str {
        &self.model_id
    }

    fn capabilities(&self) -> VoiceEngineCapabilities {
        VoiceEngineCapabilities::local_stream(self.device_mode.backend_tier(), true)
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
            let enable_second_pass = config.enable_second_pass;
            // Hold a RAII SessionLease before awaiting OpenSession so dropping this future
            // at any point — including after the worker completes `reply.send(Ok(()))` and
            // before the next poll — always enqueues an idempotent close and frees
            // `active_sessions`.
            let lease = SessionLease::new(worker.clone(), session_id);
            worker
                .send_command(
                    WorkerCommand::OpenSession {
                        session_id,
                        language_hint: config.language_hint,
                        enable_second_pass,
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
                lease,
                lifecycle,
                cancel,
                enable_second_pass,
                committed_segments: Vec::new(),
                has_unflushed_audio: false,
                utterance_start_samples: 0,
                total_samples: 0,
                latest_partial: None,
            }) as Box<dyn VoiceSession>)
        })
    }
}

/// RAII lease guaranteeing a worker session ID is closed on drop even when
/// `start_session()` is cancelled between `reply.send(Ok(()))` and the caller's next poll.
struct SessionLease {
    worker: Qwen3AsrWorker,
    session_id: u64,
    closed: bool,
}

impl SessionLease {
    fn new(worker: Qwen3AsrWorker, session_id: u64) -> Self {
        Self {
            worker,
            session_id,
            closed: false,
        }
    }

    fn mark_closed(&mut self) {
        self.closed = true;
    }

    fn close_now(&mut self) {
        if !self.closed {
            self.closed = true;
            self.worker.enqueue_close(self.session_id);
        }
    }
}

impl Drop for SessionLease {
    fn drop(&mut self) {
        self.close_now();
    }
}

struct Qwen3AsrSession {
    worker: Qwen3AsrWorker,
    session_id: u64,
    lease: SessionLease,
    lifecycle: VoiceSessionStateMachine,
    cancel: CancellationToken,
    enable_second_pass: bool,
    committed_segments: Vec<String>,
    has_unflushed_audio: bool,
    utterance_start_samples: usize,
    total_samples: usize,
    latest_partial: Option<TranscriptEvent>,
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
        self.lease.close_now();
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
                        self.enable_second_pass,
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
            match tail_res {
                Ok(tail) => {
                    self.lease.mark_closed();
                    let text = self.compose_text(&tail);
                    self.committed_segments.clear();
                    self.has_unflushed_audio = false;
                    self.lifecycle
                        .complete_finish(text, self.enable_second_pass)
                }
                Err(VoiceError::SessionCancelled) => {
                    self.close_worker_session();
                    let _ = self.lifecycle.cancel();
                    Err(VoiceError::SessionCancelled)
                }
                Err(err) => {
                    self.close_worker_session();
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
        fn open_session(
            &mut self,
            session_id: u64,
            _language_hint: Option<String>,
            _enable_second_pass: bool,
        ) {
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

    #[test]
    fn f16_to_f32_matches_ieee754_vectors() {
        assert_eq!(candle_model::f16_to_f32(0x0000), 0.0f32);
        assert_eq!(candle_model::f16_to_f32(0x3c00), 1.0f32);
        assert_eq!(candle_model::f16_to_f32(0xbc00), -1.0f32);
        assert_eq!(candle_model::f16_to_f32(0x4000), 2.0f32);
        assert_eq!(candle_model::f16_to_f32(0x3800), 0.5f32);
        assert!((candle_model::f16_to_f32(0x0001) - 2.0f32.powi(-24)).abs() < 1e-12);
    }

    #[test]
    fn probe_qwen3_support_returns_cross_platform_device_mode() {
        let mode = probe_qwen3_device();
        let label = probe_qwen3_support().expect("Qwen3-ASR must be supported on all platforms");
        assert_eq!(label, mode.label());
        assert_eq!(is_qwen3_metal_supported(), mode.is_metal());
        #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
        assert_eq!(mode, Qwen3DeviceMode::Cpu);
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
        assert_eq!(caps.tier, probe_qwen3_device().backend_tier());
        assert!(caps.streaming);
        assert!(caps.second_pass_refinement);

        let mut session = engine
            .start_session(VoiceSessionConfig {
                enable_second_pass: true,
                ..Default::default()
            })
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
    fn builtin_catalog_and_registry_expose_cross_platform_apache2_qwen3_tier() {
        use crate::dictation::assets::{
            QWEN3_ASR_0_6B_ASSET_IDS, QWEN3_ASR_0_6B_LICENSE, QWEN3_ASR_0_6B_Q8_MODEL_ID,
            VoiceAssetCatalog,
        };
        use crate::dictation::local_asr::{LocalAsrBackendKind, LocalAsrRegistry};

        let catalog = VoiceAssetCatalog::builtin();
        for asset_id in QWEN3_ASR_0_6B_ASSET_IDS {
            let spec = catalog
                .get(asset_id)
                .unwrap_or_else(|| panic!("missing built-in asset '{asset_id}'"));
            spec.validate().expect("built-in Qwen3 spec must validate");
            assert_eq!(spec.license, QWEN3_ASR_0_6B_LICENSE);
            assert_eq!(
                spec.platform, None,
                "Qwen3-ASR assets must be cross-platform (platform: None)"
            );
        }

        let registry = LocalAsrRegistry::builtin();
        let desc = registry
            .get(QWEN3_ASR_0_6B_Q8_MODEL_ID)
            .expect("Qwen3-ASR must be registered in LocalAsrRegistry");
        assert_eq!(desc.backend, LocalAsrBackendKind::CandleQwen3);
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
            {
                let embed_bytes = vec![0u8; 32 * 4];
                let header = serde_json::json!({
                    "thinker.model.embed_tokens.weight": {
                        "dtype": "F32",
                        "shape": [1, 32],
                        "data_offsets": [0, embed_bytes.len()]
                    }
                });
                let header_bytes = serde_json::to_vec(&header).unwrap();
                let mut st = Vec::new();
                st.extend_from_slice(&(header_bytes.len() as u64).to_le_bytes());
                st.extend_from_slice(&header_bytes);
                st.extend_from_slice(&embed_bytes);
                make_spec(
                    QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID,
                    "asr/qwen3-asr-0.6b/model.safetensors",
                    &st,
                )
            },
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
        assert_eq!(
            before.blocked_reason.as_deref(),
            Some("local_assets_not_installed"),
            "Qwen3-ASR must be unblocked across all platforms once assets are installed"
        );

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
        assert!(
            after.ready,
            "Qwen3-ASR must be ready without ONNX Runtime on all platforms: {after:?}"
        );
        assert!(after.assets_ready);
        assert!(!after.ort_ready);

        let derived_gguf = root.path().join(QWEN3_ASR_0_6B_Q8_GGUF_RELATIVE_PATH);
        assert!(
            derived_gguf.exists(),
            "install must have published derived Q8_0 GGUF on all platforms"
        );
        let derived_len = fs::metadata(&derived_gguf).unwrap().len();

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
            removed.freed_bytes >= derived_len,
            "freed_bytes must include reclaimed derived Q8_0 GGUF bytes"
        );
    }

    #[test]
    fn validate_qwen3_q8_gguf_header_rejects_unknown_ggml_type() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("unknown_type.gguf");
        let mut buf = Vec::new();
        buf.extend_from_slice(b"GGUF");
        buf.extend_from_slice(&3u32.to_le_bytes()); // version 3
        buf.extend_from_slice(&1u64.to_le_bytes()); // 1 tensor
        buf.extend_from_slice(&2u64.to_le_bytes()); // 2 metadata kv pairs

        let write_str = |out: &mut Vec<u8>, s: &str| {
            out.extend_from_slice(&(s.len() as u64).to_le_bytes());
            out.extend_from_slice(s.as_bytes());
        };
        // kv 1: general.architecture = "qwen3_asr"
        write_str(&mut buf, "general.architecture");
        buf.extend_from_slice(&8u32.to_le_bytes()); // string type
        write_str(&mut buf, "qwen3_asr");
        // kv 2: qwen3_asr.quant_preset = "q8_0"
        write_str(&mut buf, "qwen3_asr.quant_preset");
        buf.extend_from_slice(&8u32.to_le_bytes()); // string type
        write_str(&mut buf, "q8_0");

        // tensor 0: thinker.model.embed_tokens.weight, 1D [32], UNKNOWN ggml_type=999
        write_str(&mut buf, "thinker.model.embed_tokens.weight");
        buf.extend_from_slice(&1u32.to_le_bytes()); // n_dims
        buf.extend_from_slice(&32u64.to_le_bytes()); // dim[0]
        buf.extend_from_slice(&999u32.to_le_bytes()); // unknown ggml_type
        buf.extend_from_slice(&0u64.to_le_bytes()); // offset
        buf.extend_from_slice(&[0u8; 256]);
        fs::write(&path, &buf).unwrap();

        let err = validate_qwen3_q8_gguf_header(&path, None)
            .expect_err("unknown ggml_type must fail closed");
        assert!(
            err.contains("unsupported ggml_type 999"),
            "unexpected error: {err}"
        );
    }

    #[tokio::test]
    async fn dropped_start_session_does_not_leak_active_sessions_or_block_idle_unload() {
        use std::sync::atomic::AtomicUsize;

        struct DropCountingBackend {
            drops: Arc<AtomicUsize>,
            closed: Arc<Mutex<Vec<u64>>>,
        }
        impl Drop for DropCountingBackend {
            fn drop(&mut self) {
                self.drops.fetch_add(1, Ordering::SeqCst);
            }
        }
        impl Qwen3InferenceBackend for DropCountingBackend {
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
            fn close_session(&mut self, id: u64) {
                self.closed.lock().unwrap().push(id);
            }
            fn transcribe_pcm16(
                &mut self,
                _: &[i16],
                _: Option<&str>,
                _: &CancellationToken,
            ) -> Result<String, VoiceError> {
                Ok("ok".into())
            }
        }

        let drops = Arc::new(AtomicUsize::new(0));
        let closed = Arc::new(Mutex::new(Vec::new()));
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel::<()>();
        let entered_slot = Arc::new(Mutex::new(Some(entered_tx)));
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let release_slot = Arc::new(Mutex::new(Some(release_rx)));

        let d = drops.clone();
        let c = closed.clone();
        let worker = Qwen3AsrWorker::spawn_with_loader_and_idle_timeout(
            move |_cancel| {
                if let Some(tx) = entered_slot.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                if let Some(rx) = release_slot.lock().unwrap().take() {
                    let _ = rx.recv();
                }
                Ok(DropCountingBackend {
                    drops: d.clone(),
                    closed: c.clone(),
                })
            },
            Some(Duration::from_millis(60)),
        );
        let engine = Qwen3AsrEngine::with_worker(worker);

        // Start a session, wait until the worker begins loading, then DROP the future
        // before reply_rx can receive the response.
        {
            let start_fut = engine.start_session(VoiceSessionConfig::default());
            tokio::pin!(start_fut);
            let mut entered_rx = entered_rx;
            tokio::select! {
                _ = &mut start_fut => panic!("start_session should block on loader gate"),
                _ = &mut entered_rx => {}
            }
            // start_fut drops here while OpenSession is executing on the worker.
        }

        // Release the loader so OpenSession completes and observes reply.send().is_err().
        let _ = release_tx.send(());

        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while drops.load(Ordering::SeqCst) == 0 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert_eq!(
            drops.load(Ordering::SeqCst),
            1,
            "idle unload must still drop backend after a cancelled start_session()"
        );
        assert_eq!(
            closed.lock().unwrap().len(),
            1,
            "dropped start_session() must close the session registered on the backend"
        );
    }

    #[tokio::test]
    async fn dropped_start_session_after_worker_reply_ok_still_frees_active_sessions() {
        use std::sync::atomic::AtomicUsize;
        use std::task::{Context, Poll, Waker};

        struct PostReplyBackend {
            opened_tx: Arc<Mutex<Option<tokio::sync::oneshot::Sender<()>>>>,
            drops: Arc<AtomicUsize>,
            closed: Arc<Mutex<Vec<u64>>>,
        }
        impl Drop for PostReplyBackend {
            fn drop(&mut self) {
                self.drops.fetch_add(1, Ordering::SeqCst);
            }
        }
        impl Qwen3InferenceBackend for PostReplyBackend {
            fn open_session(&mut self, _: u64, _: Option<String>, _: bool) {
                if let Some(tx) = self.opened_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
            }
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
            fn close_session(&mut self, id: u64) {
                self.closed.lock().unwrap().push(id);
            }
            fn transcribe_pcm16(
                &mut self,
                _: &[i16],
                _: Option<&str>,
                _: &CancellationToken,
            ) -> Result<String, VoiceError> {
                Ok("ok".into())
            }
        }

        let drops = Arc::new(AtomicUsize::new(0));
        let closed = Arc::new(Mutex::new(Vec::new()));
        let (opened_tx, opened_rx) = tokio::sync::oneshot::channel::<()>();
        let opened_slot = Arc::new(Mutex::new(Some(opened_tx)));

        let d = drops.clone();
        let c = closed.clone();
        let o = opened_slot.clone();
        let worker = Qwen3AsrWorker::spawn_with_loader_and_idle_timeout(
            move |_cancel| {
                Ok(PostReplyBackend {
                    opened_tx: o.clone(),
                    drops: d.clone(),
                    closed: c.clone(),
                })
            },
            Some(Duration::from_millis(60)),
        );
        let engine = Qwen3AsrEngine::with_worker(worker);

        {
            let mut start_fut = engine.start_session(VoiceSessionConfig::default());
            let waker = Waker::noop();
            let mut cx = Context::from_waker(waker);
            // Poll once so OpenSession is queued on worker.tx and future suspends on reply_rx.
            assert!(matches!(start_fut.as_mut().poll(&mut cx), Poll::Pending));
            // Wait until the worker executes open_session AND completes reply.send(Ok(())).
            opened_rx.await.unwrap();
            tokio::time::sleep(Duration::from_millis(25)).await;
            // Drop start_fut WITHOUT polling again: SessionLease::drop must enqueue close.
        }

        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while drops.load(Ordering::SeqCst) == 0 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert_eq!(
            drops.load(Ordering::SeqCst),
            1,
            "SessionLease must free active_sessions when start_session() is dropped after reply.send(Ok(()))"
        );
        assert_eq!(closed.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn unload_succeeds_even_when_bounded_command_channel_is_full() {
        use std::sync::atomic::AtomicUsize;

        struct GateBackend {
            drops: Arc<AtomicUsize>,
            entered: Arc<Mutex<Option<tokio::sync::oneshot::Sender<()>>>>,
            release: Arc<Mutex<Option<std::sync::mpsc::Receiver<()>>>>,
        }
        impl Drop for GateBackend {
            fn drop(&mut self) {
                self.drops.fetch_add(1, Ordering::SeqCst);
            }
        }
        impl Qwen3InferenceBackend for GateBackend {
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
                if let Some(tx) = self.entered.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                if let Some(rx) = self.release.lock().unwrap().take() {
                    let _ = rx.recv();
                }
                Ok("ok".into())
            }
        }

        let drops = Arc::new(AtomicUsize::new(0));
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel::<()>();
        let entered_slot = Arc::new(Mutex::new(Some(entered_tx)));
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let release_slot = Arc::new(Mutex::new(Some(release_rx)));

        let d = drops.clone();
        let e = entered_slot.clone();
        let r = release_slot.clone();
        let worker = Qwen3AsrWorker::spawn_with_loader_and_idle_timeout(
            move |_cancel| {
                Ok(GateBackend {
                    drops: d.clone(),
                    entered: e.clone(),
                    release: r.clone(),
                })
            },
            None, // disable idle timeout so only explicit unload() can drop the backend
        );

        // Occupy the worker with one in-flight TranscribeBatch.
        let w0 = worker.clone();
        let first_task = tokio::spawn(async move {
            w0.transcribe_pcm16(vec![1i16; 160], None, CancellationToken::new())
                .await
        });
        entered_rx.await.unwrap();

        // Saturate all 32 slots of the bounded command channel.
        let mut filler_rxs = Vec::new();
        for _ in 0..WORKER_QUEUE_CAPACITY {
            let (tx, rx) = oneshot::channel();
            worker
                .tx
                .try_send(WorkerCommand::TranscribeBatch {
                    samples: vec![1i16; 160],
                    language_hint: None,
                    cancel: CancellationToken::new(),
                    reply: tx,
                })
                .expect("queue slot must accept command");
            filler_rxs.push(rx);
        }
        assert_eq!(worker.tx.capacity(), 0, "command queue must be 100% full");

        // Call unload() while the bounded channel is completely full.
        worker.unload();

        // Release the blocked command and drain queued commands.
        let _ = release_tx.send(());
        first_task.await.unwrap().unwrap();
        for rx in filler_rxs {
            rx.await.unwrap().unwrap();
        }

        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while drops.load(Ordering::SeqCst) == 0 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            drops.load(Ordering::SeqCst) >= 1,
            "unload() must not be lost when bounded channel is full"
        );
    }

    #[tokio::test]
    async fn shutdown_and_wait_permanently_prevents_stale_handle_from_reopening_backend() {
        use std::sync::atomic::AtomicUsize;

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
                Ok("hello".into())
            }
        }

        let l = loads.clone();
        let d = drops.clone();
        let worker = Qwen3AsrWorker::spawn_with_loader_and_idle_timeout(
            move |_cancel| {
                l.fetch_add(1, Ordering::SeqCst);
                Ok(CountingBackend { drops: d.clone() })
            },
            None,
        );
        let engine = Qwen3AsrEngine::with_worker(worker);
        // Clone a stale handle before shutdown (simulating a concurrent transcribe_local_wav).
        let stale_handle = engine.clone();

        // Warm the backend once.
        let text = engine
            .transcribe_pcm16(vec![1i16; 160], None, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(text, "hello");
        assert_eq!(loads.load(Ordering::SeqCst), 1);
        assert_eq!(drops.load(Ordering::SeqCst), 0);

        // Permanently shut down and wait for backend drop.
        engine.shutdown_and_wait().await;
        assert_eq!(drops.load(Ordering::SeqCst), 1);
        assert!(!engine.is_healthy());
        assert!(!stale_handle.is_healthy());

        // Subsequent batch or streaming calls through the stale handle must fail without
        // ever calling the loader again.
        let err = stale_handle
            .transcribe_pcm16(vec![1i16; 160], None, CancellationToken::new())
            .await
            .unwrap_err();
        assert!(matches!(err, VoiceError::Backend(msg) if msg.contains("shut down")));
        let session_err = match stale_handle
            .start_session(VoiceSessionConfig::default())
            .await
        {
            Ok(_) => panic!("stale handle start_session must fail after shutdown_and_wait"),
            Err(err) => err,
        };
        assert!(matches!(session_err, VoiceError::Backend(msg) if msg.contains("shut down")));
        assert_eq!(
            loads.load(Ordering::SeqCst),
            1,
            "stale handle must never re-trigger loader / reopen GGUF after shutdown_and_wait"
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

    #[tokio::test]
    #[ignore = "requires local Qwen3-ASR Q8_0 GGUF assets (MAKA_QWEN3_MODEL_DIR, MAKA_QWEN3_GGUF_PATH) and MAKA_SMOKE_WAV"]
    async fn real_cpu_qwen3_asr_q8_smoke_test() {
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
            q8_gguf_path: gguf_path,
            source_weights_sha256: None,
        };

        let engine = Qwen3AsrEngine::from_paths_with_device(paths, Qwen3DeviceMode::Cpu);
        assert_eq!(engine.capabilities().tier, VoiceBackendTier::QualityCpu);

        let t_cold = Instant::now();
        let batch_text = engine
            .transcribe_wav(wav_bytes.clone(), None, CancellationToken::new())
            .await
            .unwrap();
        let cold_batch_ms = t_cold.elapsed().as_secs_f64() * 1000.0;
        println!("CPU_COLD_LOAD_PLUS_BATCH_MS={cold_batch_ms:.2}");
        println!("CPU_BATCH_TEXT={batch_text}");
        assert!(
            !batch_text.trim().is_empty(),
            "CPU batch transcript must be non-empty"
        );

        let t_warm = Instant::now();
        let warm_text = engine
            .transcribe_wav(wav_bytes, Some("zh-CN".into()), CancellationToken::new())
            .await
            .unwrap();
        let warm_batch_ms = t_warm.elapsed().as_secs_f64() * 1000.0;
        println!("CPU_WARM_BATCH_ZH_MS={warm_batch_ms:.2}");
        println!("CPU_BATCH_ZH_TEXT={warm_text}");
        assert!(
            !warm_text.trim().is_empty(),
            "CPU warm zh-CN transcript must be non-empty"
        );

        let short_samples = &pcm16[..pcm16.len().min(16_000 * 6)];
        let mut session = engine
            .start_session(VoiceSessionConfig {
                language_hint: Some("zh-CN".into()),
                ..Default::default()
            })
            .await
            .unwrap();
        let mut partials = 0usize;
        for chunk in short_samples.chunks(candle_model::CPU_STREAMING_CHUNK_SAMPLES) {
            let evs = session
                .push_audio(AudioChunk::pcm_16khz_mono(chunk.to_vec(), None).unwrap())
                .await
                .unwrap();
            partials += evs.len();
        }
        let t_stop = Instant::now();
        let fin = session.finish().await.unwrap();
        let stop_ms = t_stop.elapsed().as_secs_f64() * 1000.0;
        let stream_text = match fin {
            TranscriptEvent::Final { text, .. } => text,
            other => panic!("expected Final event, got {other:?}"),
        };
        println!("CPU_STREAM_PARTIALS={partials} CPU_STOP_TO_FINAL_MS={stop_ms:.2}");
        println!("CPU_STREAM_TEXT={stream_text}");
        assert!(
            !stream_text.trim().is_empty(),
            "CPU streaming transcript must be non-empty"
        );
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

        // 3. Streaming with explicit language_hint ("zh-CN") past chunk 3 prefix reuse (P1-1 regression).
        let short_samples = &pcm16[..pcm16.len().min(16_000 * 5)];
        let zh_cfg = VoiceSessionConfig {
            language_hint: Some("zh-CN".into()),
            ..Default::default()
        };
        let mut zh_session = engine.start_session(zh_cfg).await.unwrap();
        let mut zh_partials = 0usize;
        for chunk in short_samples.chunks(12_800) {
            let evs = zh_session
                .push_audio(AudioChunk::pcm_16khz_mono(chunk.to_vec(), None).unwrap())
                .await
                .unwrap();
            zh_partials += evs.len();
        }
        let t_zh_stop = Instant::now();
        let zh_final = zh_session.finish().await.unwrap();
        let zh_stop_ms = t_zh_stop.elapsed().as_secs_f64() * 1000.0;
        let zh_text = match zh_final {
            TranscriptEvent::Final { text, .. } => text,
            other => panic!("expected Final event, got {other:?}"),
        };
        println!("STREAM_ZH_PARTIALS={zh_partials} STREAM_ZH_STOP_TO_FINAL_MS={zh_stop_ms:.2}");
        println!("STREAM_ZH_FINAL_TEXT={zh_text}");
        assert!(
            zh_partials >= 4 && zh_text.contains("Rust") && zh_text.contains("语音"),
            "Expected valid Chinese+English streaming transcript with language_hint past chunk 3, got: {zh_text}"
        );

        // 4. Short (~5s) warm batch WAV measurement matching the real Workbench dictationTranscribe entry point.
        let mut short_wav = Vec::with_capacity(44 + short_samples.len() * 2);
        let data_bytes = (short_samples.len() * 2) as u32;
        short_wav.extend_from_slice(b"RIFF");
        short_wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        short_wav.extend_from_slice(b"WAVEfmt ");
        short_wav.extend_from_slice(&16u32.to_le_bytes());
        short_wav.extend_from_slice(&1u16.to_le_bytes());
        short_wav.extend_from_slice(&1u16.to_le_bytes());
        short_wav.extend_from_slice(&16_000u32.to_le_bytes());
        short_wav.extend_from_slice(&32_000u32.to_le_bytes());
        short_wav.extend_from_slice(&2u16.to_le_bytes());
        short_wav.extend_from_slice(&16u16.to_le_bytes());
        short_wav.extend_from_slice(b"data");
        short_wav.extend_from_slice(&data_bytes.to_le_bytes());
        for &s in short_samples {
            short_wav.extend_from_slice(&s.to_le_bytes());
        }
        let t_short_batch = Instant::now();
        let short_batch_text = engine
            .transcribe_wav(short_wav, Some("zh-CN".into()), CancellationToken::new())
            .await
            .unwrap();
        let short_batch_ms = t_short_batch.elapsed().as_secs_f64() * 1000.0;
        println!("WORKBENCH_BATCH_5S_MS={short_batch_ms:.2}");
        println!("WORKBENCH_BATCH_5S_TEXT={short_batch_text}");
        assert!(
            short_batch_text.contains("Rust"),
            "Expected Rust in 5s Workbench batch transcript, got: {short_batch_text}"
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
            fn open_session(
                &mut self,
                _session_id: u64,
                _language_hint: Option<String>,
                _enable_second_pass: bool,
            ) {
            }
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
            fn open_session(
                &mut self,
                _session_id: u64,
                _language_hint: Option<String>,
                _enable_second_pass: bool,
            ) {
            }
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

    #[tokio::test]
    async fn finish_error_always_closes_worker_session_without_leak() {
        struct FailingFinishBackend {
            closed: Arc<Mutex<Vec<u64>>>,
        }
        impl Qwen3InferenceBackend for FailingFinishBackend {
            fn open_session(
                &mut self,
                _session_id: u64,
                _language_hint: Option<String>,
                _enable_second_pass: bool,
            ) {
            }
            fn feed_session(
                &mut self,
                _session_id: u64,
                _samples_pcm16: &[i16],
                _cancel: &CancellationToken,
            ) -> Result<Option<String>, VoiceError> {
                Ok(Some("partial".into()))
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
                Err(VoiceError::SessionCancelled)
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
                Ok(String::new())
            }
        }

        let closed = Arc::new(Mutex::new(Vec::new()));
        let closed_worker = closed.clone();
        let worker = Qwen3AsrWorker::spawn_with_loader(move |_cancel| {
            Ok(FailingFinishBackend {
                closed: closed_worker.clone(),
            })
        });
        let engine = Qwen3AsrEngine::with_worker(worker.clone());

        let mut session = engine
            .start_session(VoiceSessionConfig::default())
            .await
            .unwrap();
        let _ = session
            .push_audio(AudioChunk::pcm_16khz_mono(vec![10; 1600], None).unwrap())
            .await
            .unwrap();
        let err = session.finish().await.unwrap_err();
        assert!(matches!(err, VoiceError::SessionCancelled));
        drop(session);

        // Flush a roundtrip so the worker drains pending_closes.
        let _ = worker
            .transcribe_pcm16(vec![1; 16], None, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(
            *closed.lock().unwrap(),
            vec![1],
            "cancelled finish() must close the worker session rather than leaking EncoderCache"
        );
    }

    #[tokio::test]
    async fn session_respects_enable_second_pass_flag() {
        let closed = Arc::new(Mutex::new(Vec::new()));
        let closed_worker = closed.clone();
        let worker = Qwen3AsrWorker::spawn_with_loader(move |_| {
            Ok(ScriptedQwen3Backend::new(closed_worker.clone()))
        });
        let engine = Qwen3AsrEngine::with_worker(worker);

        let cfg = VoiceSessionConfig {
            enable_second_pass: false,
            ..Default::default()
        };
        let mut session = engine.start_session(cfg).await.unwrap();
        let _ = session
            .push_audio(AudioChunk::pcm_16khz_mono(vec![10; 1600], None).unwrap())
            .await
            .unwrap();
        let ep = session.flush_endpoint().await.unwrap().unwrap();
        match ep {
            TranscriptEvent::Endpoint { refined, .. } => assert!(!refined),
            other => panic!("expected Endpoint, got {other:?}"),
        }
        let _ = session
            .push_audio(AudioChunk::pcm_16khz_mono(vec![10; 1600], None).unwrap())
            .await
            .unwrap();
        let fin = session.finish().await.unwrap();
        match fin {
            TranscriptEvent::Final { refined, .. } => assert!(!refined),
            other => panic!("expected Final, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn worker_unloads_backend_after_idle_timeout_and_reloads_on_demand() {
        use std::sync::atomic::AtomicUsize;

        struct CountingBackend {
            drops: Arc<AtomicUsize>,
        }
        impl Drop for CountingBackend {
            fn drop(&mut self) {
                self.drops.fetch_add(1, Ordering::SeqCst);
            }
        }
        impl Qwen3InferenceBackend for CountingBackend {
            fn open_session(
                &mut self,
                _session_id: u64,
                _language_hint: Option<String>,
                _enable_second_pass: bool,
            ) {
            }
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
                Ok("ok".into())
            }
        }

        let loads = Arc::new(AtomicUsize::new(0));
        let drops = Arc::new(AtomicUsize::new(0));
        let loads_w = loads.clone();
        let drops_w = drops.clone();

        let worker = Qwen3AsrWorker::spawn_with_loader_and_idle_timeout(
            move |_| {
                loads_w.fetch_add(1, Ordering::SeqCst);
                Ok(CountingBackend {
                    drops: drops_w.clone(),
                })
            },
            Some(Duration::from_millis(40)),
        );

        let _ = worker
            .transcribe_pcm16(vec![1; 16], None, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(loads.load(Ordering::SeqCst), 1);

        // Wait for idle timeout to unload the backend.
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while drops.load(Ordering::SeqCst) == 0 && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert_eq!(
            drops.load(Ordering::SeqCst),
            1,
            "idle worker must unload resident backend weights"
        );

        // Next call reloads on demand.
        let _ = worker
            .transcribe_pcm16(vec![1; 16], None, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(loads.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn unload_and_wait_blocks_until_active_session_closes_and_drops_backend() {
        use std::sync::atomic::AtomicUsize;

        struct DropSignalBackend {
            drops: Arc<AtomicUsize>,
        }
        impl Drop for DropSignalBackend {
            fn drop(&mut self) {
                self.drops.fetch_add(1, Ordering::SeqCst);
            }
        }
        impl Qwen3InferenceBackend for DropSignalBackend {
            fn open_session(
                &mut self,
                _session_id: u64,
                _language_hint: Option<String>,
                _enable_second_pass: bool,
            ) {
            }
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
                Ok("done".into())
            }
            fn close_session(&mut self, _session_id: u64) {}
            fn transcribe_pcm16(
                &mut self,
                _samples_pcm16: &[i16],
                _language_hint: Option<&str>,
                _cancel: &CancellationToken,
            ) -> Result<String, VoiceError> {
                Ok("ok".into())
            }
        }

        let drops = Arc::new(AtomicUsize::new(0));
        let drops_w = drops.clone();
        let worker = Qwen3AsrWorker::spawn_with_loader(move |_| {
            Ok(DropSignalBackend {
                drops: drops_w.clone(),
            })
        });
        let engine = Qwen3AsrEngine::with_worker(worker);

        let mut session = engine
            .start_session(VoiceSessionConfig::default())
            .await
            .unwrap();
        assert_eq!(drops.load(Ordering::SeqCst), 0);

        let unload_done = Arc::new(AtomicBool::new(false));
        let unload_done_bg = unload_done.clone();
        let engine_bg = engine.clone();
        let unload_task = tokio::spawn(async move {
            engine_bg.unload_and_wait().await;
            unload_done_bg.store(true, Ordering::SeqCst);
        });

        // While the session is active, unload_and_wait must wait and keep backend alive.
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(!unload_done.load(Ordering::SeqCst));
        assert_eq!(drops.load(Ordering::SeqCst), 0);

        // Finishing the session lets the worker drop the backend and wake unload_and_wait.
        let _ = session
            .push_audio(AudioChunk::pcm_16khz_mono(vec![10i16; 160], None).unwrap())
            .await
            .unwrap();
        let _ = session.finish().await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), unload_task)
            .await
            .expect("unload_and_wait must resolve once active session finishes")
            .unwrap();
        assert!(unload_done.load(Ordering::SeqCst));
        assert_eq!(
            drops.load(Ordering::SeqCst),
            1,
            "backend must already be dropped before unload_and_wait returns"
        );
    }

    #[tokio::test]
    async fn unload_and_wait_waits_for_in_flight_batch_and_drops_backend() {
        use std::sync::atomic::AtomicUsize;

        struct BlockingBatchBackend {
            entered_tx: Mutex<Option<oneshot::Sender<()>>>,
            release_rx: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
            drops: Arc<AtomicUsize>,
        }
        impl Drop for BlockingBatchBackend {
            fn drop(&mut self) {
                self.drops.fetch_add(1, Ordering::SeqCst);
            }
        }
        impl Qwen3InferenceBackend for BlockingBatchBackend {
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
                if let Some(tx) = self.entered_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                if let Some(rx) = self.release_rx.lock().unwrap().take() {
                    let _ = rx.recv_timeout(Duration::from_secs(5));
                }
                Ok("batch-done".into())
            }
        }

        let (entered_tx, entered_rx) = oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let drops = Arc::new(AtomicUsize::new(0));
        let entered_holder = Arc::new(Mutex::new(Some(entered_tx)));
        let release_holder = Arc::new(Mutex::new(Some(release_rx)));
        let drops_w = drops.clone();

        let worker = Qwen3AsrWorker::spawn_with_loader(move |_| {
            Ok(BlockingBatchBackend {
                entered_tx: Mutex::new(entered_holder.lock().unwrap().take()),
                release_rx: Mutex::new(release_holder.lock().unwrap().take()),
                drops: drops_w.clone(),
            })
        });

        let w_batch = worker.clone();
        let batch_task = tokio::spawn(async move {
            w_batch
                .transcribe_pcm16(vec![1; 16], None, CancellationToken::new())
                .await
        });
        entered_rx.await.unwrap();

        let w_unload = worker.clone();
        let unload_done = Arc::new(AtomicBool::new(false));
        let unload_done_bg = unload_done.clone();
        let unload_task = tokio::spawn(async move {
            w_unload.unload_and_wait().await;
            unload_done_bg.store(true, Ordering::SeqCst);
        });

        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(!unload_done.load(Ordering::SeqCst));
        assert_eq!(drops.load(Ordering::SeqCst), 0);

        release_tx.send(()).unwrap();
        assert_eq!(batch_task.await.unwrap().unwrap(), "batch-done");
        tokio::time::timeout(Duration::from_secs(2), unload_task)
            .await
            .expect("unload_and_wait must resolve after in-flight batch completes")
            .unwrap();
        assert_eq!(
            drops.load(Ordering::SeqCst),
            1,
            "backend must be dropped before unload_and_wait resolves"
        );
    }

    #[test]
    fn qwen3_1_7b_config_parses_dynamic_encoder_and_decoder_dimensions() {
        let dir = tempfile::TempDir::new().unwrap();
        let cfg_path = dir.path().join("config.json");
        fs::write(
            &cfg_path,
            r#"{
              "thinker_config": {
                "audio_token_id": 151676,
                "audio_start_token_id": 151669,
                "audio_end_token_id": 151670,
                "audio_config": {
                  "d_model": 1024,
                  "encoder_layers": 24,
                  "encoder_attention_heads": 16,
                  "encoder_ffn_dim": 4096,
                  "num_mel_bins": 128,
                  "max_source_positions": 1500,
                  "n_window": 50,
                  "n_window_infer": 800,
                  "conv_chunksize": 500,
                  "output_dim": 2048
                },
                "text_config": {
                  "vocab_size": 151936,
                  "hidden_size": 2048,
                  "intermediate_size": 6144,
                  "num_hidden_layers": 28,
                  "num_attention_heads": 16,
                  "num_key_value_heads": 8,
                  "head_dim": 128,
                  "rms_norm_eps": 1e-6,
                  "rope_theta": 1000000.0,
                  "rope_scaling": {
                    "mrope_interleaved": true,
                    "mrope_section": [24, 20, 20]
                  }
                }
              }
            }"#,
        )
        .unwrap();

        let cfg = Qwen3AsrConfig::from_file(&cfg_path).expect("parse 1.7B config");
        assert_eq!(cfg.thinker_config.audio_config.d_model, 1024);
        assert_eq!(cfg.thinker_config.audio_config.encoder_layers, 24);
        assert_eq!(cfg.thinker_config.audio_config.encoder_attention_heads, 16);
        assert_eq!(cfg.thinker_config.audio_config.encoder_ffn_dim, 4096);
        assert_eq!(cfg.thinker_config.audio_config.output_dim, 2048);
        assert_eq!(cfg.thinker_config.text_config.hidden_size, 2048);
        assert_eq!(cfg.thinker_config.text_config.intermediate_size, 6144);
        assert_eq!(cfg.thinker_config.text_config.num_hidden_layers, 28);
        assert_eq!(cfg.thinker_config.text_config.num_attention_heads, 16);
        assert_eq!(cfg.thinker_config.text_config.num_key_value_heads, 8);
        assert_eq!(cfg.thinker_config.text_config.head_dim, 128);
        assert_eq!(
            cfg.thinker_config.text_config.mrope_section(),
            vec![24, 20, 20]
        );
        assert!(cfg.thinker_config.text_config.mrope_interleaved());
    }

    #[test]
    fn quantize_safetensors_shards_combines_multiple_shards_and_rejects_duplicates() {
        let dir = tempfile::TempDir::new().unwrap();
        let write_shard = |name: &str, entries: &[(&str, Vec<usize>, Vec<f32>)]| -> PathBuf {
            let mut header = serde_json::Map::new();
            let mut data = Vec::<u8>::new();
            for (tensor_name, shape, values) in entries {
                let start = data.len();
                for v in values {
                    data.extend_from_slice(&v.to_le_bytes());
                }
                let end = data.len();
                header.insert(
                    (*tensor_name).to_owned(),
                    serde_json::json!({
                        "dtype": "F32",
                        "shape": shape,
                        "data_offsets": [start, end],
                    }),
                );
            }
            let header_bytes = serde_json::to_vec(&header).unwrap();
            let mut raw = Vec::new();
            raw.extend_from_slice(&(header_bytes.len() as u64).to_le_bytes());
            raw.extend_from_slice(&header_bytes);
            raw.extend_from_slice(&data);
            let p = dir.path().join(name);
            fs::write(&p, raw).unwrap();
            p
        };

        let shard1 = write_shard(
            "model-00001-of-00002.safetensors",
            &[
                (
                    "thinker.model.embed_tokens.weight",
                    vec![2, 32],
                    vec![0.25; 64],
                ),
                ("thinker.lm_head.weight", vec![2, 32], vec![0.5; 64]),
            ],
        );
        let shard2 = write_shard(
            "model-00002-of-00002.safetensors",
            &[("thinker.model.norm.weight", vec![32], vec![1.0; 32])],
        );

        let out_gguf = dir.path().join("qwen3-asr-1.7b-q8_0.gguf");
        let out_sha = dir.path().join("qwen3-asr-1.7b-q8_0.gguf.sha256");
        let combined_sha = crate::dictation::assets::qwen3_combined_source_sha256(&[
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        ]);

        candle_model::quantize_safetensors_shards_to_q8_gguf(
            &[shard1.as_path(), shard2.as_path()],
            &out_gguf,
            Some(&out_sha),
            Some(&combined_sha),
            &CancellationToken::new(),
            None,
        )
        .expect("multi-shard quantization must succeed");

        validate_qwen3_q8_gguf_header(&out_gguf, Some(&combined_sha))
            .expect("derived GGUF must pass header and combined source_sha256 validation");
        assert!(out_sha.is_file());

        // Duplicate tensor key across shards must fail closed.
        let dup_shard = write_shard(
            "dup.safetensors",
            &[("thinker.model.norm.weight", vec![32], vec![1.0; 32])],
        );
        let err = candle_model::quantize_safetensors_shards_to_q8_gguf(
            &[shard2.as_path(), dup_shard.as_path()],
            &dir.path().join("dup.gguf"),
            None,
            None,
            &CancellationToken::new(),
            None,
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("Duplicate safetensors tensor"),
            "unexpected error: {err}"
        );
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[tokio::test]
    #[ignore = "requires local Qwen3-ASR-1.7B weights in MAKA_QWEN3_17B_ASSETS_ROOT and MAKA_SMOKE_WAV"]
    async fn real_metal_qwen3_asr_1_7b_q8_smoke_test() {
        use crate::dictation::assets::{
            QWEN3_ASR_1_7B_Q8_GGUF_RELATIVE_PATH, QWEN3_ASR_1_7B_Q8_GGUF_SHA256_RELATIVE_PATH,
            QWEN3_ASR_1_7B_Q8_MODEL_ID, QWEN3_ASR_1_7B_WEIGHTS_1_RELATIVE_PATH,
            QWEN3_ASR_1_7B_WEIGHTS_1_SHA256, QWEN3_ASR_1_7B_WEIGHTS_2_RELATIVE_PATH,
            QWEN3_ASR_1_7B_WEIGHTS_2_SHA256, qwen3_combined_source_sha256,
        };
        use std::time::Instant;

        let assets_root = PathBuf::from(
            std::env::var("MAKA_QWEN3_17B_ASSETS_ROOT")
                .expect("set MAKA_QWEN3_17B_ASSETS_ROOT to VoiceAssetManager root"),
        );
        let wav_path = PathBuf::from(
            std::env::var("MAKA_SMOKE_WAV").expect("set MAKA_SMOKE_WAV to 16kHz mono WAV fixture"),
        );
        let gguf_path = assets_root.join(QWEN3_ASR_1_7B_Q8_GGUF_RELATIVE_PATH);
        let sha_path = assets_root.join(QWEN3_ASR_1_7B_Q8_GGUF_SHA256_RELATIVE_PATH);
        let combined_sha = qwen3_combined_source_sha256(&[
            QWEN3_ASR_1_7B_WEIGHTS_1_SHA256,
            QWEN3_ASR_1_7B_WEIGHTS_2_SHA256,
        ]);

        if !candle_model::is_valid_q8_gguf(&gguf_path, Some(&combined_sha)) {
            let shard1 = assets_root.join(QWEN3_ASR_1_7B_WEIGHTS_1_RELATIVE_PATH);
            let shard2 = assets_root.join(QWEN3_ASR_1_7B_WEIGHTS_2_RELATIVE_PATH);
            let t_quant = Instant::now();
            candle_model::quantize_safetensors_shards_to_q8_gguf(
                &[shard1.as_path(), shard2.as_path()],
                &gguf_path,
                Some(&sha_path),
                Some(&combined_sha),
                &CancellationToken::new(),
                None,
            )
            .expect("quantize 1.7B shards to Q8_0 GGUF");
            println!(
                "QUANTIZE_1_7B_MS={:.2}",
                t_quant.elapsed().as_secs_f64() * 1000.0
            );
        }

        let gguf_bytes = fs::metadata(&gguf_path).unwrap().len();
        println!(
            "DERIVED_1_7B_GGUF_BYTES={gguf_bytes} ({:.3} GiB / {:.2} GB)",
            gguf_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
            gguf_bytes as f64 / 1_000_000_000.0
        );

        let manager = VoiceAssetManager::for_local_reads(assets_root);
        let paths = resolve_qwen3_asset_paths_for_model(&manager, QWEN3_ASR_1_7B_Q8_MODEL_ID)
            .expect("resolve verified 1.7B paths via VoiceAssetManager");

        let wav_bytes = fs::read(&wav_path).expect("read smoke WAV");
        let pcm16 = decode_wav_to_16khz_mono_pcm16(&wav_bytes).expect("decode smoke WAV");
        let audio_sec = pcm16.len() as f64 / 16_000.0;
        println!("AUDIO_DURATION_SEC={audio_sec:.3}");

        let engine = Qwen3AsrEngine::from_paths_for_model(QWEN3_ASR_1_7B_Q8_MODEL_ID, paths);
        assert_eq!(engine.model_id(), QWEN3_ASR_1_7B_Q8_MODEL_ID);
        assert_eq!(engine.device_mode(), Qwen3DeviceMode::Metal);

        let t_cold = Instant::now();
        let cold_text = engine
            .transcribe_wav(wav_bytes.clone(), None, CancellationToken::new())
            .await
            .expect("cold Metal 1.7B transcription");
        let cold_ms = t_cold.elapsed().as_secs_f64() * 1000.0;
        println!("COLD_LOAD_PLUS_BATCH_MS={cold_ms:.2}");
        println!("COLD_TEXT={cold_text}");
        assert!(!cold_text.trim().is_empty(), "transcript must be non-empty");

        let t_warm = Instant::now();
        let warm_text = engine
            .transcribe_wav(
                wav_bytes.clone(),
                Some("zh-CN".into()),
                CancellationToken::new(),
            )
            .await
            .expect("warm Metal 1.7B zh-CN transcription");
        let warm_ms = t_warm.elapsed().as_secs_f64() * 1000.0;
        let rtf = (warm_ms / 1000.0) / audio_sec;
        println!("WARM_BATCH_ZH_MS={warm_ms:.2}");
        println!("WARM_RTF={rtf:.4}");
        println!("WARM_ZH_TEXT={warm_text}");
        assert!(
            warm_text.contains("Rust")
                && warm_text.contains("Metal")
                && warm_text.contains("SQLite"),
            "Expected bilingual technical terms in 1.7B transcript, got: {warm_text}"
        );

        // Print current process RSS via ps for real Apple Silicon memory telemetry.
        if let Ok(out) = std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", &std::process::id().to_string()])
            .output()
            && let Ok(kb) = String::from_utf8_lossy(&out.stdout).trim().parse::<u64>()
        {
            println!("RESIDENT_RSS_MB={:.1}", kb as f64 / 1024.0);
        }
    }
}
