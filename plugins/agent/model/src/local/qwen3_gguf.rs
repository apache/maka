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

//! Pure-Rust Candle quantized GGUF Qwen3 causal language model.
//!
//! Supports Metal GPU acceleration on Apple Silicon macOS with transparent CPU
//! fallback on Intel macOS, Linux, and Windows. Handles all Candle-supported
//! GGUF quantizations (Q4_K, Q5_K, Q6_K, Q8_0, Q4_0, F16, F32), Qwen3 per-head
//! Q/K RMSNorm, GQA, SwiGLU MLP, RoPE, per-request KV cache, and cooperative
//! cancellation on every generated token.

use super::LocalAccelerationMode;
use super::tokenizer::{ChatMessage, GgufBpeTokenizer, ThinkBlockFilter, Utf8StreamDecoder};
use candle_core::quantized::{QMatMul, gguf_file};
use candle_core::{D, DType, Device, Module, Tensor};
use candle_nn::RmsNorm;
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek};
use std::path::Path;
use tokio_util::sync::CancellationToken;

const PREFILL_CHUNK_SIZE: usize = 512;

#[derive(Clone, Debug)]
pub struct Qwen3Config {
    pub num_layers: usize,
    pub hidden_size: usize,
    pub num_q_heads: usize,
    pub num_kv_heads: usize,
    pub head_dim: usize,
    pub context_length: usize,
    pub rope_freq_base: f64,
    pub rms_norm_eps: f64,
}

#[derive(Clone, Debug)]
pub struct GenerationOptions {
    pub max_new_tokens: usize,
    pub disable_thinking: bool,
    pub repeat_penalty: f32,
    pub repeat_last_n: usize,
}

