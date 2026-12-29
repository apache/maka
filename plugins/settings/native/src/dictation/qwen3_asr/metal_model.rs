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

//! Apple Silicon Metal Q8_0 inference backend for Qwen3-ASR-0.6B powered by Candle.
//!
//! Strictly compiled only on `aarch64-apple-darwin`. Incorporates:
//! - Atomic local `model.safetensors` -> `qwen3-asr-0.6b-q8_0.gguf` quantization cache
//! - Row-level Q8_0 `embed_tokens` lookup via `pread` (`read_exact_at`), eliminating ~622 MB
//!   of redundant F32 GPU embedding memory while preserving bit-exact dequantization
//! - Incremental `AudioEncoder` attention-window caching (`EncoderCache`)
//! - Precomputed 4D MRoPE tables, last-token `lm_head` prefill, mask-free 1-token decode,
//!   and decoupled streaming/final stable Token-ID prefix reuse.

use super::mel::Qwen3MelExtractor;
use super::tokenizer::{
    ASR_TEXT_SEP_TOKEN_ID, ENDOFTEXT_TOKEN_ID, IM_END_TOKEN_ID, IM_START_TOKEN_ID, Qwen3Tokenizer,
    TOK_ASSISTANT, TOK_NEWLINE, TOK_SYSTEM, TOK_USER, normalize_qwen3_language_hint,
};
use super::{AudioEncoderConfig, Qwen3AsrAssetPaths, Qwen3AsrConfig, TextDecoderConfig};
use crate::dictation::streaming::VoiceError;
use candle_core::quantized::{GgmlDType, QMatMul, QTensor, gguf_file};
use candle_core::{DType, Device, IndexOp, Tensor};
use candle_nn::ops::softmax_last_dim;
use candle_nn::{Conv2d, Conv2dConfig, LayerNorm, Linear, Module, RmsNorm};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Seek};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const DEFAULT_MAX_ROPE_POS: usize = 2048;
const Q8_0_BLOCK_ELEMS: usize = 32;
const Q8_0_BLOCK_BYTES: usize = 34; // 2-byte IEEE 754 f16 scale + 32 x i8 quants
const BATCH_WINDOW_SAMPLES: usize = 16_000 * 30;
const BATCH_MAX_NEW_TOKENS: usize = 448;
const GGUF_META_ARCH: &str = "general.architecture";
const GGUF_META_PRESET: &str = "qwen3_asr.quant_preset";
const GGUF_META_SOURCE_SHA256: &str = "qwen3_asr.source_sha256";

fn map_candle_err(context: &str, err: candle_core::Error) -> VoiceError {
    VoiceError::Backend(format!("Qwen3-ASR Metal {context}: {err}"))
}

