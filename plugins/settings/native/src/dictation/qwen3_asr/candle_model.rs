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

//! Cross-platform Q8_0 inference backend for Qwen3-ASR-0.6B powered by Candle.
//!
//! Automatically selects Apple Silicon Metal GPU on `aarch64-apple-darwin` when available
//! and falls back to multi-threaded CPU execution on Windows, Linux, Intel Mac, or headless hosts.
//! Incorporates:
//! - Atomic local `model.safetensors` -> `qwen3-asr-0.6b-q8_0.gguf` quantization cache
//! - Row-level Q8_0 `embed_tokens` lookup via cross-platform positional reads (`read_exact_at`),
//!   eliminating ~622 MB of redundant F32 embedding memory while preserving bit-exact dequantization
//! - Device-appropriate `AudioEncoder` precision (F16 on Metal GPU, native F32 on CPU)
//! - Incremental `AudioEncoder` attention-window caching (`EncoderCache`)
//! - Precomputed 4D MRoPE tables, last-token `lm_head` prefill, mask-free 1-token decode,
//!   and decoupled streaming/final stable Token-ID prefix reuse with CPU backlog coalescing.

use super::mel::Qwen3MelExtractor;
use super::tokenizer::{
    ASR_TEXT_SEP_TOKEN_ID, ENDOFTEXT_TOKEN_ID, IM_END_TOKEN_ID, IM_START_TOKEN_ID, Qwen3Tokenizer,
    TOK_ASSISTANT, TOK_NEWLINE, TOK_SYSTEM, TOK_USER, normalize_qwen3_language_hint,
};
use super::{
    AudioEncoderConfig, Qwen3AsrAssetPaths, Qwen3AsrConfig, Qwen3DeviceMode, TextDecoderConfig,
};
use crate::dictation::streaming::VoiceError;
use candle_core::quantized::{GgmlDType, QMatMul, QTensor, gguf_file};
use candle_core::{DType, Device, IndexOp, Tensor};
use candle_nn::ops::softmax_last_dim;
use candle_nn::{Conv2d, Conv2dConfig, LayerNorm, Linear, Module, RmsNorm};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Seek};
use std::path::{Path, PathBuf};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const DEFAULT_MAX_ROPE_POS: usize = 2048;
const Q8_0_BLOCK_ELEMS: usize = 32;
const Q8_0_BLOCK_BYTES: usize = 34; // 2-byte IEEE 754 f16 scale + 32 x i8 quants
use super::{GGUF_META_ARCH, GGUF_META_PRESET, GGUF_META_SOURCE_SHA256};

const BATCH_WINDOW_SAMPLES: usize = 16_000 * 30;
const DEFAULT_STREAMING_MAX_WINDOW_SAMPLES: usize = 16_000 * 30;
const BATCH_MAX_NEW_TOKENS: usize = 448;
/// Default streaming stride on Apple Silicon Metal GPU (0.8 s @ 16 kHz).
pub(crate) const METAL_STREAMING_CHUNK_SAMPLES: usize = 12_800;
/// Streaming stride on cross-platform CPU (2.0 s @ 16 kHz) to avoid saturating CPU cores.
pub(crate) const CPU_STREAMING_CHUNK_SAMPLES: usize = 32_000;

fn map_candle_err(context: &str, err: candle_core::Error) -> VoiceError {
    VoiceError::Backend(format!("Qwen3-ASR {context}: {err}"))
}

/// Open a read-only file handle with delete-sharing enabled on Windows
/// (`FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE`) as defense-in-depth
/// alongside synchronous `unload_and_wait()` before model removal or replacement.
fn open_shared_read(path: &Path) -> std::io::Result<File> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 0x0000_0001;
        const FILE_SHARE_WRITE: u32 = 0x0000_0002;
        const FILE_SHARE_DELETE: u32 = 0x0000_0004;
        fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .open(path)
    }
    #[cfg(not(windows))]
    {
        File::open(path)
    }
}

/// Cross-platform positional exact read helper.
///
/// Uses `pread` (`std::os::unix::fs::FileExt::read_exact_at`) on Unix and loops over
/// `std::os::windows::fs::FileExt::seek_read` on Windows until `buf` is filled.
/// Callers own each `File` handle exclusively on a single blocking worker thread and never
/// mix sequential `Read` calls on the same handle.
pub(crate) fn read_exact_at(file: &File, buf: &mut [u8], offset: u64) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        file.read_exact_at(buf, offset)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        let mut remaining = buf;
        let mut cur_offset = offset;
        while !remaining.is_empty() {
            let n = match file.seek_read(remaining, cur_offset) {
                Ok(n) => n,
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err),
            };
            if n == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "failed to fill whole buffer via seek_read",
                ));
            }
            let (_, rest) = remaining.split_at_mut(n);
            remaining = rest;
            cur_offset = cur_offset.checked_add(n as u64).ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "file offset overflow during seek_read",
                )
            })?;
        }
        Ok(())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (file, buf, offset);
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "positional file reads are unsupported on this target",
        ))
    }
}

/// Probe the best available Candle execution device on this host.
///
/// Prefers Apple Silicon Metal GPU on `aarch64-apple-darwin` when a Metal device can be
/// acquired, falling back to cross-platform CPU on all other targets or headless hosts.
pub(crate) fn probe_device() -> Qwen3DeviceMode {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        if Device::new_metal(0).is_ok() {
            return Qwen3DeviceMode::Metal;
        }
    }
    Qwen3DeviceMode::Cpu
}

/// Acquire a Candle `Device` for the requested mode (`None` auto-selects Metal on Apple
/// Silicon when available and falls back to CPU).
pub(crate) fn acquire_device(
    requested: Option<Qwen3DeviceMode>,
) -> Result<(Device, Qwen3DeviceMode), VoiceError> {
    match requested {
        Some(Qwen3DeviceMode::Cpu) => Ok((Device::Cpu, Qwen3DeviceMode::Cpu)),
        Some(Qwen3DeviceMode::Metal) => {
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            {
                let device = Device::new_metal(0)
                    .map_err(|err| map_candle_err("initialize Metal GPU device", err))?;
                Ok((device, Qwen3DeviceMode::Metal))
            }
            #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
            {
                Err(VoiceError::Backend(
                    "Qwen3-ASR Metal device is unavailable on this platform".into(),
                ))
            }
        }
        None => {
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            {
                if let Ok(device) = Device::new_metal(0) {
                    return Ok((device, Qwen3DeviceMode::Metal));
                }
            }
            Ok((Device::Cpu, Qwen3DeviceMode::Cpu))
        }
    }
}

/// Exact IEEE 754 binary16 -> binary32 conversion (matching `half::f16::to_f32`).
pub(crate) fn f16_to_f32(bits: u16) -> f32 {
    let sign = u32::from(bits >> 15) << 31;
    let exp = u32::from((bits >> 10) & 0x1f);
    let frac = u32::from(bits & 0x03ff);

    let out_bits = if exp == 0 {
        if frac == 0 {
            sign
        } else {
            let mut m = frac;
            let mut e: i32 = -14;
            while (m & 0x0400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x03ff;
            let f32_exp = ((e + 127) as u32) << 23;
            sign | f32_exp | (m << 13)
        }
    } else if exp == 0x1f {
        sign | (0xff << 23) | (frac << 13)
    } else {
        let f32_exp = (exp + (127 - 15)) << 23;
        sign | f32_exp | (frac << 13)
    };
    f32::from_bits(out_bits)
}

#[inline(always)]
fn dequantize_q8_0_row_inner(raw_row: &[u8], out: &mut [f32]) {
    for (block_idx, block) in raw_row.as_chunks::<Q8_0_BLOCK_BYTES>().0.iter().enumerate() {
        let scale = f16_to_f32(u16::from_le_bytes([block[0], block[1]]));
        let dst = &mut out[block_idx * Q8_0_BLOCK_ELEMS..(block_idx + 1) * Q8_0_BLOCK_ELEMS];
        for (j, slot) in dst.iter_mut().enumerate() {
            *slot = (block[2 + j] as i8 as f32) * scale;
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn dequantize_q8_0_row_avx2(raw_row: &[u8], out: &mut [f32]) {
    dequantize_q8_0_row_inner(raw_row, out);
}

/// Dequantize a single Q8_0 row (34 bytes per 32-element block) into `out`.
///
/// On `x86_64`, guards an LLVM auto-vectorizable safe loop behind runtime
/// `is_x86_feature_detected!("avx2")` and `#[target_feature(enable = "avx2")]`
/// (no hand-written SIMD intrinsics or compile-time `SIGILL` risk).
pub(crate) fn dequantize_q8_0_row(raw_row: &[u8], out: &mut [f32]) {
    debug_assert_eq!(raw_row.len() % Q8_0_BLOCK_BYTES, 0);
    debug_assert_eq!(
        out.len(),
        (raw_row.len() / Q8_0_BLOCK_BYTES) * Q8_0_BLOCK_ELEMS
    );

    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: Runtime CPUID check above guarantees AVX2 is available on this CPU.
            unsafe { dequantize_q8_0_row_avx2(raw_row, out) };
            return;
        }
    }

    dequantize_q8_0_row_inner(raw_row, out);
}

struct TempFileGuard {
    path: Option<PathBuf>,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = fs::remove_file(path);
        }
    }
}

pub(crate) fn is_valid_q8_gguf(gguf_path: &Path, expected_source_sha256: Option<&str>) -> bool {
    super::validate_qwen3_q8_gguf_header(gguf_path, expected_source_sha256).is_ok()
}

#[derive(serde::Deserialize)]
struct SafetensorEntry {
    dtype: String,
    shape: Vec<usize>,
    data_offsets: [u64; 2],
}

fn parse_safetensors_dtype(name: &str) -> Result<DType, VoiceError> {
    match name {
        "BF16" => Ok(DType::BF16),
        "F16" => Ok(DType::F16),
        "F32" => Ok(DType::F32),
        "F64" => Ok(DType::F64),
        "I64" => Ok(DType::I64),
        "U32" => Ok(DType::U32),
        "U8" => Ok(DType::U8),
        other => Err(VoiceError::Backend(format!(
            "Unsupported safetensors dtype '{other}' during Q8_0 quantization"
        ))),
    }
}

/// Stream-quantize a single `src_safetensors` file into an atomic Q8_0 GGUF cache.
#[cfg(test)]
pub(crate) fn quantize_safetensors_to_q8_gguf(
    src_safetensors: &Path,
    out_gguf: &Path,
    out_sha256: Option<&Path>,
    source_sha256: Option<&str>,
    cancel: &CancellationToken,
    on_progress: Option<&dyn Fn(usize, usize)>,
) -> Result<(), VoiceError> {
    quantize_safetensors_shards_to_q8_gguf(
        &[src_safetensors],
        out_gguf,
        out_sha256,
        source_sha256,
        cancel,
        on_progress,
    )
}