impl Default for GenerationOptions {
    fn default() -> Self {
        Self {
            max_new_tokens: 1024,
            disable_thinking: true,
            repeat_penalty: 1.08,
            repeat_last_n: 64,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GenerationStopReason {
    Stop,
    Length,
    Cancelled,
}

#[derive(Clone, Debug)]
pub struct GenerationSummary {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub stop_reason: GenerationStopReason,
}

struct KvCache {
    k: Option<Tensor>,
    v: Option<Tensor>,
}

impl KvCache {
    fn new() -> Self {
        Self { k: None, v: None }
    }

    fn append(&mut self, k: &Tensor, v: &Tensor) -> candle_core::Result<(Tensor, Tensor)> {
        let (k, v) = match (&self.k, &self.v) {
            (Some(prev_k), Some(prev_v)) => {
                (Tensor::cat(&[prev_k, k], 2)?, Tensor::cat(&[prev_v, v], 2)?)
            }
            _ => (k.clone(), v.clone()),
        };
        self.k = Some(k.clone());
        self.v = Some(v.clone());
        Ok((k, v))
    }
}

struct Qwen3Attention {
    q_proj: QMatMul,
    k_proj: QMatMul,
    v_proj: QMatMul,
    o_proj: QMatMul,
    q_norm: Option<RmsNorm>,
    k_norm: Option<RmsNorm>,
    num_q_heads: usize,
    num_kv_heads: usize,
    head_dim: usize,
}

impl Qwen3Attention {
    fn load<R: Read + Seek>(
        ct: &gguf_file::Content,
        reader: &mut R,
        prefix: &str,
        cfg: &Qwen3Config,
        device: &Device,
    ) -> Result<Self, String> {
        let q_proj = load_qmatmul(ct, reader, &format!("{prefix}.attn_q.weight"), device)?;
        let k_proj = load_qmatmul(ct, reader, &format!("{prefix}.attn_k.weight"), device)?;
        let v_proj = load_qmatmul(ct, reader, &format!("{prefix}.attn_v.weight"), device)?;
        let o_proj = load_qmatmul(ct, reader, &format!("{prefix}.attn_output.weight"), device)?;

        let q_norm_name = format!("{prefix}.attn_q_norm.weight");
        let q_norm = if ct.tensor_infos.contains_key(&q_norm_name) {
            Some(load_rms_norm(
                ct,
                reader,
                &q_norm_name,
                cfg.rms_norm_eps,
                device,
            )?)
        } else {
            None
        };
        let k_norm_name = format!("{prefix}.attn_k_norm.weight");
        let k_norm = if ct.tensor_infos.contains_key(&k_norm_name) {
            Some(load_rms_norm(
                ct,
                reader,
                &k_norm_name,
                cfg.rms_norm_eps,
                device,
            )?)
        } else {
            None
        };

        Ok(Self {
            q_proj,
            k_proj,
            v_proj,
            o_proj,
            q_norm,
            k_norm,
            num_q_heads: cfg.num_q_heads,
            num_kv_heads: cfg.num_kv_heads,
            head_dim: cfg.head_dim,
        })
    }

    fn forward(
        &self,
        x: &Tensor,
        cos: &Tensor,
        sin: &Tensor,
        mask: Option<&Tensor>,
        kv: &mut KvCache,
    ) -> candle_core::Result<Tensor> {
        let (b, seq_len, _) = x.dims3()?;
        let q = self.q_proj.forward(x)?;
        let k = self.k_proj.forward(x)?;
        let v = self.v_proj.forward(x)?;

        let mut q = q
            .reshape((b, seq_len, self.num_q_heads, self.head_dim))?
            .transpose(1, 2)?
            .contiguous()?;
        let mut k = k
            .reshape((b, seq_len, self.num_kv_heads, self.head_dim))?
            .transpose(1, 2)?
            .contiguous()?;
        let v = v
            .reshape((b, seq_len, self.num_kv_heads, self.head_dim))?
            .transpose(1, 2)?
            .contiguous()?;

        if let Some(q_norm) = &self.q_norm {
            q = q_norm.forward(&q)?;
        }
        if let Some(k_norm) = &self.k_norm {
            k = k_norm.forward(&k)?;
        }

        let q = apply_rotary_emb(&q, cos, sin)?;
        let k = apply_rotary_emb(&k, cos, sin)?;

        let (k, v) = kv.append(&k, &v)?;
        let n_rep = self.num_q_heads / self.num_kv_heads;
        let k = repeat_kv(k, n_rep)?;
        let v = repeat_kv(v, n_rep)?;

        let scale = 1.0 / (self.head_dim as f64).sqrt();
        let mut scores = (q.matmul(&k.transpose(2, 3)?)? * scale)?;
        if let Some(mask) = mask {
            scores = scores.broadcast_add(mask)?;
        }
        let probs = candle_nn::ops::softmax_last_dim(&scores)?;
        let ctx = probs.matmul(&v)?;
        let ctx = ctx.transpose(1, 2)?.contiguous()?.reshape((
            b,
            seq_len,
            self.num_q_heads * self.head_dim,
        ))?;
        self.o_proj.forward(&ctx)
    }
}

struct Qwen3Mlp {
    gate_proj: QMatMul,
    up_proj: QMatMul,
    down_proj: QMatMul,
}

impl Qwen3Mlp {
    fn load<R: Read + Seek>(
        ct: &gguf_file::Content,
        reader: &mut R,
        prefix: &str,
        device: &Device,
    ) -> Result<Self, String> {
        Ok(Self {
            gate_proj: load_qmatmul(ct, reader, &format!("{prefix}.ffn_gate.weight"), device)?,
            up_proj: load_qmatmul(ct, reader, &format!("{prefix}.ffn_up.weight"), device)?,
            down_proj: load_qmatmul(ct, reader, &format!("{prefix}.ffn_down.weight"), device)?,
        })
    }

    fn forward(&self, x: &Tensor) -> candle_core::Result<Tensor> {
        let gate = candle_nn::ops::silu(&self.gate_proj.forward(x)?)?;
        let up = self.up_proj.forward(x)?;
        self.down_proj.forward(&(gate * up)?)
    }
}

struct Qwen3Layer {
    attn_norm: RmsNorm,
    attn: Qwen3Attention,
    ffn_norm: RmsNorm,
    mlp: Qwen3Mlp,
}

impl Qwen3Layer {
    fn load<R: Read + Seek>(
        ct: &gguf_file::Content,
        reader: &mut R,
        idx: usize,
        cfg: &Qwen3Config,
        device: &Device,
    ) -> Result<Self, String> {
        let prefix = format!("blk.{idx}");
        let attn_norm = load_rms_norm(
            ct,
            reader,
            &format!("{prefix}.attn_norm.weight"),
            cfg.rms_norm_eps,
            device,
        )?;
        let attn = Qwen3Attention::load(ct, reader, &prefix, cfg, device)?;
        let ffn_norm = load_rms_norm(
            ct,
            reader,
            &format!("{prefix}.ffn_norm.weight"),
            cfg.rms_norm_eps,
            device,
        )?;
        let mlp = Qwen3Mlp::load(ct, reader, &prefix, device)?;
        Ok(Self {
            attn_norm,
            attn,
            ffn_norm,
            mlp,
        })
    }

    fn forward(
        &self,
        x: &Tensor,
        cos: &Tensor,
        sin: &Tensor,
        mask: Option<&Tensor>,
        kv: &mut KvCache,
    ) -> candle_core::Result<Tensor> {
        let h = self.attn_norm.forward(x)?;
        let h = self.attn.forward(&h, cos, sin, mask, kv)?;
        let x = (x + h)?;
        let h = self.ffn_norm.forward(&x)?;
        let h = self.mlp.forward(&h)?;
        x + h
    }
}

pub struct LoadedQwen3Model {
    pub config: Qwen3Config,
    pub tokenizer: GgufBpeTokenizer,
    pub acceleration: LocalAccelerationMode,
    device: Device,
    embed_weights: Tensor,
    layers: Vec<Qwen3Layer>,
    output_norm: RmsNorm,
    lm_head: QMatMul,
    inv_freq: Vec<f64>,
}

impl LoadedQwen3Model {
    /// Load a quantized Qwen3 GGUF model onto the target Candle device.
    ///
    /// Opens a short-lived shared-read handle that is dropped immediately after
    /// weights are loaded into RAM/GPU memory, avoiding persistent file locks.
    pub fn load_from_gguf(
        gguf_path: &Path,
        device: Device,
        acceleration: LocalAccelerationMode,
    ) -> Result<Self, String> {
        let mut file = open_shared_read(gguf_path).map_err(|err| {
            format!(
                "Failed to open built-in local model GGUF '{}': {err}",
                gguf_path.display()
            )
        })?;
        let ct = gguf_file::Content::read(&mut file)
            .map_err(|err| format!("Invalid GGUF header in '{}': {err}", gguf_path.display()))?;

        let arch = ct
            .metadata
            .get("general.architecture")
            .and_then(|v| match v {
                gguf_file::Value::String(s) => Some(s.as_str()),
                _ => None,
            })
            .unwrap_or("qwen3");

        let config = parse_qwen3_config(&ct.metadata, arch)?;
        let tokenizer = GgufBpeTokenizer::from_gguf(&ct)?;

        let embed_qtensor = ct
            .tensor(&mut file, "token_embd.weight", &device)
            .map_err(|err| format!("Failed to load token_embd.weight: {err}"))?;
        // Dequantize token embedding table to F16 on Metal (halving unified memory
        // usage) or F32 on CPU for fast native indexing.
        let embed_weights = if matches!(device, Device::Metal(_)) {
            embed_qtensor
                .dequantize_f16(&device)
                .or_else(|_| embed_qtensor.dequantize(&device))
                .map_err(|err| format!("Failed to dequantize token_embd.weight: {err}"))?
        } else {
            embed_qtensor
                .dequantize(&device)
                .map_err(|err| format!("Failed to dequantize token_embd.weight: {err}"))?
        };

        let lm_head = if ct.tensor_infos.contains_key("output.weight") {
            load_qmatmul(&ct, &mut file, "output.weight", &device)?
        } else {
            QMatMul::from_qtensor(embed_qtensor).map_err(|err| {
                format!("Failed to build tied lm_head from token_embd.weight: {err}")
            })?
        };

        let output_norm = load_rms_norm(
            &ct,
            &mut file,
            "output_norm.weight",
            config.rms_norm_eps,
            &device,
        )?;

        let mut layers = Vec::with_capacity(config.num_layers);
        for idx in 0..config.num_layers {
            layers.push(Qwen3Layer::load(&ct, &mut file, idx, &config, &device)?);
        }

        let half_dim = config.head_dim / 2;
        let inv_freq: Vec<f64> = (0..half_dim)
            .map(|i| {
                1.0 / config
                    .rope_freq_base
                    .powf((2 * i) as f64 / config.head_dim as f64)
            })
            .collect();

        Ok(Self {
            config,
            tokenizer,
            acceleration,
            device,
            embed_weights,
            layers,
            output_norm,
            lm_head,
            inv_freq,
        })
    }

    /// Run streaming chat completion, invoking `on_delta` with valid UTF-8 text chunks.
    pub fn generate_chat_stream<F>(
        &self,
        messages: &[ChatMessage],
        options: &GenerationOptions,
        cancel: &CancellationToken,
        mut on_delta: F,
    ) -> Result<GenerationSummary, String>
    where
        F: FnMut(&str) -> Result<(), String>,
    {
        if cancel.is_cancelled() {
            return Ok(GenerationSummary {
                input_tokens: 0,
                output_tokens: 0,
                stop_reason: GenerationStopReason::Cancelled,
            });
        }

        let (encoded_tokens, system_prefix_len) = self
            .tokenizer
            .encode_chat_prompt_with_system_prefix(messages, options.disable_thinking);
        let max_prompt_tokens = self
            .config
            .context_length
            .saturating_sub(options.max_new_tokens.min(self.config.context_length / 2))
            .max(1);
        let prompt_tokens =
            truncate_preserving_system_prefix(encoded_tokens, system_prefix_len, max_prompt_tokens);
        let input_tokens = prompt_tokens.len() as u64;

        let mut kv_caches: Vec<KvCache> = (0..self.config.num_layers)
            .map(|_| KvCache::new())
            .collect();

        // Prefill prompt in chunks so cancellation stays responsive.
        let mut offset = 0usize;
        let mut last_logits: Option<Tensor> = None;
        for chunk in prompt_tokens.chunks(PREFILL_CHUNK_SIZE) {
            if cancel.is_cancelled() {
                return Ok(GenerationSummary {
                    input_tokens,
                    output_tokens: 0,
                    stop_reason: GenerationStopReason::Cancelled,
                });
            }
            let logits = self
                .forward_tokens(chunk, offset, &mut kv_caches)
                .map_err(|err| format!("Local model prefill failed: {err}"))?;
            offset += chunk.len();
            last_logits = Some(logits);
        }

        let Some(mut logits) = last_logits else {
            return Ok(GenerationSummary {
                input_tokens: 0,
                output_tokens: 0,
                stop_reason: GenerationStopReason::Stop,
            });
        };

        let mut recent_tokens: Vec<u32> = prompt_tokens
            .iter()
            .rev()
            .take(options.repeat_last_n)
            .copied()
            .collect();
        recent_tokens.reverse();

        let mut utf8 = Utf8StreamDecoder::default();
        let mut think_filter = ThinkBlockFilter::new(options.disable_thinking);
        let mut output_tokens = 0u64;
        let mut stop_reason = GenerationStopReason::Length;

        for _ in 0..options.max_new_tokens {
            if cancel.is_cancelled() {
                stop_reason = GenerationStopReason::Cancelled;
                break;
            }
            if offset >= self.config.context_length {
                stop_reason = GenerationStopReason::Length;
                break;
            }

            let next_token =
                sample_greedy_with_penalty(&logits, &recent_tokens, options.repeat_penalty)
                    .map_err(|err| format!("Local model sampling failed: {err}"))?;

            if self.tokenizer.is_eos(next_token) {
                stop_reason = GenerationStopReason::Stop;
                break;
            }

            output_tokens += 1;
            recent_tokens.push(next_token);
            if recent_tokens.len() > options.repeat_last_n && options.repeat_last_n > 0 {
                recent_tokens.remove(0);
            }

            if let Some(bytes) = self.tokenizer.token_bytes(next_token, true) {
                let decoded = utf8.push(bytes);
                let visible = think_filter.push(&decoded);
                if !visible.is_empty() {
                    on_delta(&visible)?;
                }
            }

            if output_tokens as usize >= options.max_new_tokens {
                stop_reason = GenerationStopReason::Length;
                break;
            }

            logits = self
                .forward_tokens(&[next_token], offset, &mut kv_caches)
                .map_err(|err| format!("Local model decode failed: {err}"))?;
            offset += 1;
        }

        let tail_utf8 = utf8.finish();
        let tail_visible = format!("{}{}", think_filter.push(&tail_utf8), think_filter.finish());
        if !tail_visible.is_empty() && stop_reason != GenerationStopReason::Cancelled {
            on_delta(&tail_visible)?;
        }

        Ok(GenerationSummary {
            input_tokens,
            output_tokens,
            stop_reason,
        })
    }

    fn forward_tokens(
        &self,
        tokens: &[u32],
        offset: usize,
        kv_caches: &mut [KvCache],
    ) -> candle_core::Result<Tensor> {
        let seq_len = tokens.len();
        let ids = Tensor::new(tokens, &self.device)?;
        let mut x = self
            .embed_weights
            .index_select(&ids, 0)?
            .to_dtype(DType::F32)?
            .unsqueeze(0)?;

        let (cos, sin) = compute_rope_cos_sin(&self.inv_freq, offset, seq_len, &self.device)?;
        let mask = if seq_len > 1 {
            Some(create_causal_mask(seq_len, offset, &self.device)?)
        } else {
            None
        };

        for (layer, kv) in self.layers.iter().zip(kv_caches.iter_mut()) {
            x = layer.forward(&x, &cos, &sin, mask.as_ref(), kv)?;
        }

        let last = x.narrow(1, seq_len - 1, 1)?;
        let normed = self.output_norm.forward(&last)?;
        let logits = self.lm_head.forward(&normed)?;
        logits.squeeze(0)?.squeeze(0)?.to_dtype(DType::F32)
    }
}

/// Truncate an overlong prompt to `max_prompt_tokens` while preserving leading
/// system instructions (e.g. dictation polish rules and custom dictionary terms)
/// and keeping the most recent user/assistant suffix tokens.
pub(crate) fn truncate_preserving_system_prefix(
    tokens: Vec<u32>,
    system_prefix_len: usize,
    max_prompt_tokens: usize,
) -> Vec<u32> {
    if tokens.len() <= max_prompt_tokens {
        return tokens;
    }
    let max_prompt_tokens = max_prompt_tokens.max(1);
    let prefix_len = system_prefix_len.min(tokens.len());
    if prefix_len == 0 {
        return tokens[tokens.len() - max_prompt_tokens..].to_vec();
    }
    // Cap preserved system prefix so at least half the budget remains for the tail
    // (unless the entire budget is tiny).
    let max_prefix = if max_prompt_tokens > 1 {
        (max_prompt_tokens / 2).max(1)
    } else {
        1
    };
    let kept_prefix = prefix_len.min(max_prefix);
    let tail_budget = max_prompt_tokens.saturating_sub(kept_prefix);
    let mut out = Vec::with_capacity(max_prompt_tokens);
    out.extend_from_slice(&tokens[..kept_prefix]);
    if tail_budget > 0 {
        let tail_start = tokens.len().saturating_sub(tail_budget).max(kept_prefix);
        out.extend_from_slice(&tokens[tail_start..]);
    }
    out
}

pub(crate) fn sample_greedy_with_penalty(
    logits: &Tensor,
    recent_tokens: &[u32],
    repeat_penalty: f32,
) -> candle_core::Result<u32> {
    let mut scores = logits.to_vec1::<f32>()?;
    if repeat_penalty > 1.0 && !recent_tokens.is_empty() {
        let mut unique_recent = recent_tokens.to_vec();
        unique_recent.sort_unstable();
        unique_recent.dedup();
        for tok in unique_recent {
            if let Some(slot) = scores.get_mut(tok as usize) {
                if *slot > 0.0 {
                    *slot /= repeat_penalty;
                } else {
                    *slot *= repeat_penalty;
                }
            }
        }
    }
    let mut best_idx = 0usize;
    let mut best_val = f32::NEG_INFINITY;
    for (idx, &val) in scores.iter().enumerate() {
        if val > best_val {
            best_val = val;
            best_idx = idx;
        }
    }
    Ok(best_idx as u32)
}

fn parse_qwen3_config(
    metadata: &HashMap<String, gguf_file::Value>,
    arch: &str,
) -> Result<Qwen3Config, String> {
    let num_layers = meta_usize(metadata, &format!("{arch}.block_count"))
        .ok_or_else(|| format!("GGUF missing {arch}.block_count"))?;
    let hidden_size = meta_usize(metadata, &format!("{arch}.embedding_length"))
        .ok_or_else(|| format!("GGUF missing {arch}.embedding_length"))?;
    let num_q_heads = meta_usize(metadata, &format!("{arch}.attention.head_count"))
        .ok_or_else(|| format!("GGUF missing {arch}.attention.head_count"))?;
    let num_kv_heads =
        meta_usize(metadata, &format!("{arch}.attention.head_count_kv")).unwrap_or(num_q_heads);
    if num_q_heads == 0 || num_kv_heads == 0 || !num_q_heads.is_multiple_of(num_kv_heads) {
        return Err(format!(
            "Invalid GGUF head counts: q={num_q_heads}, kv={num_kv_heads}"
        ));
    }
    let head_dim = meta_usize(metadata, &format!("{arch}.attention.key_length"))
        .unwrap_or(hidden_size / num_q_heads);
    if head_dim == 0 || !head_dim.is_multiple_of(2) {
        return Err(format!("Invalid GGUF head_dim: {head_dim}"));
    }
    let context_length = meta_usize(metadata, &format!("{arch}.context_length")).unwrap_or(32_768);
    let rope_freq_base =
        meta_f64(metadata, &format!("{arch}.rope.freq_base")).unwrap_or(1_000_000.0);
    let rms_norm_eps = meta_f64(
        metadata,
        &format!("{arch}.attention.layer_norm_rms_epsilon"),
    )
    .unwrap_or(1e-6);

    Ok(Qwen3Config {
        num_layers,
        hidden_size,
        num_q_heads,
        num_kv_heads,
        head_dim,
        context_length,
        rope_freq_base,
        rms_norm_eps,
    })
}

fn meta_usize(metadata: &HashMap<String, gguf_file::Value>, key: &str) -> Option<usize> {
    match metadata.get(key)? {
        gguf_file::Value::U32(v) => Some(*v as usize),
        gguf_file::Value::I32(v) => usize::try_from(*v).ok(),
        gguf_file::Value::U64(v) => usize::try_from(*v).ok(),
        gguf_file::Value::I64(v) => usize::try_from(*v).ok(),
        _ => None,
    }
}

fn meta_f64(metadata: &HashMap<String, gguf_file::Value>, key: &str) -> Option<f64> {
    match metadata.get(key)? {
        gguf_file::Value::F32(v) => Some(f64::from(*v)),
        gguf_file::Value::F64(v) => Some(*v),
        _ => None,
    }
}

fn load_qmatmul<R: Read + Seek>(
    ct: &gguf_file::Content,
    reader: &mut R,
    name: &str,
    device: &Device,
) -> Result<QMatMul, String> {
    let qt = ct
        .tensor(reader, name, device)
        .map_err(|err| format!("Failed to load GGUF tensor '{name}': {err}"))?;
    QMatMul::from_qtensor(qt).map_err(|err| format!("Failed to wrap GGUF QMatMul '{name}': {err}"))
}

fn load_rms_norm<R: Read + Seek>(
    ct: &gguf_file::Content,
    reader: &mut R,
    name: &str,
    eps: f64,
    device: &Device,
) -> Result<RmsNorm, String> {
    let qt = ct
        .tensor(reader, name, device)
        .map_err(|err| format!("Failed to load GGUF norm '{name}': {err}"))?;
    let weight = qt
        .dequantize(device)
        .map_err(|err| format!("Failed to dequantize GGUF norm '{name}': {err}"))?
        .to_dtype(DType::F32)
        .map_err(|err| format!("Failed to cast GGUF norm '{name}': {err}"))?;
    Ok(RmsNorm::new(weight, eps))
}

fn compute_rope_cos_sin(
    inv_freq: &[f64],
    offset: usize,
    seq_len: usize,
    device: &Device,
) -> candle_core::Result<(Tensor, Tensor)> {
    let half_dim = inv_freq.len();
    let head_dim = half_dim * 2;
    let mut cos_vals = vec![0f32; seq_len * head_dim];
    let mut sin_vals = vec![0f32; seq_len * head_dim];
    for t in 0..seq_len {
        let pos = (offset + t) as f64;
        for (i, &freq) in inv_freq.iter().enumerate() {
            let angle = pos * freq;
            let c = angle.cos() as f32;
            let s = angle.sin() as f32;
            cos_vals[t * head_dim + i] = c;
            cos_vals[t * head_dim + half_dim + i] = c;
            sin_vals[t * head_dim + i] = s;
            sin_vals[t * head_dim + half_dim + i] = s;
        }
    }
    let cos = Tensor::from_vec(cos_vals, (1, 1, seq_len, head_dim), device)?;
    let sin = Tensor::from_vec(sin_vals, (1, 1, seq_len, head_dim), device)?;
    Ok((cos, sin))
}

fn rotate_half(x: &Tensor) -> candle_core::Result<Tensor> {
    let last_dim = x.dim(D::Minus1)?;
    let half = last_dim / 2;
    let x1 = x.narrow(D::Minus1, 0, half)?;
    let x2 = x.narrow(D::Minus1, half, half)?;
    Tensor::cat(&[&x2.neg()?, &x1], D::Minus1)
}

fn apply_rotary_emb(x: &Tensor, cos: &Tensor, sin: &Tensor) -> candle_core::Result<Tensor> {
    x.broadcast_mul(cos)? + rotate_half(x)?.broadcast_mul(sin)?
}

fn repeat_kv(x: Tensor, n_rep: usize) -> candle_core::Result<Tensor> {
    if n_rep == 1 {
        return Ok(x);
    }
    let (b, num_kv_heads, seq_len, head_dim) = x.dims4()?;
    x.unsqueeze(2)?
        .expand((b, num_kv_heads, n_rep, seq_len, head_dim))?
        .reshape((b, num_kv_heads * n_rep, seq_len, head_dim))
}

fn create_causal_mask(
    seq_len: usize,
    offset: usize,
    device: &Device,
) -> candle_core::Result<Tensor> {
    let total_len = offset + seq_len;
    let mut data = vec![0f32; seq_len * total_len];
    for i in 0..seq_len {
        let query_pos = offset + i;
        for j in (query_pos + 1)..total_len {
            data[i * total_len + j] = f32::NEG_INFINITY;
        }
    }
    Tensor::from_vec(data, (1, 1, seq_len, total_len), device)
}

fn open_shared_read(path: &Path) -> std::io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 0x0000_0001;
        const FILE_SHARE_WRITE: u32 = 0x0000_0002;
        const FILE_SHARE_DELETE: u32 = 0x0000_0004;
        opts.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE);
    }
    opts.open(path)
}