/// Probe whether an Apple Silicon Metal GPU device can be acquired.
pub(crate) fn probe_metal_device() -> Result<(), String> {
    Device::new_metal(0)
        .map(|_| ())
        .map_err(|err| format!("Apple Silicon Metal device unavailable: {err}"))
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

/// Dequantize a single Q8_0 row (34 bytes per 32-element block) into `out`.
fn dequantize_q8_0_row(raw_row: &[u8], out: &mut [f32]) {
    debug_assert_eq!(raw_row.len() % Q8_0_BLOCK_BYTES, 0);
    debug_assert_eq!(
        out.len(),
        (raw_row.len() / Q8_0_BLOCK_BYTES) * Q8_0_BLOCK_ELEMS
    );

    for (block_idx, block) in raw_row.as_chunks::<Q8_0_BLOCK_BYTES>().0.iter().enumerate() {
        let scale = f16_to_f32(u16::from_le_bytes([block[0], block[1]]));
        let dst = &mut out[block_idx * Q8_0_BLOCK_ELEMS..(block_idx + 1) * Q8_0_BLOCK_ELEMS];
        for (j, slot) in dst.iter_mut().enumerate() {
            *slot = (block[2 + j] as i8 as f32) * scale;
        }
    }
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

fn is_valid_q8_gguf(gguf_path: &Path, expected_source_sha256: Option<&str>) -> bool {
    let Ok(file) = File::open(gguf_path) else {
        return false;
    };
    let mut reader = BufReader::new(file);
    let Ok(ct) = gguf_file::Content::read(&mut reader) else {
        return false;
    };
    if !ct
        .tensor_infos
        .contains_key("thinker.model.embed_tokens.weight")
    {
        return false;
    }
    let arch_ok = matches!(
        ct.metadata.get(GGUF_META_ARCH),
        Some(gguf_file::Value::String(arch)) if arch == "qwen3_asr"
    );
    let preset_ok = matches!(
        ct.metadata.get(GGUF_META_PRESET),
        Some(gguf_file::Value::String(preset)) if preset == "q8_0"
    );
    if !arch_ok || !preset_ok {
        return false;
    }
    if let Some(expected_sha) = expected_source_sha256 {
        let sha_ok = matches!(
            ct.metadata.get(GGUF_META_SOURCE_SHA256),
            Some(gguf_file::Value::String(actual_sha)) if actual_sha == expected_sha
        );
        if !sha_ok {
            return false;
        }
    }
    true
}

pub(crate) fn quantize_safetensors_to_q8_gguf(
    src_safetensors: &Path,
    out_gguf: &Path,
    source_sha256: Option<&str>,
    cancel: &CancellationToken,
) -> Result<(), VoiceError> {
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

    let mut weights = candle_core::safetensors::load(src_safetensors, &Device::Cpu)
        .map_err(|err| map_candle_err("load safetensors for Q8_0 quantization", err))?;
    let mut keys: Vec<String> = weights.keys().cloned().collect();
    keys.sort();

    let mut qtensors: Vec<(String, QTensor)> = Vec::with_capacity(keys.len());
    for key in keys {
        if cancel.is_cancelled() {
            return Err(VoiceError::SessionCancelled);
        }
        let Some(tensor) = weights.remove(&key) else {
            continue;
        };
        if key == "thinker.lm_head.weight" {
            drop(tensor);
            continue;
        }
        let dtype = if key == "thinker.model.embed_tokens.weight"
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
        let qt = QTensor::quantize(&tensor, dtype)
            .map_err(|err| map_candle_err(&format!("quantize tensor '{key}'"), err))?;
        drop(tensor);
        qtensors.push((key, qt));
    }
    drop(weights);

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

    fs::rename(&tmp_path, out_gguf).map_err(|err| {
        VoiceError::Backend(format!(
            "Failed publishing Q8_0 GGUF cache '{}': {err}",
            out_gguf.display()
        ))
    })?;
    guard.disarm();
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
    committed_chunks: usize,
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
        cache.committed_chunks = num_complete_windows * chunks_per_window;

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
    /// On-demand Q8_0 row lookup via `pread` from the GGUF file (0 MB GPU VRAM overhead).
    GgufQ8 {
        file: File,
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
                let file = File::open(gguf_path).map_err(|err| {
                    VoiceError::Backend(format!(
                        "Failed opening Q8_0 GGUF for embedding lookup '{}': {err}",
                        gguf_path.display()
                    ))
                })?;
                return Ok(Self::GgufQ8 {
                    file,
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

    fn embed_ids(&self, ids: &[u32]) -> Result<Tensor, VoiceError> {
        match self {
            Self::GgufQ8 {
                file,
                data_offset,
                vocab_size,
                hidden_size,
                row_bytes,
                device,
            } => {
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
                    file.read_exact_at(&mut raw_row, offset).map_err(|err| {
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

    fn embed_ids(&self, ids: &[u32]) -> Result<Tensor, VoiceError> {
        self.embed_tokens.embed_ids(ids)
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
    pub chunk_size_samples: usize,
    pub unfixed_chunk_num: usize,
    pub unfixed_token_num: usize,
    pub unfixed_token_num_final: usize,
    pub max_new_tokens_streaming: usize,
    pub max_new_tokens_final: usize,
}

impl Default for Qwen3StreamingOptions {
    fn default() -> Self {
        Self {
            language: None,
            chunk_size_samples: 12_800,
            unfixed_chunk_num: 2,
            unfixed_token_num: 5,
            unfixed_token_num_final: 1,
            max_new_tokens_streaming: 32,
            max_new_tokens_final: 96,
        }
    }
}

pub(crate) struct Qwen3StreamingState {
    options: Qwen3StreamingOptions,
    buffer: Vec<f32>,
    audio_accum: Vec<f32>,
    chunk_id: usize,
    raw_token_ids: Vec<u32>,
    encoder_cache: EncoderCache,
    latest_text: String,
}

impl Qwen3StreamingState {
    pub(crate) fn new(options: Qwen3StreamingOptions) -> Self {
        Self {
            options,
            buffer: Vec::new(),
            audio_accum: Vec::new(),
            chunk_id: 0,
            raw_token_ids: Vec::new(),
            encoder_cache: EncoderCache::new(),
            latest_text: String::new(),
        }
    }

    pub(crate) fn reset_utterance(&mut self) {
        self.buffer.clear();
        self.audio_accum.clear();
        self.chunk_id = 0;
        self.raw_token_ids.clear();
        self.encoder_cache = EncoderCache::new();
        self.latest_text.clear();
    }

    pub(crate) fn has_audio(&self) -> bool {
        !self.buffer.is_empty() || !self.audio_accum.is_empty()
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

pub(crate) struct Qwen3MetalModel {
    audio_encoder: AudioEncoder,
    text_decoder: TextDecoder,
    mel_extractor: Qwen3MelExtractor,
    tokenizer: Qwen3Tokenizer,
    config: Qwen3AsrConfig,
    device: Device,
    cos_table_4d: Tensor,
    sin_table_4d: Tensor,
    max_rope_pos: usize,
}

impl Qwen3MetalModel {
    pub(crate) fn load(
        paths: &Qwen3AsrAssetPaths,
        cancel: &CancellationToken,
    ) -> Result<Self, VoiceError> {
        if cancel.is_cancelled() {
            return Err(VoiceError::SessionCancelled);
        }
        let device = Device::new_metal(0)
            .map_err(|err| map_candle_err("initialize Metal GPU device", err))?;
        let config = Qwen3AsrConfig::from_file(&paths.config_path)?;
        let tokenizer = Qwen3Tokenizer::from_files(&paths.vocab_path, &paths.merges_path)?;

        let expected_sha = paths.source_weights_sha256.as_deref();
        if !is_valid_q8_gguf(&paths.q8_gguf_path, expected_sha) {
            let Some(ref safetensors_path) = paths.safetensors_path else {
                return Err(VoiceError::Backend(format!(
                    "Qwen3-ASR Q8_0 GGUF '{}' is missing or invalid and no source safetensors path was provided",
                    paths.q8_gguf_path.display()
                )));
            };
            quantize_safetensors_to_q8_gguf(
                safetensors_path,
                &paths.q8_gguf_path,
                expected_sha,
                cancel,
            )?;
        }

        if cancel.is_cancelled() {
            return Err(VoiceError::SessionCancelled);
        }

        let mut reader = BufReader::new(File::open(&paths.q8_gguf_path).map_err(|err| {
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
                let t = qt
                    .dequantize_f16(&device)
                    .map_err(|err| map_candle_err(&format!("dequantize f16 '{name}'"), err))?;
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
            cos_table_4d,
            sin_table_4d,
            max_rope_pos: DEFAULT_MAX_ROPE_POS,
        })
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
        num_audio_tokens: usize,
        forced_language: Option<&str>,
        prefix_ids: Option<&[u32]>,
    ) -> Result<(Vec<u32>, Vec<u32>), VoiceError> {
        let cfg = &self.config.thinker_config;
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
        if let Some(pids) = prefix_ids {
            after_ids.extend_from_slice(pids);
        } else if let Some(lang) = forced_language {
            let prompt = format!("language {lang}");
            let encoded = self.tokenizer.encode(&prompt)?;
            after_ids.extend_from_slice(&encoded);
            after_ids.push(ASR_TEXT_SEP_TOKEN_ID);
        }
        let _ = num_audio_tokens;
        Ok((before_ids, after_ids))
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
        let (before_ids, after_ids) =
            self.build_prompt_ids(num_audio_tokens, forced_language, prefix_ids)?;
        let seq_len = before_ids.len() + num_audio_tokens + after_ids.len();
        self.ensure_rope_capacity(seq_len + max_new_tokens + 2)?;

        let before_emb = self.text_decoder.embed_ids(&before_ids)?;
        let after_emb = self.text_decoder.embed_ids(&after_ids)?;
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
                    .embed_ids(&[prev_tok])?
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
        state.buffer.extend_from_slice(samples);
        if state.buffer.len() < state.options.chunk_size_samples {
            return Ok(None);
        }
        let whole_chunks = state.buffer.len() / state.options.chunk_size_samples;
        let drain_len = whole_chunks * state.options.chunk_size_samples;
        let chunk: Vec<f32> = state.buffer.drain(..drain_len).collect();
        state.audio_accum.extend_from_slice(&chunk);
        state.chunk_id += whole_chunks;

        let max_new = state.options.max_new_tokens_streaming;
        let text = self.run_streaming_step(state, max_new, false, cancel)?;
        Ok(Some(text))
    }

    pub(crate) fn finish_streaming(
        &mut self,
        state: &mut Qwen3StreamingState,
        cancel: &CancellationToken,
    ) -> Result<String, VoiceError> {
        if !state.buffer.is_empty() {
            let rem = std::mem::take(&mut state.buffer);
            state.audio_accum.extend_from_slice(&rem);
            state.chunk_id += 1;
        }
        if state.audio_accum.is_empty() {
            return Ok(String::new());
        }
        let max_new = state.options.max_new_tokens_final;
        self.run_streaming_step(state, max_new, true, cancel)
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
}