/// Stream-quantize one or more `src_shards` safetensors files one tensor at a time into
/// an atomic Q8_0 GGUF cache without loading multi-GB safetensors buffers into RAM.
pub(crate) fn quantize_safetensors_shards_to_q8_gguf<P: AsRef<Path>>(
    src_shards: &[P],
    out_gguf: &Path,
    out_sha256: Option<&Path>,
    source_sha256: Option<&str>,
    cancel: &CancellationToken,
    on_progress: Option<&dyn Fn(usize, usize)>,
) -> Result<(), VoiceError> {
    if src_shards.is_empty() {
        return Err(VoiceError::Backend(
            "At least one safetensors shard is required for Q8_0 quantization".into(),
        ));
    }
    if cancel.is_cancelled() {
        return Err(VoiceError::SessionCancelled);
    }
    if let Some(parent) = out_gguf.parent() {
        fs::create_dir_all(parent).map_err(|err| {
            VoiceError::Backend(format!(
                "Failed creating Qwen3-ASR cache directory '{}': {err}",
                parent.display()
            ))
        })?;
    }
    let _ = super::cleanup_stale_qwen3_gguf_temps(out_gguf);

    struct OpenShard {
        file: File,
        file_len: u64,
        data_base: u64,
    }

    let mut open_shards: Vec<OpenShard> = Vec::with_capacity(src_shards.len());
    let mut entries: Vec<(String, usize, SafetensorEntry)> = Vec::new();
    let mut seen_keys: std::collections::HashSet<String> = std::collections::HashSet::new();

    for (shard_idx, shard_path_ref) in src_shards.iter().enumerate() {
        if cancel.is_cancelled() {
            return Err(VoiceError::SessionCancelled);
        }
        let shard_path = shard_path_ref.as_ref();
        let file = File::open(shard_path).map_err(|err| {
            VoiceError::Backend(format!(
                "Failed opening safetensors '{}' for Q8_0 quantization: {err}",
                shard_path.display()
            ))
        })?;
        let file_len = file
            .metadata()
            .map_err(|err| {
                VoiceError::Backend(format!("Failed reading safetensors metadata: {err}"))
            })?
            .len();
        if file_len < 8 {
            return Err(VoiceError::Backend("Safetensors file is truncated".into()));
        }
        let mut len_bytes = [0u8; 8];
        read_exact_at(&file, &mut len_bytes, 0).map_err(|err| {
            VoiceError::Backend(format!("Failed reading safetensors header length: {err}"))
        })?;
        let header_len = u64::from_le_bytes(len_bytes);
        if header_len == 0 || header_len > 64 * 1024 * 1024 {
            return Err(VoiceError::Backend(format!(
                "Invalid safetensors header length: {header_len}"
            )));
        }
        let data_base = 8u64
            .checked_add(header_len)
            .filter(|&end| end <= file_len)
            .ok_or_else(|| VoiceError::Backend("Safetensors header exceeds file length".into()))?;
        let mut header_buf = vec![0u8; header_len as usize];
        read_exact_at(&file, &mut header_buf, 8).map_err(|err| {
            VoiceError::Backend(format!("Failed reading safetensors JSON header: {err}"))
        })?;
        let header_map: HashMap<String, serde_json::Value> = serde_json::from_slice(&header_buf)
            .map_err(|err| {
                VoiceError::Backend(format!("Invalid safetensors JSON header: {err}"))
            })?;
        drop(header_buf);

        for (key, val) in header_map {
            if key == "__metadata__" || key == "thinker.lm_head.weight" {
                continue;
            }
            if !seen_keys.insert(key.clone()) {
                return Err(VoiceError::Backend(format!(
                    "Duplicate safetensors tensor '{key}' across shards"
                )));
            }
            let entry: SafetensorEntry = serde_json::from_value(val).map_err(|err| {
                VoiceError::Backend(format!("Invalid safetensors entry for '{key}': {err}"))
            })?;
            entries.push((key, shard_idx, entry));
        }
        open_shards.push(OpenShard {
            file,
            file_len,
            data_base,
        });
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    let total_tensors = entries.len();
    let mut qtensors: Vec<(String, QTensor)> = Vec::with_capacity(total_tensors);
    let mut raw_buf: Vec<u8> = Vec::new();

    for (idx, (key, shard_idx, entry)) in entries.into_iter().enumerate() {
        if cancel.is_cancelled() {
            return Err(VoiceError::SessionCancelled);
        }
        let shard = &open_shards[shard_idx];
        let candle_dtype = parse_safetensors_dtype(&entry.dtype)?;
        let [start, end] = entry.data_offsets;
        if end < start {
            return Err(VoiceError::Backend(format!(
                "Invalid safetensors offsets for '{key}'"
            )));
        }
        let byte_len_u64 = end - start;
        let abs_start = shard.data_base.checked_add(start).ok_or_else(|| {
            VoiceError::Backend(format!("Safetensors offset overflow for '{key}'"))
        })?;
        let abs_end = shard.data_base.checked_add(end).ok_or_else(|| {
            VoiceError::Backend(format!("Safetensors end offset overflow for '{key}'"))
        })?;
        if abs_end > shard.file_len {
            return Err(VoiceError::Backend(format!(
                "Safetensors tensor '{key}' exceeds file length"
            )));
        }
        let expected_elems = entry
            .shape
            .iter()
            .try_fold(1usize, |acc, &d| acc.checked_mul(d))
            .ok_or_else(|| {
                VoiceError::Backend(format!("Safetensors shape overflow for '{key}'"))
            })?;
        let expected_bytes = expected_elems
            .checked_mul(candle_dtype.size_in_bytes())
            .ok_or_else(|| {
                VoiceError::Backend(format!("Safetensors byte length overflow for '{key}'"))
            })?;
        if byte_len_u64 != expected_bytes as u64 {
            return Err(VoiceError::Backend(format!(
                "Safetensors byte length mismatch for '{key}': expected {expected_bytes}, got {byte_len_u64}"
            )));
        }

        raw_buf.resize(expected_bytes, 0);
        if expected_bytes > 0 {
            read_exact_at(&shard.file, &mut raw_buf, abs_start).map_err(|err| {
                VoiceError::Backend(format!("Failed reading safetensors tensor '{key}': {err}"))
            })?;
        }

        let tensor = Tensor::from_raw_buffer(&raw_buf, candle_dtype, &entry.shape, &Device::Cpu)
            .map_err(|err| map_candle_err(&format!("decode tensor '{key}'"), err))?;
        let ggml_dtype = if key == "thinker.model.embed_tokens.weight"
            || (key.starts_with("thinker.model.layers.")
                && tensor.rank() == 2
                && key.ends_with(".weight"))
        {
            GgmlDType::Q8_0
        } else if key.starts_with("thinker.audio_tower.") {
            GgmlDType::F16
        } else {
            GgmlDType::F32
        };
        let qt = QTensor::quantize(&tensor, ggml_dtype)
            .map_err(|err| map_candle_err(&format!("quantize tensor '{key}'"), err))?;
        drop(tensor);
        qtensors.push((key, qt));
        if let Some(cb) = on_progress {
            cb(idx + 1, total_tensors);
        }
    }
    drop(raw_buf);
    drop(open_shards);

    let tmp_name = format!(
        ".{}.tmp.{}",
        out_gguf
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("qwen3-asr-0.6b-q8_0.gguf"),
        Uuid::new_v4()
    );
    let tmp_path = out_gguf.with_file_name(tmp_name);
    let mut guard = TempFileGuard::new(tmp_path.clone());

    {
        let file = File::create(&tmp_path).map_err(|err| {
            VoiceError::Backend(format!(
                "Failed creating temporary Q8_0 GGUF '{}': {err}",
                tmp_path.display()
            ))
        })?;
        let mut writer = BufWriter::new(file);
        let arch_val = gguf_file::Value::String("qwen3_asr".to_owned());
        let preset_val = gguf_file::Value::String("q8_0".to_owned());
        let sha_val = source_sha256.map(|s| gguf_file::Value::String(s.to_owned()));
        let mut meta: Vec<(&str, &gguf_file::Value)> =
            vec![(GGUF_META_ARCH, &arch_val), (GGUF_META_PRESET, &preset_val)];
        if let Some(ref sv) = sha_val {
            meta.push((GGUF_META_SOURCE_SHA256, sv));
        }
        let refs: Vec<(&str, &QTensor)> = qtensors.iter().map(|(k, v)| (k.as_str(), v)).collect();
        gguf_file::write(&mut writer, &meta, &refs)
            .map_err(|err| map_candle_err("write Q8_0 GGUF cache", err))?;
        let inner = writer.into_inner().map_err(|err| {
            VoiceError::Backend(format!("Failed flushing Q8_0 GGUF cache: {err}"))
        })?;
        inner
            .sync_all()
            .map_err(|err| VoiceError::Backend(format!("Failed syncing Q8_0 GGUF cache: {err}")))?;
    }

    // Validate the completed temporary GGUF and durably publish its .sha256 sidecar
    // BEFORE atomically renaming the final GGUF so the rename is a single atomic commit point.
    super::validate_qwen3_q8_gguf_header(&tmp_path, source_sha256).map_err(VoiceError::Backend)?;
    if cancel.is_cancelled() {
        return Err(VoiceError::SessionCancelled);
    }

    let mut sha_guard = if let Some(sha_path) = out_sha256 {
        super::write_derived_gguf_sha256_sidecar(&tmp_path, sha_path)?;
        Some(TempFileGuard::new(sha_path.to_path_buf()))
    } else {
        None
    };

    if cancel.is_cancelled() {
        return Err(VoiceError::SessionCancelled);
    }

    fs::rename(&tmp_path, out_gguf).map_err(|err| {
        VoiceError::Backend(format!(
            "Failed publishing Q8_0 GGUF cache '{}': {err}",
            out_gguf.display()
        ))
    })?;
    guard.disarm();
    if let Some(ref mut sg) = sha_guard {
        sg.disarm();
    }
    Ok(())
}

enum LinearW {
    Dense(Linear),
    Quant(QMatMul, Option<Tensor>),
}

impl LinearW {
    fn new(weight: Tensor, bias: Option<Tensor>) -> Self {
        Self::Dense(Linear::new(weight, bias))
    }

    fn from_qtensor(qt: QTensor, bias: Option<Tensor>) -> candle_core::Result<Self> {
        Ok(Self::Quant(QMatMul::from_qtensor(qt)?, bias))
    }

    fn forward(&self, x: &Tensor) -> candle_core::Result<Tensor> {
        match self {
            Self::Dense(linear) => linear.forward(x),
            Self::Quant(q, bias) => {
                let x_in = if x.dtype() == DType::F32 {
                    x.clone()
                } else {
                    x.to_dtype(DType::F32)?
                };
                let y = q.forward(&x_in)?;
                if let Some(b) = bias {
                    y.broadcast_add(b)
                } else {
                    Ok(y)
                }
            }
        }
    }
}

fn get_w(weights: &HashMap<String, Tensor>, name: &str) -> Result<Tensor, VoiceError> {
    weights
        .get(name)
        .cloned()
        .ok_or_else(|| VoiceError::Backend(format!("Qwen3-ASR missing encoder weight '{name}'")))
}

fn load_dense_linear(
    weights: &HashMap<String, Tensor>,
    prefix: &str,
) -> Result<LinearW, VoiceError> {
    Ok(LinearW::new(
        get_w(weights, &format!("{prefix}.weight"))?,
        weights.get(&format!("{prefix}.bias")).cloned(),
    ))
}

fn load_layer_norm(
    weights: &HashMap<String, Tensor>,
    prefix: &str,
    eps: f64,
) -> Result<LayerNorm, VoiceError> {
    Ok(LayerNorm::new(
        get_w(weights, &format!("{prefix}.weight"))?,
        get_w(weights, &format!("{prefix}.bias"))?,
        eps,
    ))
}

fn load_conv2d(
    weights: &HashMap<String, Tensor>,
    prefix: &str,
    stride: usize,
    padding: usize,
) -> Result<Conv2d, VoiceError> {
    Ok(Conv2d::new(
        get_w(weights, &format!("{prefix}.weight"))?,
        weights.get(&format!("{prefix}.bias")).cloned(),
        Conv2dConfig {
            stride,
            padding,
            ..Default::default()
        },
    ))
}

struct AudioAttention {
    q_proj: LinearW,
    k_proj: LinearW,
    v_proj: LinearW,
    out_proj: LinearW,
    num_heads: usize,
    head_dim: usize,
}

impl AudioAttention {
    fn load(
        weights: &HashMap<String, Tensor>,
        prefix: &str,
        num_heads: usize,
        d_model: usize,
    ) -> Result<Self, VoiceError> {
        let head_dim = d_model / num_heads;
        Ok(Self {
            q_proj: load_dense_linear(weights, &format!("{prefix}.q_proj"))?,
            k_proj: load_dense_linear(weights, &format!("{prefix}.k_proj"))?,
            v_proj: load_dense_linear(weights, &format!("{prefix}.v_proj"))?,
            out_proj: load_dense_linear(weights, &format!("{prefix}.out_proj"))?,
            num_heads,
            head_dim,
        })
    }

    fn forward(&self, x: &Tensor, mask: Option<&Tensor>) -> candle_core::Result<Tensor> {
        let (bsz, seq_len, _) = x.dims3()?;
        let nh = self.num_heads;
        let hd = self.head_dim;

        let q = self
            .q_proj
            .forward(x)?
            .reshape((bsz, seq_len, nh, hd))?
            .transpose(1, 2)?
            .contiguous()?;
        let k = self
            .k_proj
            .forward(x)?
            .reshape((bsz, seq_len, nh, hd))?
            .transpose(1, 2)?
            .contiguous()?;
        let v = self
            .v_proj
            .forward(x)?
            .reshape((bsz, seq_len, nh, hd))?
            .transpose(1, 2)?
            .contiguous()?;

        let scale = (hd as f64).sqrt();
        let mut attn = (q.matmul(&k.transpose(2, 3)?.contiguous()?)? * (1.0 / scale))?;
        if let Some(m) = mask {
            attn = attn.broadcast_add(&m.to_dtype(attn.dtype())?)?;
        }
        let attn = softmax_last_dim(&attn)?;
        let out =
            attn.matmul(&v)?
                .transpose(1, 2)?
                .contiguous()?
                .reshape((bsz, seq_len, nh * hd))?;
        self.out_proj.forward(&out)
    }
}

struct AudioFfn {
    fc1: LinearW,
    fc2: LinearW,
}

impl AudioFfn {
    fn load(weights: &HashMap<String, Tensor>, prefix: &str) -> Result<Self, VoiceError> {
        Ok(Self {
            fc1: load_dense_linear(weights, &format!("{prefix}.fc1"))?,
            fc2: load_dense_linear(weights, &format!("{prefix}.fc2"))?,
        })
    }

    fn forward(&self, x: &Tensor) -> candle_core::Result<Tensor> {
        self.fc2.forward(&self.fc1.forward(x)?.gelu_erf()?)
    }
}

struct AudioEncoderLayer {
    self_attn_layer_norm: LayerNorm,
    self_attn: AudioAttention,
    final_layer_norm: LayerNorm,
    ffn: AudioFfn,
}

impl AudioEncoderLayer {
    fn load(
        weights: &HashMap<String, Tensor>,
        prefix: &str,
        num_heads: usize,
        d_model: usize,
    ) -> Result<Self, VoiceError> {
        Ok(Self {
            self_attn_layer_norm: load_layer_norm(
                weights,
                &format!("{prefix}.self_attn_layer_norm"),
                1e-5,
            )?,
            self_attn: AudioAttention::load(
                weights,
                &format!("{prefix}.self_attn"),
                num_heads,
                d_model,
            )?,
            final_layer_norm: load_layer_norm(
                weights,
                &format!("{prefix}.final_layer_norm"),
                1e-5,
            )?,
            ffn: AudioFfn::load(weights, prefix)?,
        })
    }

    fn forward(&self, x: &Tensor, mask: Option<&Tensor>) -> candle_core::Result<Tensor> {
        let h = self.self_attn_layer_norm.forward(x)?;
        let h = self.self_attn.forward(&h, mask)?;
        let x = (x + &h)?;
        let h = self.final_layer_norm.forward(&x)?;
        let h = self.ffn.forward(&h)?;
        &x + &h
    }
}

fn create_sinusoidal_embedding(
    max_len: usize,
    dim: usize,
    device: &Device,
) -> candle_core::Result<Tensor> {
    let half_dim = dim / 2;
    let log_timescale = (10_000.0f64).ln() / (half_dim as f64 - 1.0);
    let mut embeddings = vec![0.0f32; max_len * dim];
    for pos in 0..max_len {
        for i in 0..half_dim {
            let inv_ts = (-(i as f64) * log_timescale).exp();
            let angle = pos as f64 * inv_ts;
            embeddings[pos * dim + i] = angle.sin() as f32;
            embeddings[pos * dim + half_dim + i] = angle.cos() as f32;
        }
    }
    Tensor::from_vec(embeddings, (max_len, dim), device)
}

fn build_windowed_mask(
    seq_len: usize,
    window_size: usize,
    device: &Device,
) -> candle_core::Result<Tensor> {
    if window_size == 0 || seq_len <= window_size {
        return Tensor::zeros((1, 1, seq_len, seq_len), DType::F32, device);
    }
    let mut mask_data = vec![0.0f32; seq_len * seq_len];
    for i in 0..seq_len {
        let win_i = i / window_size;
        for j in 0..seq_len {
            if win_i != j / window_size {
                mask_data[i * seq_len + j] = f32::NEG_INFINITY;
            }
        }
    }
    Tensor::from_vec(mask_data, (1, 1, seq_len, seq_len), device)
}

#[derive(Default)]
pub(crate) struct EncoderCache {
    completed_windows: Vec<Tensor>,
}

impl EncoderCache {
    pub(crate) fn new() -> Self {
        Self::default()
    }
}

struct AudioEncoder {
    conv2d1: Conv2d,
    conv2d2: Conv2d,
    conv2d3: Conv2d,
    conv_out: LinearW,
    positional_embedding: Tensor,
    layers: Vec<AudioEncoderLayer>,
    ln_post: LayerNorm,
    proj1: LinearW,
    proj2: LinearW,
    config: AudioEncoderConfig,
}

impl AudioEncoder {
    fn load(
        weights: &HashMap<String, Tensor>,
        prefix: &str,
        config: &AudioEncoderConfig,
        device: &Device,
    ) -> Result<Self, VoiceError> {
        let conv2d1 = load_conv2d(weights, &format!("{prefix}.conv2d1"), 2, 1)?;
        let conv2d2 = load_conv2d(weights, &format!("{prefix}.conv2d2"), 2, 1)?;
        let conv2d3 = load_conv2d(weights, &format!("{prefix}.conv2d3"), 2, 1)?;
        let conv_out = load_dense_linear(weights, &format!("{prefix}.conv_out"))?;

        let mut layers = Vec::with_capacity(config.encoder_layers);
        for i in 0..config.encoder_layers {
            layers.push(AudioEncoderLayer::load(
                weights,
                &format!("{prefix}.layers.{i}"),
                config.encoder_attention_heads,
                config.d_model,
            )?);
        }

        let ln_post = load_layer_norm(weights, &format!("{prefix}.ln_post"), 1e-5)?;
        let proj1 = load_dense_linear(weights, &format!("{prefix}.proj1"))?;
        let proj2 = load_dense_linear(weights, &format!("{prefix}.proj2"))?;
        let positional_embedding =
            create_sinusoidal_embedding(config.max_source_positions, config.d_model, device)
                .map_err(|err| map_candle_err("build encoder positional embedding", err))?;

        Ok(Self {
            conv2d1,
            conv2d2,
            conv2d3,
            conv_out,
            positional_embedding,
            layers,
            ln_post,
            proj1,
            proj2,
            config: config.clone(),
        })
    }

    fn feat_extract_output_length(input_frames: usize) -> usize {
        let after_conv = |len: usize| -> usize { len.saturating_sub(1) / 2 + 1 };
        after_conv(after_conv(after_conv(input_frames)))
    }

    fn encode_chunks(
        &self,
        chunk_mels: &[Tensor],
        chunk_valid: &[usize],
        window_size: usize,
        device: &Device,
    ) -> candle_core::Result<Tensor> {
        let refs: Vec<&Tensor> = chunk_mels.iter().collect();
        let compute_dtype = self.conv2d1.weight().dtype();
        let batched = Tensor::cat(&refs, 0)?
            .unsqueeze(1)?
            .to_dtype(compute_dtype)?;

        let x = self.conv2d1.forward(&batched)?.gelu_erf()?;
        let x = self.conv2d2.forward(&x)?.gelu_erf()?;
        let x = self.conv2d3.forward(&x)?.gelu_erf()?;

        let (b, c, f, t) = x.dims4()?;
        let reshaped = x
            .permute((0, 3, 1, 2))?
            .contiguous()?
            .reshape((b, t, c * f))?;
        let conv_out = self.conv_out.forward(&reshaped)?;

        let pos_emb = self
            .positional_embedding
            .narrow(0, 0, t)?
            .unsqueeze(0)?
            .to_dtype(conv_out.dtype())?;
        let conv_out = conv_out.broadcast_add(&pos_emb)?;

        let mut all_valid: Vec<Tensor> = Vec::with_capacity(chunk_valid.len());
        for (idx, &valid) in chunk_valid.iter().enumerate() {
            all_valid.push(conv_out.i(idx)?.narrow(0, 0, valid)?);
        }
        let valid_refs: Vec<&Tensor> = all_valid.iter().collect();
        let hidden = Tensor::cat(&valid_refs, 0)?;
        let total_tokens = hidden.dims()[0];

        let mut hidden = hidden.unsqueeze(0)?;
        let mask = build_windowed_mask(total_tokens, window_size, device)?;
        for layer in &self.layers {
            hidden = layer.forward(&hidden, Some(&mask))?;
        }

        let hidden = self.ln_post.forward(&hidden)?;
        let hidden = self
            .proj2
            .forward(&self.proj1.forward(&hidden)?.gelu_erf()?)?;
        hidden.squeeze(0)
    }

    fn forward_incremental(
        &self,
        mel: &Tensor,
        cache: &mut EncoderCache,
        cancel: &CancellationToken,
    ) -> Result<Tensor, VoiceError> {
        if cancel.is_cancelled() {
            return Err(VoiceError::SessionCancelled);
        }
        let num_frames = mel.dims()[1];
        let chunk_size = self.config.n_window * 2;
        let tokens_per_chunk = Self::feat_extract_output_length(chunk_size);
        let chunks_per_window = (self.config.n_window_infer / chunk_size).max(1);
        let window_size = tokens_per_chunk * chunks_per_window;

        let num_full = num_frames / chunk_size;
        let tail = num_frames % chunk_size;
        let num_chunks = num_full + usize::from(tail > 0);
        let num_complete_windows = num_full / chunks_per_window;
        let committed_windows = cache.completed_windows.len();

        for win_idx in committed_windows..num_complete_windows {
            if cancel.is_cancelled() {
                return Err(VoiceError::SessionCancelled);
            }
            let start_chunk = win_idx * chunks_per_window;
            let mut chunk_mels = Vec::with_capacity(chunks_per_window);
            let mut chunk_valid = Vec::with_capacity(chunks_per_window);
            for i in 0..chunks_per_window {
                let start = (start_chunk + i) * chunk_size;
                let chunk = mel
                    .narrow(1, start, chunk_size)
                    .and_then(|t| t.unsqueeze(0))
                    .map_err(|err| map_candle_err("slice completed encoder window", err))?;
                chunk_mels.push(chunk);
                chunk_valid.push(tokens_per_chunk);
            }
            let win_out = self
                .encode_chunks(&chunk_mels, &chunk_valid, window_size, mel.device())
                .map_err(|err| map_candle_err("encode completed window", err))?;
            cache.completed_windows.push(win_out);
        }

        let partial_start_chunk = num_complete_windows * chunks_per_window;
        let partial_num_chunks = num_chunks.saturating_sub(partial_start_chunk);
        if partial_num_chunks == 0 && !cache.completed_windows.is_empty() {
            let refs: Vec<&Tensor> = cache.completed_windows.iter().collect();
            return Tensor::cat(&refs, 0)
                .map_err(|err| map_candle_err("concat cached encoder windows", err));
        }

        let partial_output = if partial_num_chunks > 0 {
            if cancel.is_cancelled() {
                return Err(VoiceError::SessionCancelled);
            }
            let mut chunk_mels = Vec::with_capacity(partial_num_chunks);
            let mut chunk_valid = Vec::with_capacity(partial_num_chunks);
            for i in 0..partial_num_chunks {
                let chunk_idx = partial_start_chunk + i;
                if chunk_idx < num_full {
                    let start = chunk_idx * chunk_size;
                    let chunk = mel
                        .narrow(1, start, chunk_size)
                        .and_then(|t| t.unsqueeze(0))
                        .map_err(|err| map_candle_err("slice partial encoder chunk", err))?;
                    chunk_mels.push(chunk);
                    chunk_valid.push(tokens_per_chunk);
                } else if tail > 0 {
                    let start = num_full * chunk_size;
                    let padded = (|| -> candle_core::Result<Tensor> {
                        let tail_mel = mel.narrow(1, start, tail)?.to_dtype(DType::F32)?;
                        let pad = Tensor::zeros(
                            (mel.dims()[0], chunk_size - tail),
                            DType::F32,
                            mel.device(),
                        )?;
                        Tensor::cat(&[&tail_mel, &pad], 1)?.unsqueeze(0)
                    })()
                    .map_err(|err| map_candle_err("pad tail encoder chunk", err))?;
                    chunk_mels.push(padded);
                    chunk_valid.push(Self::feat_extract_output_length(tail));
                }
            }
            if chunk_mels.is_empty() {
                None
            } else {
                Some(
                    self.encode_chunks(&chunk_mels, &chunk_valid, window_size, mel.device())
                        .map_err(|err| map_candle_err("encode partial window", err))?,
                )
            }
        } else {
            None
        };

        let mut all_parts: Vec<&Tensor> = cache.completed_windows.iter().collect();
        if let Some(ref partial) = partial_output {
            all_parts.push(partial);
        }
        if all_parts.is_empty() {
            return Err(VoiceError::EmptyAudio);
        }
        Tensor::cat(&all_parts, 0).map_err(|err| map_candle_err("concat audio embeddings", err))
    }
}

enum EmbeddingTable {
    /// On-demand Q8_0 row lookup from the GGUF file (0 MB GPU VRAM overhead).
    ///
    /// Deliberately stores only the path and byte offsets rather than a persistent `File`
    /// handle so idle cached engines (across Host and Workbench processes) never hold an
    /// OS file lock on `qwen3-asr-0.6b-q8_0.gguf` when Windows removes or replaces the asset.
    GgufQ8 {
        gguf_path: PathBuf,
        data_offset: u64,
        vocab_size: usize,
        hidden_size: usize,
        row_bytes: usize,
        device: Device,
    },
    /// Fallback dense embedding table for non-Q8_0 GGUF dtypes.
    Dense(Tensor),
}

impl EmbeddingTable {
    fn from_gguf(
        gguf_path: &Path,
        ct: &gguf_file::Content,
        tensor_name: &str,
        fallback_qt: &QTensor,
        device: &Device,
    ) -> Result<Self, VoiceError> {
        if let Some(info) = ct.tensor_infos.get(tensor_name)
            && info.ggml_dtype == GgmlDType::Q8_0
            && info.shape.dims().len() == 2
        {
            let vocab_size = info.shape.dims()[0];
            let hidden_size = info.shape.dims()[1];
            if hidden_size > 0 && hidden_size % Q8_0_BLOCK_ELEMS == 0 {
                let row_bytes = (hidden_size / Q8_0_BLOCK_ELEMS) * Q8_0_BLOCK_BYTES;
                // Validate that the GGUF is readable once at load time, then drop the handle
                // immediately so no persistent cross-process file lock is retained while idle.
                let _probe = open_shared_read(gguf_path).map_err(|err| {
                    VoiceError::Backend(format!(
                        "Failed opening Q8_0 GGUF for embedding lookup '{}': {err}",
                        gguf_path.display()
                    ))
                })?;
                return Ok(Self::GgufQ8 {
                    gguf_path: gguf_path.to_path_buf(),
                    data_offset: ct.tensor_data_offset.saturating_add(info.offset),
                    vocab_size,
                    hidden_size,
                    row_bytes,
                    device: device.clone(),
                });
            }
        }
        let dense = fallback_qt
            .dequantize(device)
            .and_then(|t| t.to_dtype(DType::F32))
            .map_err(|err| map_candle_err("dequantize fallback embed_tokens", err))?;
        Ok(Self::Dense(dense))
    }

    fn compute_dtype(&self) -> DType {
        match self {
            Self::GgufQ8 { .. } => DType::F32,
            Self::Dense(t) => t.dtype(),
        }
    }

    /// Open a short-lived shared-read handle scoped to a single decode call.
    fn open_file(&self) -> Result<Option<File>, VoiceError> {
        match self {
            Self::GgufQ8 { gguf_path, .. } => {
                open_shared_read(gguf_path).map(Some).map_err(|err| {
                    VoiceError::Backend(format!(
                        "Failed opening Q8_0 GGUF for embedding lookup '{}': {err}",
                        gguf_path.display()
                    ))
                })
            }
            Self::Dense(_) => Ok(None),
        }
    }

    fn embed_ids_with_file(&self, ids: &[u32], file: Option<&File>) -> Result<Tensor, VoiceError> {
        match self {
            Self::GgufQ8 {
                gguf_path,
                data_offset,
                vocab_size,
                hidden_size,
                row_bytes,
                device,
            } => {
                let owned_file;
                let handle = match file {
                    Some(f) => f,
                    None => {
                        owned_file = open_shared_read(gguf_path).map_err(|err| {
                            VoiceError::Backend(format!(
                                "Failed opening Q8_0 GGUF for embedding lookup '{}': {err}",
                                gguf_path.display()
                            ))
                        })?;
                        &owned_file
                    }
                };
                let mut out = vec![0.0f32; ids.len() * (*hidden_size)];
                let mut raw_row = vec![0u8; *row_bytes];
                for (row_idx, &id) in ids.iter().enumerate() {
                    let token_idx = id as usize;
                    if token_idx >= *vocab_size {
                        return Err(VoiceError::Backend(format!(
                            "Qwen3-ASR token ID {id} out of range (vocab_size={vocab_size})"
                        )));
                    }
                    let offset =
                        data_offset.saturating_add((token_idx as u64) * (*row_bytes as u64));
                    read_exact_at(handle, &mut raw_row, offset).map_err(|err| {
                        VoiceError::Backend(format!(
                            "Failed reading Q8_0 embedding row {id}: {err}"
                        ))
                    })?;
                    let dst = &mut out[row_idx * (*hidden_size)..(row_idx + 1) * (*hidden_size)];
                    dequantize_q8_0_row(&raw_row, dst);
                }
                Tensor::from_vec(out, (ids.len(), *hidden_size), device)
                    .map_err(|err| map_candle_err("upload Q8_0 token embeddings", err))
            }
            Self::Dense(table) => {
                let idx_tensor = Tensor::from_vec(ids.to_vec(), (ids.len(),), table.device())
                    .map_err(|err| map_candle_err("create embedding index tensor", err))?;
                table
                    .index_select(&idx_tensor, 0)
                    .map_err(|err| map_candle_err("dense embedding index_select", err))
            }
        }
    }
}

fn gguf_qtensor<R: Read + Seek>(
    ct: &gguf_file::Content,
    r: &mut R,
    name: &str,
    device: &Device,
) -> Result<QTensor, VoiceError> {
    ct.tensor(r, name, device)
        .map_err(|err| map_candle_err(&format!("load GGUF tensor '{name}'"), err))
}

fn gguf_linear<R: Read + Seek>(
    ct: &gguf_file::Content,
    r: &mut R,
    prefix: &str,
    device: &Device,
) -> Result<LinearW, VoiceError> {
    let qt = gguf_qtensor(ct, r, &format!("{prefix}.weight"), device)?;
    LinearW::from_qtensor(qt, None)
        .map_err(|err| map_candle_err(&format!("build quantized linear '{prefix}'"), err))
}

fn gguf_rms_norm<R: Read + Seek>(
    ct: &gguf_file::Content,
    r: &mut R,
    prefix: &str,
    eps: f64,
    device: &Device,
) -> Result<RmsNorm, VoiceError> {
    let qt = gguf_qtensor(ct, r, &format!("{prefix}.weight"), device)?;
    let t = qt
        .dequantize(device)
        .and_then(|t| t.to_dtype(DType::F32))
        .map_err(|err| map_candle_err(&format!("dequantize RmsNorm '{prefix}'"), err))?;
    Ok(RmsNorm::new(t, eps))
}

fn compute_mrope_cos_sin(
    max_pos: usize,
    head_dim: usize,
    rope_theta: f64,
    mrope_section: &[usize],
    interleaved: bool,
    device: &Device,
) -> candle_core::Result<(Tensor, Tensor)> {
    let half_dim = head_dim / 2;
    let inv_freq: Vec<f64> = (0..half_dim)
        .map(|i| 1.0 / rope_theta.powf(2.0 * (i as f64) / (head_dim as f64)))
        .collect();
    let dim_map = if interleaved {
        build_interleaved_dim_map(mrope_section, half_dim)
    } else {
        build_contiguous_dim_map(mrope_section, half_dim)
    };
    let mut cos_vals = vec![0.0f32; max_pos * head_dim];
    let mut sin_vals = vec![0.0f32; max_pos * head_dim];
    for pos in 0..max_pos {
        let pos_f = pos as f64;
        for (j, &_dim) in dim_map.iter().enumerate().take(half_dim) {
            let angle = pos_f * inv_freq[j];
            let c = angle.cos() as f32;
            let s = angle.sin() as f32;
            cos_vals[pos * head_dim + j] = c;
            sin_vals[pos * head_dim + j] = s;
            cos_vals[pos * head_dim + j + half_dim] = c;
            sin_vals[pos * head_dim + j + half_dim] = s;
        }
    }
    let cos = Tensor::from_vec(cos_vals, (max_pos, head_dim), device)?;
    let sin = Tensor::from_vec(sin_vals, (max_pos, head_dim), device)?;
    Ok((cos, sin))
}

fn build_contiguous_dim_map(sections: &[usize], total: usize) -> Vec<usize> {
    let mut map = Vec::with_capacity(total);
    for (dim, &size) in sections.iter().enumerate() {
        for _ in 0..size {
            if map.len() >= total {
                break;
            }
            map.push(dim);
        }
    }
    while map.len() < total {
        map.push(sections.len().saturating_sub(1));
    }
    map
}

fn build_interleaved_dim_map(sections: &[usize], total: usize) -> Vec<usize> {
    let n_dims = sections.len();
    let mut map = Vec::with_capacity(total);
    let mut counts = vec![0usize; n_dims];
    while map.len() < total {
        let prev_len = map.len();
        for dim in 0..n_dims {
            if map.len() >= total {
                break;
            }
            if counts[dim] < sections[dim] {
                map.push(dim);
                counts[dim] += 1;
            }
        }
        if map.len() == prev_len {
            break;
        }
    }
    map
}

fn rotate_half(x: &Tensor) -> candle_core::Result<Tensor> {
    let last_dim = x.dims()[x.rank() - 1];
    let half = last_dim / 2;
    let x1 = x.narrow(x.rank() - 1, 0, half)?;
    let x2 = x.narrow(x.rank() - 1, half, half)?;
    let neg_x2 = (x2 * (-1.0f64))?;
    Tensor::cat(&[&neg_x2, &x1], x.rank() - 1)
}

fn apply_rotary_emb(x: &Tensor, cos: &Tensor, sin: &Tensor) -> candle_core::Result<Tensor> {
    let x_rot = rotate_half(x)?;
    x.broadcast_mul(cos)? + x_rot.broadcast_mul(sin)?
}

fn repeat_kv(x: Tensor, n_rep: usize) -> candle_core::Result<Tensor> {
    if n_rep == 1 {
        return Ok(x);
    }
    let (bsz, num_kv, seq, hd) = x.dims4()?;
    x.unsqueeze(2)?
        .expand((bsz, num_kv, n_rep, seq, hd))?
        .reshape((bsz, num_kv * n_rep, seq, hd))
}

struct KvCache {
    layers: Vec<Option<(Tensor, Tensor)>>,
}

impl KvCache {
    fn new(num_layers: usize) -> Self {
        Self {
            layers: vec![None; num_layers],
        }
    }

    fn get(&self, idx: usize) -> Option<&(Tensor, Tensor)> {
        self.layers[idx].as_ref()
    }

    fn set(&mut self, idx: usize, kv: (Tensor, Tensor)) {
        self.layers[idx] = Some(kv);
    }
}

struct TextAttention {
    q_proj: LinearW,
    k_proj: LinearW,
    v_proj: LinearW,
    o_proj: LinearW,
    q_norm: RmsNorm,
    k_norm: RmsNorm,
    num_q_heads: usize,
    num_kv_heads: usize,
    head_dim: usize,
}

impl TextAttention {
    #[allow(clippy::too_many_arguments)]
    fn load_gguf<R: Read + Seek>(
        ct: &gguf_file::Content,
        r: &mut R,
        prefix: &str,
        num_q_heads: usize,
        num_kv_heads: usize,
        head_dim: usize,
        rms_norm_eps: f64,
        device: &Device,
    ) -> Result<Self, VoiceError> {
        Ok(Self {
            q_proj: gguf_linear(ct, r, &format!("{prefix}.q_proj"), device)?,
            k_proj: gguf_linear(ct, r, &format!("{prefix}.k_proj"), device)?,
            v_proj: gguf_linear(ct, r, &format!("{prefix}.v_proj"), device)?,
            o_proj: gguf_linear(ct, r, &format!("{prefix}.o_proj"), device)?,
            q_norm: gguf_rms_norm(ct, r, &format!("{prefix}.q_norm"), rms_norm_eps, device)?,
            k_norm: gguf_rms_norm(ct, r, &format!("{prefix}.k_norm"), rms_norm_eps, device)?,
            num_q_heads,
            num_kv_heads,
            head_dim,
        })
    }

    fn forward(
        &self,
        x: &Tensor,
        cos: &Tensor,
        sin: &Tensor,
        kv_cache: Option<&(Tensor, Tensor)>,
        mask: Option<&Tensor>,
    ) -> candle_core::Result<(Tensor, (Tensor, Tensor))> {
        let (bsz, seq_len, _) = x.dims3()?;
        let nqh = self.num_q_heads;
        let nkvh = self.num_kv_heads;
        let hd = self.head_dim;

        let q = self
            .q_proj
            .forward(x)?
            .reshape((bsz, seq_len, nqh, hd))?
            .transpose(1, 2)?
            .contiguous()?;
        let k = self
            .k_proj
            .forward(x)?
            .reshape((bsz, seq_len, nkvh, hd))?
            .transpose(1, 2)?
            .contiguous()?;
        let v = self
            .v_proj
            .forward(x)?
            .reshape((bsz, seq_len, nkvh, hd))?
            .transpose(1, 2)?
            .contiguous()?;

        let q = self.q_norm.forward(&q)?;
        let k = self.k_norm.forward(&k)?;
        let q = apply_rotary_emb(&q, cos, sin)?;
        let k = apply_rotary_emb(&k, cos, sin)?;

        let (k, v) = if let Some((past_k, past_v)) = kv_cache {
            (
                Tensor::cat(&[past_k, &k], 2)?,
                Tensor::cat(&[past_v, &v], 2)?,
            )
        } else {
            (k, v)
        };

        let new_cache = (k.clone(), v.clone());
        let n_rep = nqh / nkvh;
        let k = repeat_kv(k, n_rep)?;
        let v = repeat_kv(v, n_rep)?;

        let scale = (hd as f64).sqrt();
        let mut attn = (q.matmul(&k.transpose(2, 3)?.contiguous()?)? * (1.0 / scale))?;
        if let Some(m) = mask {
            attn = attn.broadcast_add(m)?;
        }
        let attn = softmax_last_dim(&attn)?;
        let out =
            attn.matmul(&v)?
                .transpose(1, 2)?
                .contiguous()?
                .reshape((bsz, seq_len, nqh * hd))?;
        let out = self.o_proj.forward(&out)?;
        Ok((out, new_cache))
    }
}

struct TextMlp {
    gate_proj: LinearW,
    up_proj: LinearW,
    down_proj: LinearW,
}

impl TextMlp {
    fn load_gguf<R: Read + Seek>(
        ct: &gguf_file::Content,
        r: &mut R,
        prefix: &str,
        device: &Device,
    ) -> Result<Self, VoiceError> {
        Ok(Self {
            gate_proj: gguf_linear(ct, r, &format!("{prefix}.gate_proj"), device)?,
            up_proj: gguf_linear(ct, r, &format!("{prefix}.up_proj"), device)?,
            down_proj: gguf_linear(ct, r, &format!("{prefix}.down_proj"), device)?,
        })
    }

    fn forward(&self, x: &Tensor) -> candle_core::Result<Tensor> {
        let gate = self.gate_proj.forward(x)?.silu()?;
        let up = self.up_proj.forward(x)?;
        self.down_proj.forward(&(gate * up)?)
    }
}

struct TextDecoderLayer {
    input_layernorm: RmsNorm,
    self_attn: TextAttention,
    post_attention_layernorm: RmsNorm,
    mlp: TextMlp,
}

impl TextDecoderLayer {
    #[allow(clippy::too_many_arguments)]
    fn load_gguf<R: Read + Seek>(
        ct: &gguf_file::Content,
        r: &mut R,
        prefix: &str,
        num_q_heads: usize,
        num_kv_heads: usize,
        head_dim: usize,
        rms_norm_eps: f64,
        device: &Device,
    ) -> Result<Self, VoiceError> {
        Ok(Self {
            input_layernorm: gguf_rms_norm(
                ct,
                r,
                &format!("{prefix}.input_layernorm"),
                rms_norm_eps,
                device,
            )?,
            self_attn: TextAttention::load_gguf(
                ct,
                r,
                &format!("{prefix}.self_attn"),
                num_q_heads,
                num_kv_heads,
                head_dim,
                rms_norm_eps,
                device,
            )?,
            post_attention_layernorm: gguf_rms_norm(
                ct,
                r,
                &format!("{prefix}.post_attention_layernorm"),
                rms_norm_eps,
                device,
            )?,
            mlp: TextMlp::load_gguf(ct, r, &format!("{prefix}.mlp"), device)?,
        })
    }

    fn forward(
        &self,
        x: &Tensor,
        cos: &Tensor,
        sin: &Tensor,
        kv_cache: Option<&(Tensor, Tensor)>,
        mask: Option<&Tensor>,
    ) -> candle_core::Result<(Tensor, (Tensor, Tensor))> {
        let h = self.input_layernorm.forward(x)?;
        let (h, new_cache) = self.self_attn.forward(&h, cos, sin, kv_cache, mask)?;
        let x = (x + &h)?;
        let h = self.post_attention_layernorm.forward(&x)?;
        let h = self.mlp.forward(&h)?;
        Ok(((&x + &h)?, new_cache))
    }
}

fn create_causal_mask(
    seq_len: usize,
    past_len: usize,
    dtype: DType,
    device: &Device,
) -> candle_core::Result<Tensor> {
    let total_len = past_len + seq_len;
    let mut mask_data = vec![0.0f32; seq_len * total_len];
    for i in 0..seq_len {
        for j in (past_len + i + 1)..total_len {
            mask_data[i * total_len + j] = f32::NEG_INFINITY;
        }
    }
    let m = Tensor::from_vec(mask_data, (1, 1, seq_len, total_len), device)?;
    if dtype == DType::F32 {
        Ok(m)
    } else {
        m.to_dtype(dtype)
    }
}

struct TextDecoder {
    embed_tokens: EmbeddingTable,
    layers: Vec<TextDecoderLayer>,
    norm: RmsNorm,
    lm_head: LinearW,
}

impl TextDecoder {
    fn load_gguf<R: Read + Seek>(
        gguf_path: &Path,
        ct: &gguf_file::Content,
        r: &mut R,
        prefix: &str,
        config: &TextDecoderConfig,
        device: &Device,
    ) -> Result<Self, VoiceError> {
        let embed_name = format!("{prefix}.embed_tokens.weight");
        let embed_qt = gguf_qtensor(ct, r, &embed_name, device)?;
        let embed_tokens =
            EmbeddingTable::from_gguf(gguf_path, ct, &embed_name, &embed_qt, device)?;
        let lm_head = LinearW::from_qtensor(embed_qt, None)
            .map_err(|err| map_candle_err("build quantized lm_head", err))?;

        let mut layers = Vec::with_capacity(config.num_hidden_layers);
        for i in 0..config.num_hidden_layers {
            layers.push(TextDecoderLayer::load_gguf(
                ct,
                r,
                &format!("{prefix}.layers.{i}"),
                config.num_attention_heads,
                config.num_key_value_heads,
                config.head_dim,
                config.rms_norm_eps,
                device,
            )?);
        }
        let norm = gguf_rms_norm(
            ct,
            r,
            &format!("{prefix}.norm"),
            config.rms_norm_eps,
            device,
        )?;
        Ok(Self {
            embed_tokens,
            layers,
            norm,
            lm_head,
        })
    }

    fn compute_dtype(&self) -> DType {
        self.embed_tokens.compute_dtype()
    }

    fn open_embedding_file(&self) -> Result<Option<File>, VoiceError> {
        self.embed_tokens.open_file()
    }

    fn embed_ids_with_file(&self, ids: &[u32], file: Option<&File>) -> Result<Tensor, VoiceError> {
        self.embed_tokens.embed_ids_with_file(ids, file)
    }

    fn forward_last(
        &self,
        hidden_states: &Tensor,
        cos4d: &Tensor,
        sin4d: &Tensor,
        kv_cache: &mut KvCache,
        mask: Option<&Tensor>,
    ) -> candle_core::Result<Tensor> {
        let seq_len = hidden_states.dims()[1];
        let mut hidden = hidden_states.clone();
        for (i, layer) in self.layers.iter().enumerate() {
            let cache = kv_cache.get(i);
            let (h, new_cache) = layer.forward(&hidden, cos4d, sin4d, cache, mask)?;
            kv_cache.set(i, new_cache);
            hidden = h;
        }
        let last_hidden = if seq_len > 1 {
            hidden.narrow(1, seq_len - 1, 1)?.contiguous()?
        } else {
            hidden
        };
        let logits = self.lm_head.forward(&self.norm.forward(&last_hidden)?)?;
        logits.squeeze(1)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Qwen3StreamingOptions {
    pub language: Option<String>,
    pub enable_second_pass: bool,
    pub chunk_size_samples: usize,
    /// Hard upper bound on a single streaming window (default 30 s) so long VAD-less
    /// recordings never cause unbounded Mel / EncoderCache / KV-cache growth.
    pub max_window_samples: usize,
    pub unfixed_chunk_num: usize,
    pub unfixed_token_num: usize,
    pub unfixed_token_num_final: usize,
    pub max_new_tokens_streaming: usize,
    pub max_new_tokens_final: usize,
    /// Coalesce multi-chunk backlogs within a single window into one streaming decode step
    /// instead of re-running intermediate passes (prevents CPU core saturation).
    pub coalesce_backlog: bool,
}

impl Default for Qwen3StreamingOptions {
    fn default() -> Self {
        Self {
            language: None,
            enable_second_pass: true,
            chunk_size_samples: METAL_STREAMING_CHUNK_SAMPLES,
            max_window_samples: DEFAULT_STREAMING_MAX_WINDOW_SAMPLES,
            unfixed_chunk_num: 2,
            unfixed_token_num: 5,
            unfixed_token_num_final: 1,
            max_new_tokens_streaming: 32,
            max_new_tokens_final: 96,
            coalesce_backlog: false,
        }
    }
}

impl Qwen3StreamingOptions {
    /// Select streaming cadence tuned for the active execution device.
    ///
    /// Metal GPU runs 0.8 s incremental steps with exact chunk stepping; CPU runs a 2.0 s
    /// stride with backlog coalescing so slow CPUs never enter a recomputation spiral.
    pub(crate) fn for_device(mode: Qwen3DeviceMode) -> Self {
        match mode {
            Qwen3DeviceMode::Metal => Self::default(),
            Qwen3DeviceMode::Cpu => Self {
                language: None,
                enable_second_pass: true,
                chunk_size_samples: CPU_STREAMING_CHUNK_SAMPLES,
                max_window_samples: DEFAULT_STREAMING_MAX_WINDOW_SAMPLES,
                unfixed_chunk_num: 1,
                unfixed_token_num: 4,
                unfixed_token_num_final: 1,
                max_new_tokens_streaming: 48,
                max_new_tokens_final: 128,
                coalesce_backlog: true,
            },
        }
    }
}

pub(crate) struct Qwen3StreamingState {
    options: Qwen3StreamingOptions,
    buffer: Vec<f32>,
    audio_accum: Vec<f32>,
    committed_window_segments: Vec<String>,
    chunk_id: usize,
    raw_token_ids: Vec<u32>,
    encoder_cache: EncoderCache,
    latest_text: String,
    last_step_hit_token_cap: bool,
}

impl Qwen3StreamingState {
    pub(crate) fn new(options: Qwen3StreamingOptions) -> Self {
        Self {
            options,
            buffer: Vec::new(),
            audio_accum: Vec::new(),
            committed_window_segments: Vec::new(),
            chunk_id: 0,
            raw_token_ids: Vec::new(),
            encoder_cache: EncoderCache::new(),
            latest_text: String::new(),
            last_step_hit_token_cap: false,
        }
    }

    fn reset_active_window(&mut self) {
        self.audio_accum.clear();
        self.chunk_id = 0;
        self.raw_token_ids.clear();
        self.encoder_cache = EncoderCache::new();
        self.latest_text.clear();
        self.last_step_hit_token_cap = false;
    }

    fn commit_active_window_text(&mut self, text: &str) {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            self.committed_window_segments.push(trimmed.to_owned());
        }
        self.reset_active_window();
    }

    fn composed_text(&self, active_text: &str) -> String {
        let mut parts: Vec<&str> = self
            .committed_window_segments
            .iter()
            .map(String::as_str)
            .collect();
        let trimmed = active_text.trim();
        if !trimmed.is_empty() {
            parts.push(trimmed);
        }
        super::join_transcript_segments(&parts)
    }

    pub(crate) fn reset_utterance(&mut self) {
        self.buffer.clear();
        self.committed_window_segments.clear();
        self.reset_active_window();
    }

    pub(crate) fn has_audio(&self) -> bool {
        !self.buffer.is_empty()
            || !self.audio_accum.is_empty()
            || !self.committed_window_segments.is_empty()
    }
}

fn compute_prefix_ids(state: &Qwen3StreamingState, is_final: bool) -> Option<&[u32]> {
    if state.chunk_id <= state.options.unfixed_chunk_num || state.raw_token_ids.is_empty() {
        return None;
    }
    let rollback = if is_final {
        state.options.unfixed_token_num_final
    } else {
        state.options.unfixed_token_num
    };
    let mut keep = state.raw_token_ids.len().saturating_sub(rollback);
    if let Some(sep_pos) = state
        .raw_token_ids
        .iter()
        .position(|&id| id == ASR_TEXT_SEP_TOKEN_ID)
    {
        let min_keep = sep_pos + 1;
        if keep < min_keep {
            keep = min_keep.min(state.raw_token_ids.len());
        }
    }
    if keep == 0 {
        None
    } else {
        Some(&state.raw_token_ids[..keep])
    }
}

pub(crate) struct Qwen3CandleModel {
    audio_encoder: AudioEncoder,
    text_decoder: TextDecoder,
    mel_extractor: Qwen3MelExtractor,
    tokenizer: Qwen3Tokenizer,
    config: Qwen3AsrConfig,
    device: Device,
    device_mode: Qwen3DeviceMode,
    cos_table_4d: Tensor,
    sin_table_4d: Tensor,
    max_rope_pos: usize,
}

/// Advance streaming audio in fixed `chunk_size` increments (respecting the hard
/// `max_window_samples` rollover boundary) so multi-second feeds produce the exact same
/// step schedule as incremental chunks and never truncate at the per-step token cap.
///
/// When `options.coalesce_backlog` is enabled (CPU mode), multiple queued chunks within the
/// current window are drained together so slow CPUs execute a single partial decode instead
/// of compounding backlog latency.
pub(crate) fn feed_streaming_with<F>(
    state: &mut Qwen3StreamingState,
    samples: &[f32],
    mut run_step: F,
) -> Result<Option<String>, VoiceError>
where
    F: FnMut(&mut Qwen3StreamingState, usize, bool) -> Result<String, VoiceError>,
{
    state.buffer.extend_from_slice(samples);
    let chunk_size = state.options.chunk_size_samples.max(1);
    let max_window = state.options.max_window_samples.max(chunk_size);
    if state.buffer.len() < chunk_size {
        return Ok(None);
    }

    let mut latest_active = state.latest_text.clone();
    while state.buffer.len() >= chunk_size {
        let remaining_window = max_window.saturating_sub(state.audio_accum.len());
        if remaining_window == 0 {
            let final_max = state.options.max_new_tokens_final;
            let committed = run_step(state, final_max, true)?;
            state.commit_active_window_text(&committed);
            latest_active.clear();
            continue;
        }
        let drain_len = if state.options.coalesce_backlog {
            let whole_chunks = (state.buffer.len() / chunk_size) * chunk_size;
            whole_chunks.min(remaining_window)
        } else {
            chunk_size.min(remaining_window)
        };
        let merged_chunks = (drain_len / chunk_size).max(1);
        let chunk: Vec<f32> = state.buffer.drain(..drain_len).collect();
        state.audio_accum.extend_from_slice(&chunk);
        state.chunk_id += merged_chunks;

        if state.audio_accum.len() >= max_window {
            let final_max = state.options.max_new_tokens_final;
            let committed = run_step(state, final_max, true)?;
            state.commit_active_window_text(&committed);
            latest_active.clear();
        } else {
            let max_new = merged_chunks
                .saturating_mul(state.options.max_new_tokens_streaming)
                .min(state.options.max_new_tokens_final);
            latest_active = run_step(state, max_new, false)?;
        }
    }

    Ok(Some(state.composed_text(&latest_active)))
}

/// Drain any trailing buffered audio in fixed `chunk_size` increments, rolling windows at
/// `max_window_samples` and applying a consistent final-step policy.
pub(crate) fn finish_streaming_with<F>(
    state: &mut Qwen3StreamingState,
    mut run_step: F,
) -> Result<String, VoiceError>
where
    F: FnMut(&mut Qwen3StreamingState, usize, bool) -> Result<String, VoiceError>,
{
    let chunk_size = state.options.chunk_size_samples.max(1);
    let max_window = state.options.max_window_samples.max(chunk_size);
    let mut appended_tail = false;
    while !state.buffer.is_empty() {
        let remaining_window = max_window.saturating_sub(state.audio_accum.len());
        if remaining_window == 0 {
            let final_max = state.options.max_new_tokens_final;
            let committed = run_step(state, final_max, true)?;
            state.commit_active_window_text(&committed);
            appended_tail = false;
            continue;
        }
        let take = if state.options.coalesce_backlog {
            state.buffer.len().min(remaining_window)
        } else {
            state.buffer.len().min(chunk_size).min(remaining_window)
        };
        let merged_chunks = (take / chunk_size).max(1);
        let rem: Vec<f32> = state.buffer.drain(..take).collect();
        state.audio_accum.extend_from_slice(&rem);
        state.chunk_id += merged_chunks;
        appended_tail = true;
        if state.audio_accum.len() >= max_window {
            let final_max = state.options.max_new_tokens_final;
            let committed = run_step(state, final_max, true)?;
            state.commit_active_window_text(&committed);
            appended_tail = false;
        } else if !state.buffer.is_empty() {
            let max_new = merged_chunks
                .saturating_mul(state.options.max_new_tokens_streaming)
                .min(state.options.max_new_tokens_final);
            let _ = run_step(state, max_new, false)?;
            appended_tail = false;
        }
    }
    if state.audio_accum.is_empty() {
        return Ok(state.composed_text(""));
    }
    let active_text = if !state.options.enable_second_pass
        && !appended_tail
        && !state.latest_text.is_empty()
        && !state.last_step_hit_token_cap
    {
        state.latest_text.clone()
    } else {
        let needs_final_budget = state.options.enable_second_pass || state.last_step_hit_token_cap;
        let max_new = if needs_final_budget {
            state.options.max_new_tokens_final
        } else {
            state.options.max_new_tokens_streaming
        };
        run_step(state, max_new, needs_final_budget)?
    };
    Ok(state.composed_text(&active_text))
}

impl Qwen3CandleModel {
    pub(crate) fn load_with_device(
        paths: &Qwen3AsrAssetPaths,
        requested_device: Option<Qwen3DeviceMode>,
        cancel: &CancellationToken,
    ) -> Result<Self, VoiceError> {
        if cancel.is_cancelled() {
            return Err(VoiceError::SessionCancelled);
        }
        let (device, device_mode) = acquire_device(requested_device)?;
        let config = Qwen3AsrConfig::from_file(&paths.config_path)?;
        let tokenizer = Qwen3Tokenizer::from_files(&paths.vocab_path, &paths.merges_path)?;

        let expected_sha = paths.source_weights_sha256.as_deref();
        if !is_valid_q8_gguf(&paths.q8_gguf_path, expected_sha) {
            return Err(VoiceError::Backend(format!(
                "Qwen3-ASR Q8_0 GGUF '{}' is missing or invalid; reinstall Qwen3-ASR in Dictation settings",
                paths.q8_gguf_path.display()
            )));
        }

        if cancel.is_cancelled() {
            return Err(VoiceError::SessionCancelled);
        }

        let mut reader = BufReader::new(open_shared_read(&paths.q8_gguf_path).map_err(|err| {
            VoiceError::Backend(format!(
                "Failed opening Qwen3-ASR Q8_0 GGUF '{}': {err}",
                paths.q8_gguf_path.display()
            ))
        })?);
        let ct = gguf_file::Content::read(&mut reader)
            .map_err(|err| map_candle_err("read GGUF header", err))?;

        let mut enc_weights = HashMap::new();
        let names: Vec<String> = ct.tensor_infos.keys().cloned().collect();
        for name in &names {
            if name.starts_with("thinker.audio_tower.") {
                let qt = ct
                    .tensor(&mut reader, name, &device)
                    .map_err(|err| map_candle_err(&format!("read encoder tensor '{name}'"), err))?;
                // Use native F16 on Apple Silicon Metal GPU and native F32 on CPU to avoid
                // slow software F16 conversion across Conv2d/LayerNorm/GEMM ops on CPU.
                let t = match device_mode {
                    Qwen3DeviceMode::Metal => qt
                        .dequantize_f16(&device)
                        .map_err(|err| map_candle_err(&format!("dequantize f16 '{name}'"), err))?,
                    Qwen3DeviceMode::Cpu => qt
                        .dequantize(&device)
                        .map_err(|err| map_candle_err(&format!("dequantize f32 '{name}'"), err))?,
                };
                enc_weights.insert(name.clone(), t);
            }
        }

        let audio_encoder = AudioEncoder::load(
            &enc_weights,
            "thinker.audio_tower",
            &config.thinker_config.audio_config,
            &device,
        )?;
        let text_decoder = TextDecoder::load_gguf(
            &paths.q8_gguf_path,
            &ct,
            &mut reader,
            "thinker.model",
            &config.thinker_config.text_config,
            &device,
        )?;

        let mel_extractor = Qwen3MelExtractor::new(config.thinker_config.audio_config.num_mel_bins);
        let compute_dtype = text_decoder.compute_dtype();
        let (cos_table_4d, sin_table_4d) = Self::build_rope_tables(
            &config.thinker_config.text_config,
            DEFAULT_MAX_ROPE_POS,
            compute_dtype,
            &device,
        )?;

        Ok(Self {
            audio_encoder,
            text_decoder,
            mel_extractor,
            tokenizer,
            config,
            device,
            device_mode,
            cos_table_4d,
            sin_table_4d,
            max_rope_pos: DEFAULT_MAX_ROPE_POS,
        })
    }

    pub(crate) fn device_mode(&self) -> Qwen3DeviceMode {
        self.device_mode
    }

    fn build_rope_tables(
        text_cfg: &TextDecoderConfig,
        max_pos: usize,
        compute_dtype: DType,
        device: &Device,
    ) -> Result<(Tensor, Tensor), VoiceError> {
        let (cos, sin) = compute_mrope_cos_sin(
            max_pos,
            text_cfg.head_dim,
            text_cfg.rope_theta,
            &text_cfg.mrope_section(),
            text_cfg.mrope_interleaved(),
            device,
        )
        .map_err(|err| map_candle_err("compute MRoPE tables", err))?;
        let cos4d = cos
            .to_dtype(compute_dtype)
            .and_then(|t| t.unsqueeze(0))
            .and_then(|t| t.unsqueeze(0))
            .map_err(|err| map_candle_err("shape MRoPE cos table", err))?;
        let sin4d = sin
            .to_dtype(compute_dtype)
            .and_then(|t| t.unsqueeze(0))
            .and_then(|t| t.unsqueeze(0))
            .map_err(|err| map_candle_err("shape MRoPE sin table", err))?;
        Ok((cos4d, sin4d))
    }

    fn ensure_rope_capacity(&mut self, needed_pos: usize) -> Result<(), VoiceError> {
        if needed_pos <= self.max_rope_pos {
            return Ok(());
        }
        let next_cap = needed_pos.next_power_of_two().max(self.max_rope_pos * 2);
        let (cos, sin) = Self::build_rope_tables(
            &self.config.thinker_config.text_config,
            next_cap,
            self.text_decoder.compute_dtype(),
            &self.device,
        )?;
        self.cos_table_4d = cos;
        self.sin_table_4d = sin;
        self.max_rope_pos = next_cap;
        Ok(())
    }

    fn build_prompt_ids(
        &self,
        forced_language: Option<&str>,
        prefix_ids: Option<&[u32]>,
    ) -> Result<(Vec<u32>, Vec<u32>), VoiceError> {
        build_prompt_ids_with_tokenizer(
            &self.config.thinker_config,
            &self.tokenizer,
            forced_language,
            prefix_ids,
        )
    }

    fn generate(
        &mut self,
        audio_embeds: &Tensor,
        forced_language: Option<&str>,
        prefix_ids: Option<&[u32]>,
        max_new_tokens: usize,
        cancel: &CancellationToken,
    ) -> Result<Vec<u32>, VoiceError> {
        if cancel.is_cancelled() {
            return Err(VoiceError::SessionCancelled);
        }
        let num_audio_tokens = audio_embeds.dims()[0];
        let (before_ids, after_ids) = self.build_prompt_ids(forced_language, prefix_ids)?;
        let seq_len = before_ids.len() + num_audio_tokens + after_ids.len();
        self.ensure_rope_capacity(seq_len + max_new_tokens + 2)?;

        // Open the GGUF embedding handle strictly for the duration of this decode call
        // and drop it immediately on return so idle cached engines never lock the file.
        let gguf_file = self.text_decoder.open_embedding_file()?;
        let before_emb = self
            .text_decoder
            .embed_ids_with_file(&before_ids, gguf_file.as_ref())?;
        let after_emb = self
            .text_decoder
            .embed_ids_with_file(&after_ids, gguf_file.as_ref())?;
        let compute_dtype = before_emb.dtype();
        let audio_emb = audio_embeds
            .to_dtype(compute_dtype)
            .map_err(|err| map_candle_err("cast audio embeddings", err))?;

        let hidden_states = Tensor::cat(&[&before_emb, &audio_emb, &after_emb], 0)
            .and_then(|t| t.unsqueeze(0))
            .map_err(|err| map_candle_err("concat decoder prefill embeddings", err))?;

        let cos = self
            .cos_table_4d
            .narrow(2, 0, seq_len)
            .map_err(|err| map_candle_err("slice prefill cos", err))?;
        let sin = self
            .sin_table_4d
            .narrow(2, 0, seq_len)
            .map_err(|err| map_candle_err("slice prefill sin", err))?;
        let mask = create_causal_mask(seq_len, 0, compute_dtype, &self.device)
            .map_err(|err| map_candle_err("create prefill causal mask", err))?;
        let mut kv_cache = KvCache::new(self.config.thinker_config.text_config.num_hidden_layers);

        let mut next_logits = self
            .text_decoder
            .forward_last(&hidden_states, &cos, &sin, &mut kv_cache, Some(&mask))
            .map_err(|err| map_candle_err("decoder prefill", err))?;

        let first_tok = next_logits
            .argmax(1)
            .and_then(|t| t.to_vec1::<u32>())
            .map_err(|err| map_candle_err("prefill argmax", err))?[0];

        let mut generated_ids = Vec::new();
        let mut current_pos = seq_len;

        if first_tok != ENDOFTEXT_TOKEN_ID && first_tok != IM_END_TOKEN_ID && max_new_tokens > 0 {
            generated_ids.push(first_tok);
            let mut prev_tok = first_tok;

            for _ in 1..max_new_tokens {
                if cancel.is_cancelled() {
                    return Err(VoiceError::SessionCancelled);
                }
                let next_emb = self
                    .text_decoder
                    .embed_ids_with_file(&[prev_tok], gguf_file.as_ref())?
                    .unsqueeze(0)
                    .map_err(|err| map_candle_err("unsqueeze decode embedding", err))?;
                let new_cos = self
                    .cos_table_4d
                    .narrow(2, current_pos, 1)
                    .map_err(|err| map_candle_err("slice decode cos", err))?;
                let new_sin = self
                    .sin_table_4d
                    .narrow(2, current_pos, 1)
                    .map_err(|err| map_candle_err("slice decode sin", err))?;

                next_logits = self
                    .text_decoder
                    .forward_last(&next_emb, &new_cos, &new_sin, &mut kv_cache, None)
                    .map_err(|err| map_candle_err("decoder step", err))?;
                let next_tok = next_logits
                    .argmax(1)
                    .and_then(|t| t.to_vec1::<u32>())
                    .map_err(|err| map_candle_err("decode argmax", err))?[0];
                current_pos += 1;

                if next_tok == ENDOFTEXT_TOKEN_ID || next_tok == IM_END_TOKEN_ID {
                    break;
                }
                generated_ids.push(next_tok);
                prev_tok = next_tok;
            }
        }

        Ok(generated_ids)
    }

    fn run_streaming_step(
        &mut self,
        state: &mut Qwen3StreamingState,
        max_new_tokens: usize,
        is_final: bool,
        cancel: &CancellationToken,
    ) -> Result<String, VoiceError> {
        let (mel_data, n_mels, n_frames) = self.mel_extractor.extract(&state.audio_accum)?;
        let mel = Tensor::from_vec(mel_data, (n_mels, n_frames), &self.device)
            .map_err(|err| map_candle_err("upload mel tensor", err))?;
        let audio_embeds =
            self.audio_encoder
                .forward_incremental(&mel, &mut state.encoder_cache, cancel)?;

        let prefix_ids: Option<Vec<u32>> = compute_prefix_ids(state, is_final).map(|s| s.to_vec());
        let forced_lang = state.options.language.as_deref();
        let gen_ids = self.generate(
            &audio_embeds,
            forced_lang,
            prefix_ids.as_deref(),
            max_new_tokens,
            cancel,
        )?;

        let mut full_ids =
            Vec::with_capacity(prefix_ids.as_ref().map_or(0, Vec::len) + gen_ids.len());
        if let Some(ref pids) = prefix_ids {
            full_ids.extend_from_slice(pids);
        }
        full_ids.extend_from_slice(&gen_ids);

        let (_lang, text) = self.tokenizer.parse_transcript(&full_ids, forced_lang);
        state.last_step_hit_token_cap = max_new_tokens > 0 && gen_ids.len() >= max_new_tokens;
        state.raw_token_ids = full_ids;
        state.latest_text = text.clone();
        Ok(text)
    }

    pub(crate) fn feed_streaming(
        &mut self,
        state: &mut Qwen3StreamingState,
        samples: &[f32],
        cancel: &CancellationToken,
    ) -> Result<Option<String>, VoiceError> {
        feed_streaming_with(state, samples, |st, max_new, is_final| {
            self.run_streaming_step(st, max_new, is_final, cancel)
        })
    }

    pub(crate) fn finish_streaming(
        &mut self,
        state: &mut Qwen3StreamingState,
        cancel: &CancellationToken,
    ) -> Result<String, VoiceError> {
        finish_streaming_with(state, |st, max_new, is_final| {
            self.run_streaming_step(st, max_new, is_final, cancel)
        })
    }

    pub(crate) fn transcribe_pcm16(
        &mut self,
        samples: &[i16],
        language_hint: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<String, VoiceError> {
        if samples.is_empty() {
            return Err(VoiceError::EmptyAudio);
        }
        if cancel.is_cancelled() {
            return Err(VoiceError::SessionCancelled);
        }
        let forced_lang = language_hint.and_then(normalize_qwen3_language_hint);
        let mut segments = Vec::new();
        for chunk in samples.chunks(BATCH_WINDOW_SAMPLES) {
            if cancel.is_cancelled() {
                return Err(VoiceError::SessionCancelled);
            }
            let floats: Vec<f32> = chunk.iter().map(|&s| f32::from(s) / 32768.0).collect();
            let (mel_data, n_mels, n_frames) = self.mel_extractor.extract(&floats)?;
            let mel = Tensor::from_vec(mel_data, (n_mels, n_frames), &self.device)
                .map_err(|err| map_candle_err("upload batch mel tensor", err))?;
            let mut cache = EncoderCache::new();
            let audio_embeds = self
                .audio_encoder
                .forward_incremental(&mel, &mut cache, cancel)?;
            let gen_ids = self.generate(
                &audio_embeds,
                forced_lang.as_deref(),
                None,
                BATCH_MAX_NEW_TOKENS,
                cancel,
            )?;
            let (_lang, text) = self
                .tokenizer
                .parse_transcript(&gen_ids, forced_lang.as_deref());
            if !text.is_empty() {
                segments.push(text);
            }
        }
        Ok(super::join_transcript_segments(&segments))
    }
}

fn build_prompt_ids_with_tokenizer(
    cfg: &crate::dictation::qwen3_asr::ThinkerConfig,
    tokenizer: &Qwen3Tokenizer,
    forced_language: Option<&str>,
    prefix_ids: Option<&[u32]>,
) -> Result<(Vec<u32>, Vec<u32>), VoiceError> {
    let before_ids = vec![
        IM_START_TOKEN_ID,
        TOK_SYSTEM,
        TOK_NEWLINE,
        IM_END_TOKEN_ID,
        TOK_NEWLINE,
        IM_START_TOKEN_ID,
        TOK_USER,
        TOK_NEWLINE,
        cfg.audio_start_token_id as u32,
    ];
    let mut after_ids = vec![
        cfg.audio_end_token_id as u32,
        IM_END_TOKEN_ID,
        TOK_NEWLINE,
        IM_START_TOKEN_ID,
        TOK_ASSISTANT,
        TOK_NEWLINE,
    ];
    if let Some(lang) = forced_language {
        let prompt = format!("language {lang}");
        let encoded = tokenizer.encode(&prompt)?;
        after_ids.extend_from_slice(&encoded);
        after_ids.push(ASR_TEXT_SEP_TOKEN_ID);
    }
    if let Some(pids) = prefix_ids {
        after_ids.extend_from_slice(pids);
    }
    Ok((before_ids, after_ids))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_test_gguf(
        path: &Path,
        include_embed_tensor: bool,
        arch: Option<&str>,
        preset: Option<&str>,
        source_sha: Option<&str>,
    ) {
        let tensor = Tensor::zeros((1, 32), DType::F32, &Device::Cpu).unwrap();
        let qt = QTensor::quantize(&tensor, GgmlDType::Q8_0).unwrap();
        let tensor_name = if include_embed_tensor {
            "thinker.model.embed_tokens.weight"
        } else {
            "other.weight"
        };
        let arch_val = arch.map(|s| gguf_file::Value::String(s.to_owned()));
        let preset_val = preset.map(|s| gguf_file::Value::String(s.to_owned()));
        let sha_val = source_sha.map(|s| gguf_file::Value::String(s.to_owned()));
        let mut meta: Vec<(&str, &gguf_file::Value)> = Vec::new();
        if let Some(ref v) = arch_val {
            meta.push((GGUF_META_ARCH, v));
        }
        if let Some(ref v) = preset_val {
            meta.push((GGUF_META_PRESET, v));
        }
        if let Some(ref v) = sha_val {
            meta.push((GGUF_META_SOURCE_SHA256, v));
        }
        let mut writer = BufWriter::new(File::create(path).unwrap());
        gguf_file::write(&mut writer, &meta, &[(tensor_name, &qt)]).unwrap();
    }

    #[test]
    fn is_valid_q8_gguf_fails_closed_on_missing_or_mismatched_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let valid = dir.path().join("valid.gguf");
        write_test_gguf(
            &valid,
            true,
            Some("qwen3_asr"),
            Some("q8_0"),
            Some("abc123"),
        );
        assert!(is_valid_q8_gguf(&valid, Some("abc123")));
        assert!(is_valid_q8_gguf(&valid, None));
        assert!(!is_valid_q8_gguf(&valid, Some("different")));

        // Missing source_sha256 must fail closed when an expected SHA is supplied.
        let missing_sha = dir.path().join("missing_sha.gguf");
        write_test_gguf(&missing_sha, true, Some("qwen3_asr"), Some("q8_0"), None);
        assert!(
            !is_valid_q8_gguf(&missing_sha, Some("abc123")),
            "GGUF lacking source_sha256 must fail closed when expected_source_sha256 is Some"
        );
        assert!(is_valid_q8_gguf(&missing_sha, None));

        // Missing or mismatched architecture must fail closed.
        let missing_arch = dir.path().join("missing_arch.gguf");
        write_test_gguf(&missing_arch, true, None, Some("q8_0"), Some("abc123"));
        assert!(!is_valid_q8_gguf(&missing_arch, Some("abc123")));
        assert!(!is_valid_q8_gguf(&missing_arch, None));

        let wrong_arch = dir.path().join("wrong_arch.gguf");
        write_test_gguf(
            &wrong_arch,
            true,
            Some("llama"),
            Some("q8_0"),
            Some("abc123"),
        );
        assert!(!is_valid_q8_gguf(&wrong_arch, Some("abc123")));
        assert!(!is_valid_q8_gguf(&wrong_arch, None));

        // Missing or mismatched quantization preset must fail closed.
        let wrong_preset = dir.path().join("wrong_preset.gguf");
        write_test_gguf(
            &wrong_preset,
            true,
            Some("qwen3_asr"),
            Some("q4_0"),
            Some("abc123"),
        );
        assert!(!is_valid_q8_gguf(&wrong_preset, Some("abc123")));
        assert!(!is_valid_q8_gguf(&wrong_preset, None));

        // Missing embed_tokens tensor must fail closed.
        let missing_embed = dir.path().join("missing_embed.gguf");
        write_test_gguf(
            &missing_embed,
            false,
            Some("qwen3_asr"),
            Some("q8_0"),
            Some("abc123"),
        );
        assert!(!is_valid_q8_gguf(&missing_embed, Some("abc123")));
    }

    #[test]
    fn build_prompt_ids_preserves_forced_language_when_prefix_reuse_active() {
        let vocab = r#"{
            "language": 11528,
            "ĠChinese": 8453,
            "Hello": 9707,
            "l": 1, "a": 2, "n": 3, "g": 4, "u": 5, "e": 6,
            "Ġ": 7, "C": 8, "h": 9, "i": 10, "s": 11,
            "la": 20, "lan": 21, "lang": 22, "langu": 23, "langua": 24, "languag": 25,
            "ĠC": 30, "ĠCh": 31, "ĠChi": 32, "ĠChin": 33, "ĠChine": 34, "ĠChines": 35
        }"#;
        let merges = "l a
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
        let tokenizer = Qwen3Tokenizer::from_str(vocab, merges).unwrap();
        let cfg: crate::dictation::qwen3_asr::ThinkerConfig =
            serde_json::from_str(r#"{"audio_config":{},"text_config":{}}"#).unwrap();

        let (_before, after) =
            build_prompt_ids_with_tokenizer(&cfg, &tokenizer, Some("Chinese"), Some(&[9707, 42]))
                .unwrap();

        let expected_tail = [11528u32, 8453, ASR_TEXT_SEP_TOKEN_ID, 9707, 42];
        assert!(
            after.ends_with(&expected_tail),
            "expected prompt tail {expected_tail:?}, got {after:?}"
        );

        let (_before2, after2) = build_prompt_ids_with_tokenizer(
            &cfg,
            &tokenizer,
            None,
            Some(&[11528, 8453, ASR_TEXT_SEP_TOKEN_ID, 9707]),
        )
        .unwrap();
        assert!(after2.ends_with(&[11528, 8453, ASR_TEXT_SEP_TOKEN_ID, 9707]));
    }

    #[test]
    fn streaming_quantize_safetensors_to_q8_gguf_roundtrips_and_validates() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let st_path = dir.path().join("model.safetensors");
        let gguf_path = dir.path().join("qwen3-asr-0.6b-q8_0.gguf");

        let embed_vals: Vec<f32> = (0..32).map(|i| (i as f32) * 0.01).collect();
        let mut embed_bytes = Vec::with_capacity(embed_vals.len() * 4);
        for v in &embed_vals {
            embed_bytes.extend_from_slice(&v.to_le_bytes());
        }
        let audio_bytes = vec![0u8; 16 * 4];
        let lm_head_bytes = vec![0u8; 32 * 4];

        let off0 = 0usize;
        let off1 = off0 + embed_bytes.len();
        let off2 = off1 + audio_bytes.len();
        let off3 = off2 + lm_head_bytes.len();
        let header = serde_json::json!({
            "__metadata__": { "format": "pt" },
            "thinker.model.embed_tokens.weight": {
                "dtype": "F32",
                "shape": [1, 32],
                "data_offsets": [off0, off1]
            },
            "thinker.audio_tower.bias": {
                "dtype": "F32",
                "shape": [16],
                "data_offsets": [off1, off2]
            },
            "thinker.lm_head.weight": {
                "dtype": "F32",
                "shape": [1, 32],
                "data_offsets": [off2, off3]
            }
        });
        let header_bytes = serde_json::to_vec(&header).unwrap();
        let mut f = File::create(&st_path).unwrap();
        f.write_all(&(header_bytes.len() as u64).to_le_bytes())
            .unwrap();
        f.write_all(&header_bytes).unwrap();
        f.write_all(&embed_bytes).unwrap();
        f.write_all(&audio_bytes).unwrap();
        f.write_all(&lm_head_bytes).unwrap();
        f.sync_all().unwrap();

        let progress_calls = std::sync::atomic::AtomicUsize::new(0);
        let cb = |done: usize, total: usize| {
            assert!(done <= total);
            assert_eq!(total, 2, "lm_head must be skipped from quantization count");
            progress_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        };
        let sha_path = dir.path().join("qwen3-asr-0.6b-q8_0.gguf.sha256");
        quantize_safetensors_to_q8_gguf(
            &st_path,
            &gguf_path,
            Some(&sha_path),
            Some("deadbeef"),
            &CancellationToken::new(),
            Some(&cb),
        )
        .unwrap();
        assert!(
            sha_path.exists(),
            "sidecar must be written before atomic GGUF rename"
        );

        assert_eq!(progress_calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert!(is_valid_q8_gguf(&gguf_path, Some("deadbeef")));
        assert!(!is_valid_q8_gguf(&gguf_path, Some("other")));

        let mut reader = BufReader::new(File::open(&gguf_path).unwrap());
        let ct = gguf_file::Content::read(&mut reader).unwrap();
        assert!(
            ct.tensor_infos
                .contains_key("thinker.model.embed_tokens.weight")
        );
        assert!(ct.tensor_infos.contains_key("thinker.audio_tower.bias"));
        assert!(!ct.tensor_infos.contains_key("thinker.lm_head.weight"));
    }

    #[test]
    fn quantize_safetensors_checks_cancellation_before_atomic_rename() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let st_path = dir.path().join("model.safetensors");
        let gguf_path = dir.path().join("qwen3-asr-0.6b-q8_0.gguf");

        let embed_bytes = vec![0u8; 32 * 4];
        let header = serde_json::json!({
            "thinker.model.embed_tokens.weight": {
                "dtype": "F32",
                "shape": [1, 32],
                "data_offsets": [0, embed_bytes.len()]
            }
        });
        let header_bytes = serde_json::to_vec(&header).unwrap();
        let mut f = File::create(&st_path).unwrap();
        f.write_all(&(header_bytes.len() as u64).to_le_bytes())
            .unwrap();
        f.write_all(&header_bytes).unwrap();
        f.write_all(&embed_bytes).unwrap();
        f.sync_all().unwrap();

        let cancel = CancellationToken::new();
        let cancel_on_last = cancel.clone();
        // Cancel right as the final tensor finishes quantizing — before the GGUF file write & rename.
        let cb = move |done: usize, total: usize| {
            if done == total {
                cancel_on_last.cancel();
            }
        };
        let sha_path = dir.path().join("qwen3-asr-0.6b-q8_0.gguf.sha256");
        let res = quantize_safetensors_to_q8_gguf(
            &st_path,
            &gguf_path,
            Some(&sha_path),
            Some("deadbeef"),
            &cancel,
            Some(&cb),
        );
        assert!(
            matches!(res, Err(VoiceError::SessionCancelled)),
            "expected SessionCancelled before rename, got {res:?}"
        );
        assert!(
            !gguf_path.exists(),
            "GGUF must never be published when cancelled before atomic rename"
        );
        assert!(
            !sha_path.exists(),
            "sidecar must never remain when cancelled before atomic GGUF rename"
        );
        let leftover_tmps: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(
            leftover_tmps.is_empty(),
            "TempFileGuard must clean up temp GGUF on cancellation: {leftover_tmps:?}"
        );
    }

    #[test]
    fn feed_streaming_large_chunk_matches_incremental_chunk_size_steps() {
        let chunk_size = 12_800usize;
        // 6.6 seconds of audio: 8 full 0.8s chunks + 3,200 trailing samples.
        let total_samples = chunk_size * 8 + 3_200;
        let audio: Vec<f32> = (0..total_samples)
            .map(|i| ((i % 257) as f32) / 512.0)
            .collect();

        let run_schedule = |feeds: Vec<&[f32]>| -> (Vec<(usize, usize, usize, bool)>, String) {
            let mut state = Qwen3StreamingState::new(Qwen3StreamingOptions {
                chunk_size_samples: chunk_size,
                enable_second_pass: false,
                ..Default::default()
            });
            let mut steps = Vec::new();
            let mut step_fn = |st: &mut Qwen3StreamingState, max_new: usize, is_final: bool| {
                steps.push((st.audio_accum.len(), st.chunk_id, max_new, is_final));
                // Simulate producing 6 tokens per chunk (48+ tokens total across 8+ chunks,
                // which would have been silently truncated to 32 tokens if drained in one shot).
                let text = (1..=st.chunk_id)
                    .map(|c| format!("tok{c}"))
                    .collect::<Vec<_>>()
                    .join(" ");
                st.latest_text = text.clone();
                Ok(text)
            };
            for slice in feeds {
                let _ = feed_streaming_with(&mut state, slice, &mut step_fn).unwrap();
            }
            let final_text = finish_streaming_with(&mut state, &mut step_fn).unwrap();
            (steps, final_text)
        };

        // Incremental 0.8s chunk-by-chunk feeding.
        let small_feeds: Vec<&[f32]> = audio.chunks(chunk_size).collect();
        let (small_steps, small_text) = run_schedule(small_feeds);

        // Single multi-second large feed (up to 10s allowed by streaming contract).
        let (big_steps, big_text) = run_schedule(vec![&audio[..]]);

        assert_eq!(
            big_steps, small_steps,
            "large single feed must advance in identical fixed chunk_size steps"
        );
        assert_eq!(big_text, small_text);
        assert_eq!(
            small_steps.len(),
            9,
            "8 full chunks + 1 trailing chunk must execute 9 steps without collapsing"
        );
        assert!(big_text.contains("tok9"));
    }

    #[test]
    fn feed_streaming_over_30s_audio_triggers_real_window_rollover() {
        let chunk_size = 12_800usize;
        let max_window = DEFAULT_STREAMING_MAX_WINDOW_SAMPLES; // 480_000 (30s)
        // Real 35s audio (560_000 samples) fed in 5s chunks without touching internal state.
        let audio = vec![0.05f32; 16_000 * 35];

        let mut state = Qwen3StreamingState::new(Qwen3StreamingOptions {
            chunk_size_samples: chunk_size,
            max_window_samples: max_window,
            enable_second_pass: false,
            ..Default::default()
        });
        let observed_max_accum = std::cell::Cell::new(0usize);
        let rollover_steps = std::cell::Cell::new(0usize);
        let window_index = std::cell::Cell::new(0usize);

        let mut step_fn = |st: &mut Qwen3StreamingState, max_new: usize, is_final: bool| {
            observed_max_accum.set(observed_max_accum.get().max(st.audio_accum.len()));
            assert!(
                st.audio_accum.len() <= max_window,
                "audio_accum must stay bounded by 30s hard cap ({max_window}), got {}",
                st.audio_accum.len()
            );
            let label = if is_final {
                rollover_steps.set(rollover_steps.get() + 1);
                let idx = window_index.get() + 1;
                window_index.set(idx);
                assert_eq!(max_new, st.options.max_new_tokens_final);
                format!("第{idx}段")
            } else {
                "尾段".to_owned()
            };
            st.latest_text = label.clone();
            Ok(label)
        };

        for feed in audio.chunks(16_000 * 5) {
            let _ = feed_streaming_with(&mut state, feed, &mut step_fn).unwrap();
        }
        assert_eq!(
            rollover_steps.get(),
            1,
            "feeding 35s of audio must trigger exactly one 30s window rollover"
        );
        assert_eq!(
            state.committed_window_segments,
            vec!["第1段".to_owned()],
            "first 30s window must be committed on rollover"
        );
        assert!(
            state.audio_accum.len() <= 16_000 * 5,
            "post-rollover audio_accum must only hold remaining ~5s tail, got {}",
            state.audio_accum.len()
        );

        let final_text = finish_streaming_with(&mut state, &mut step_fn).unwrap();
        assert_eq!(observed_max_accum.get(), max_window);
        assert_eq!(final_text, "第1段尾段");
    }

    #[test]
    fn streaming_state_window_commit_resets_accum_and_joins_cjk_segments() {
        let mut state = Qwen3StreamingState::new(Qwen3StreamingOptions::default());
        state.audio_accum.resize(480_000, 0.1);
        state.chunk_id = 37;
        state.raw_token_ids = vec![1, 2, 3];
        state.latest_text = "第一段文字".into();

        state.commit_active_window_text("第一段文字");
        assert!(state.audio_accum.is_empty());
        assert_eq!(state.chunk_id, 0);
        assert!(state.raw_token_ids.is_empty());
        assert!(state.has_audio());
        assert_eq!(state.composed_text("第二段文字"), "第一段文字第二段文字");
    }

    #[test]
    fn read_exact_at_reads_arbitrary_offsets_and_detects_eof() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("random_read.bin");
        let payload: Vec<u8> = (0u8..=255).cycle().take(4096).collect();
        fs::write(&path, &payload).unwrap();

        let file = File::open(&path).unwrap();
        let mut buf = [0u8; 64];
        read_exact_at(&file, &mut buf, 137).unwrap();
        assert_eq!(&buf, &payload[137..137 + 64]);

        // Reading across EOF must fail with UnexpectedEof.
        let mut eof_buf = [0u8; 32];
        let err = read_exact_at(&file, &mut eof_buf, 4080).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn dequantize_q8_0_row_matches_exact_values() {
        // 2 blocks (64 floats): block 0 scale = 0.5 (f16 0x3800), block 1 scale = 2.0 (f16 0x4000)
        let mut raw = Vec::with_capacity(Q8_0_BLOCK_BYTES * 2);
        raw.extend_from_slice(&0x3800u16.to_le_bytes());
        for i in 0..32i8 {
            raw.push((i - 16) as u8);
        }
        raw.extend_from_slice(&0x4000u16.to_le_bytes());
        for i in 0..32i8 {
            raw.push((i - 10) as u8);
        }

        let mut out = vec![0.0f32; 64];
        dequantize_q8_0_row(&raw, &mut out);
        for i in 0..32 {
            assert!((out[i] - ((i as i8 - 16) as f32) * 0.5).abs() < 1e-6);
            assert!((out[32 + i] - ((i as i8 - 10) as f32) * 2.0).abs() < 1e-6);
        }
    }

    #[test]
    fn cpu_streaming_options_use_larger_stride_and_coalesce_backlog() {
        let metal = Qwen3StreamingOptions::for_device(Qwen3DeviceMode::Metal);
        let cpu = Qwen3StreamingOptions::for_device(Qwen3DeviceMode::Cpu);
        assert_eq!(metal.chunk_size_samples, METAL_STREAMING_CHUNK_SAMPLES);
        assert!(!metal.coalesce_backlog);
        assert_eq!(cpu.chunk_size_samples, CPU_STREAMING_CHUNK_SAMPLES);
        assert!(cpu.chunk_size_samples > metal.chunk_size_samples);
        assert!(cpu.coalesce_backlog);
    }

    #[test]
    fn coalesce_backlog_collapses_multi_chunk_burst_into_single_step_and_preserves_window_rollover()
    {
        use std::cell::Cell;

        let mut opts = Qwen3StreamingOptions::for_device(Qwen3DeviceMode::Cpu);
        opts.max_window_samples = CPU_STREAMING_CHUNK_SAMPLES * 4; // 8 s window for test
        let mut state = Qwen3StreamingState::new(opts);

        let partial_steps = Cell::new(0usize);
        let final_steps = Cell::new(0usize);
        let mut step_fn = |st: &mut Qwen3StreamingState, _max_new: usize, is_final: bool| {
            if is_final {
                final_steps.set(final_steps.get() + 1);
                Ok(format!("win{}", final_steps.get()))
            } else {
                partial_steps.set(partial_steps.get() + 1);
                let label = format!("p{}", partial_steps.get());
                st.latest_text = label.clone();
                Ok(label)
            }
        };

        // Feed 3 full chunks (6 s) in one burst: CPU coalescing must invoke only 1 partial pass.
        let burst = vec![0.02f32; CPU_STREAMING_CHUNK_SAMPLES * 3];
        let out = feed_streaming_with(&mut state, &burst, &mut step_fn).unwrap();
        assert_eq!(out.as_deref(), Some("p1"));
        assert_eq!(partial_steps.get(), 1);
        assert_eq!(state.chunk_id, 3);
        assert_eq!(state.audio_accum.len(), CPU_STREAMING_CHUNK_SAMPLES * 3);

        // Feed 3 more chunks (crossing the 4-chunk window boundary + 2 chunks into next window):
        // must commit window 1 with is_final=true and execute 1 coalesced partial on window 2.
        let out2 = feed_streaming_with(&mut state, &burst, &mut step_fn).unwrap();
        assert_eq!(final_steps.get(), 1);
        assert_eq!(partial_steps.get(), 2);
        assert_eq!(out2.as_deref(), Some("win1 p2"));

        // Finish with 1.5 chunks trailing: must drain into single final refinement step without
        // wasting an extra intermediate partial step.
        state
            .buffer
            .extend(vec![0.01f32; CPU_STREAMING_CHUNK_SAMPLES + 8_000]);
        let final_text = finish_streaming_with(&mut state, &mut step_fn).unwrap();
        assert_eq!(partial_steps.get(), 2);
        assert_eq!(final_steps.get(), 2);
        assert_eq!(final_text, "win1 win2");
    }

    #[test]
    fn acquire_device_cpu_always_succeeds_and_auto_matches_probe() {
        let (_dev, mode) = acquire_device(Some(Qwen3DeviceMode::Cpu)).unwrap();
        assert_eq!(mode, Qwen3DeviceMode::Cpu);

        let (_auto_dev, auto_mode) = acquire_device(None).unwrap();
        assert_eq!(auto_mode, probe_device());
    }

    #[test]
    fn feed_streaming_scales_token_cap_for_coalesced_cpu_backlog() {
        let mut opts = Qwen3StreamingOptions::for_device(Qwen3DeviceMode::Cpu);
        opts.max_window_samples = CPU_STREAMING_CHUNK_SAMPLES * 6;
        opts.max_new_tokens_streaming = 48;
        opts.max_new_tokens_final = 128;
        let mut state = Qwen3StreamingState::new(opts);

        let mut observed_caps = Vec::new();
        let mut step_fn = |st: &mut Qwen3StreamingState, max_new: usize, _is_final: bool| {
            observed_caps.push(max_new);
            st.latest_text = format!("cap={max_new}");
            Ok(st.latest_text.clone())
        };

        // 2 coalesced chunks => min(2 * 48, 128) = 96
        let two_chunks = vec![0.02f32; CPU_STREAMING_CHUNK_SAMPLES * 2];
        let _ = feed_streaming_with(&mut state, &two_chunks, &mut step_fn).unwrap();
        // 3 coalesced chunks => min(3 * 48, 128) = 128
        let three_chunks = vec![0.02f32; CPU_STREAMING_CHUNK_SAMPLES * 3];
        let _ = feed_streaming_with(&mut state, &three_chunks, &mut step_fn).unwrap();

        assert_eq!(observed_caps, vec![96, 128]);
    }

    #[test]
    fn finish_streaming_forces_completion_pass_when_streaming_step_hit_token_cap() {
        let mut opts = Qwen3StreamingOptions::for_device(Qwen3DeviceMode::Cpu);
        opts.enable_second_pass = false;
        opts.max_new_tokens_streaming = 48;
        opts.max_new_tokens_final = 128;
        let mut state = Qwen3StreamingState::new(opts);

        let mut calls: Vec<(usize, bool)> = Vec::new();
        let mut step_fn = |st: &mut Qwen3StreamingState, max_new: usize, is_final: bool| {
            calls.push((max_new, is_final));
            if !is_final {
                st.last_step_hit_token_cap = true;
                st.latest_text = "truncated-partial".into();
            } else {
                st.last_step_hit_token_cap = false;
                st.latest_text = "complete-final-transcript".into();
            }
            Ok(st.latest_text.clone())
        };

        // Feed exactly 1 full chunk (leaves buffer empty, so appended_tail == false at finish).
        let one_chunk = vec![0.02f32; CPU_STREAMING_CHUNK_SAMPLES];
        let partial = feed_streaming_with(&mut state, &one_chunk, &mut step_fn).unwrap();
        assert_eq!(partial.as_deref(), Some("truncated-partial"));
        assert!(state.last_step_hit_token_cap);

        // Even with enable_second_pass=false and no trailing audio, hitting the token cap must
        // force a final completion pass at max_new_tokens_final.
        let final_text = finish_streaming_with(&mut state, &mut step_fn).unwrap();
        assert_eq!(final_text, "complete-final-transcript");
        assert_eq!(calls, vec![(48, false), (128, true)]);
    }

    #[test]
    fn embedding_table_gguf_q8_short_opens_without_holding_persistent_file_handle() {
        let dir = tempfile::tempdir().unwrap();
        let gguf_path = dir.path().join("embed-test.gguf");
        let hidden = 64usize;
        let vocab = 3usize;
        let data: Vec<f32> = (0..(vocab * hidden)).map(|i| (i as f32) * 0.05).collect();
        let tensor = Tensor::from_vec(data.clone(), (vocab, hidden), &Device::Cpu).unwrap();
        let qtensor = QTensor::quantize(&tensor, GgmlDType::Q8_0).unwrap();
        {
            let mut file = File::create(&gguf_path).unwrap();
            let refs = vec![("embed_tokens.weight", &qtensor)];
            gguf_file::write(&mut file, &[], &refs).unwrap();
            file.sync_all().unwrap();
        }
        let ct = {
            let mut reader = BufReader::new(File::open(&gguf_path).unwrap());
            gguf_file::Content::read(&mut reader).unwrap()
        };

        let table = EmbeddingTable::from_gguf(
            &gguf_path,
            &ct,
            "embed_tokens.weight",
            &qtensor,
            &Device::Cpu,
        )
        .unwrap();
        assert!(matches!(table, EmbeddingTable::GgufQ8 { .. }));

        // Short-open handle scoped to a single lookup.
        let handle = table.open_file().unwrap();
        assert!(handle.is_some());
        let emb = table.embed_ids_with_file(&[0, 2], handle.as_ref()).unwrap();
        drop(handle);
        assert_eq!(emb.dims(), &[2, hidden]);
        let vals = emb.to_vec2::<f32>().unwrap();
        for col in 0..hidden {
            assert!((vals[0][col] - data[col]).abs() < 0.05);
            assert!((vals[1][col] - data[2 * hidden + col]).abs() < 0.05);
        }

        // Because EmbeddingTable retains no persistent File handle while idle, deleting the file
        // succeeds even while `table` is still alive (and subsequent lookup fails cleanly).
        fs::remove_file(&gguf_path).unwrap();
        assert!(table.open_file().is_err());
    }
}
