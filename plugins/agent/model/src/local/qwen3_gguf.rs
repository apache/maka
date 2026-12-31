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
//! GGUF quantizations (Q4_K, Q5_K, Q6_K, Q8_0, Q4_0, F16, BF16, F32), Qwen3
//! per-head Q/K RMSNorm, GQA, SwiGLU MLP, RoPE, incremental sliced KV cache
//! (`BoundedKvCache` capped strictly within `context_length`), row-wise on-demand quantized embedding
//! lookup (eliminating full-table F32 RAM bloat), and cooperative cancellation
//! on every generated token.

use super::LocalAccelerationMode;
use super::tokenizer::{
    ChatMessage, EncodedChatPrompt, GgufBpeTokenizer, LocalStreamDelta, ThinkStreamParser,
    Utf8StreamDecoder,
};
use candle_core::quantized::{GgmlDType, QMatMul, ggml_file, gguf_file};
use candle_core::{D, DType, Device, Module, Tensor};
use candle_nn::RmsNorm;
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{BufReader, Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;
use tokio_util::sync::CancellationToken;

const PREFILL_CHUNK_SIZE: usize = 512;
const KV_CACHE_GROW_CHUNK: usize = 256;
/// Default memory ceiling (512 MiB) for retained prefix KV cache buffers per
/// loaded model so multi-turn chats and voice turns stay warm without pinning
/// gigabytes of VRAM/RAM while idle.
pub const DEFAULT_PREFIX_CACHE_MAX_BYTES: usize = 512 * 1024 * 1024;
/// Up to 2 LRU prefix slots coexist within `max_bytes` so an interleaved
/// dictation polish request does not immediately thrash an active chat prefix.
const MAX_PREFIX_CACHE_SLOTS: usize = 2;
/// Minimum exact token prefix required before checking out a cached KV slot.
///
/// ChatML prompts with unrelated system instructions still share the 3-token
/// header `<|im_start|>system\n`; requiring at least 4 matching tokens prevents
/// an unrelated prompt (e.g. dictation polish) from stealing a long chat prefix
/// slot just to reuse 3 header tokens.
const MIN_PREFIX_REUSE_TOKENS: usize = 4;

/// Incremental slice-backed KV cache whose allocated capacity is strictly capped
/// at `hard_max_seq_len = min(prompt_len + max_new_tokens, context_length)`.
///
/// Unlike `candle_nn::kv_cache::Cache` (which sets `grow_by = initial_cap` and
/// can double past `context_length` on long prompts), this cache starts small for
/// short generations and grows in bounded `KV_CACHE_GROW_CHUNK` increments that
/// never exceed `hard_max_seq_len`.
pub(crate) struct BoundedKvCache {
    k: Option<Tensor>,
    v: Option<Tensor>,
    dim: usize,
    current_seq_len: usize,
    capacity: usize,
    hard_max_seq_len: usize,
    grow_chunk: usize,
}

impl BoundedKvCache {
    pub(crate) fn new(
        dim: usize,
        prompt_len: usize,
        max_new_tokens: usize,
        context_length: usize,
    ) -> Self {
        let hard_max_seq_len = prompt_len
            .saturating_add(max_new_tokens)
            .min(context_length)
            .max(1);
        let initial_cap = prompt_len
            .saturating_add(max_new_tokens.min(KV_CACHE_GROW_CHUNK))
            .min(hard_max_seq_len)
            .max(1);
        Self {
            k: None,
            v: None,
            dim,
            current_seq_len: 0,
            capacity: initial_cap,
            hard_max_seq_len,
            grow_chunk: KV_CACHE_GROW_CHUNK,
        }
    }

    #[cfg(test)]
    pub(crate) fn capacity(&self) -> usize {
        self.capacity
    }

    pub(crate) fn current_seq_len(&self) -> usize {
        self.current_seq_len
    }

    pub(crate) fn hard_max_seq_len(&self) -> usize {
        self.hard_max_seq_len
    }

    #[cfg(test)]
    pub(crate) fn backing_k_storage_elems(&self) -> Option<usize> {
        self.k.as_ref().map(|t| {
            let (storage, _) = t.storage_and_layout();
            match &*storage {
                candle_core::Storage::Cpu(cpu) => match cpu {
                    candle_core::CpuStorage::F32(v) => v.len(),
                    candle_core::CpuStorage::F16(v) => v.len(),
                    candle_core::CpuStorage::BF16(v) => v.len(),
                    candle_core::CpuStorage::F64(v) => v.len(),
                    _ => t.elem_count(),
                },
                _ => t.elem_count(),
            }
        })
    }

    pub(crate) fn allocated_bytes(&self) -> usize {
        self.k
            .as_ref()
            .map_or(0, tensor_retained_bytes)
            .saturating_add(self.v.as_ref().map_or(0, tensor_retained_bytes))
    }

    /// Re-arm this KV cache for an incoming prompt that shares an exact
    /// `reuse_len` token prefix, truncating any diverged tail in O(1),
    /// updating `hard_max_seq_len`, and pre-allocating once to the target
    /// capacity when the incoming prompt exceeds existing capacity (eliminating
    /// repeated O(N^2) chunk-by-chunk `Tensor::cat` copies during long prefill).
    pub(crate) fn prepare_for_reuse(
        &mut self,
        reuse_len: usize,
        prompt_len: usize,
        max_new_tokens: usize,
        context_length: usize,
    ) -> candle_core::Result<()> {
        if reuse_len > self.current_seq_len {
            candle_core::bail!(
                "KV cache reuse length ({reuse_len}) exceeds populated length ({})",
                self.current_seq_len
            );
        }
        let new_hard_max = prompt_len
            .saturating_add(max_new_tokens)
            .min(context_length)
            .max(reuse_len)
            .max(1);
        let target_cap = prompt_len
            .saturating_add(max_new_tokens.min(KV_CACHE_GROW_CHUNK))
            .min(new_hard_max)
            .max(reuse_len)
            .max(1);

        if reuse_len > 0 {
            let (Some(k_buf), Some(v_buf)) = (&mut self.k, &mut self.v) else {
                candle_core::bail!("KV cache missing backing tensors for reuse_len={reuse_len}");
            };
            let k_cap = k_buf.dim(self.dim)?;
            let v_cap = v_buf.dim(self.dim)?;
            if k_cap < reuse_len || v_cap < reuse_len || k_cap != v_cap {
                candle_core::bail!(
                    "KV cache backing capacity mismatch (k={k_cap}, v={v_cap}, reuse={reuse_len})"
                );
            }
            if k_cap < target_cap {
                // Allocate fresh contiguous backing buffers at target_cap and copy the
                // contiguous reused prefix once via slice_set (unlike Tensor::cat on a
                // non-contiguous multi-KV-head narrow view, which returns a non-contiguous
                // tensor in Candle 0.9.2 and breaks subsequent slice_set calls).
                let prefix_k = k_buf.narrow(self.dim, 0, reuse_len)?.contiguous()?;
                let prefix_v = v_buf.narrow(self.dim, 0, reuse_len)?.contiguous()?;
                let mut new_shape = k_buf.dims().to_vec();
                new_shape[self.dim] = target_cap;
                let k_fresh = Tensor::zeros(new_shape.clone(), k_buf.dtype(), k_buf.device())?;
                k_fresh.slice_set(&prefix_k, self.dim, 0)?;
                let v_fresh = Tensor::zeros(new_shape, v_buf.dtype(), v_buf.device())?;
                v_fresh.slice_set(&prefix_v, self.dim, 0)?;
                *k_buf = k_fresh;
                *v_buf = v_fresh;
                self.capacity = target_cap;
            } else {
                self.capacity = k_cap;
            }
        }
        self.current_seq_len = reuse_len;
        self.hard_max_seq_len = new_hard_max;
        Ok(())
    }

    /// Shrink the backing K/V storage to exact `retain_len` slots by copying
    /// into freshly allocated backing tensors so any previously oversized
    /// storage buffer is genuinely detached and released (unlike
    /// `narrow().contiguous()`, which returns a cloned view when the narrowed
    /// slice is already contiguous).
    pub(crate) fn compact(&mut self, retain_len: usize) -> candle_core::Result<()> {
        if retain_len == 0 {
            self.k = None;
            self.v = None;
            self.current_seq_len = 0;
            self.capacity = 0;
            self.hard_max_seq_len = 1;
            return Ok(());
        }
        if retain_len > self.current_seq_len {
            candle_core::bail!(
                "KV cache compact length ({retain_len}) exceeds populated length ({})",
                self.current_seq_len
            );
        }
        if let (Some(k_buf), Some(v_buf)) = (&self.k, &self.v) {
            let k_cap = k_buf.dim(self.dim)?;
            let v_cap = v_buf.dim(self.dim)?;
            if retain_len < k_cap || retain_len < v_cap {
                let src_k = k_buf.narrow(self.dim, 0, retain_len)?.contiguous()?;
                let src_v = v_buf.narrow(self.dim, 0, retain_len)?.contiguous()?;
                let k_fresh = Tensor::zeros(src_k.dims(), src_k.dtype(), src_k.device())?;
                k_fresh.slice_set(&src_k, self.dim, 0)?;
                let v_fresh = Tensor::zeros(src_v.dims(), src_v.dtype(), src_v.device())?;
                v_fresh.slice_set(&src_v, self.dim, 0)?;
                self.k = Some(k_fresh);
                self.v = Some(v_fresh);
            }
            self.current_seq_len = retain_len;
            self.capacity = retain_len;
            self.hard_max_seq_len = retain_len.max(1);
        } else {
            self.current_seq_len = 0;
            self.capacity = 0;
            self.hard_max_seq_len = 1;
        }
        Ok(())
    }

    pub(crate) fn append(
        &mut self,
        src_k: &Tensor,
        src_v: &Tensor,
    ) -> candle_core::Result<(Tensor, Tensor)> {
        let seq_len = src_k.dim(self.dim)?;
        let needed = self.current_seq_len.saturating_add(seq_len);
        if needed > self.hard_max_seq_len {
            candle_core::bail!(
                "KV cache append exceeds hard context cap ({needed} > {})",
                self.hard_max_seq_len
            );
        }

        let (k_buf, v_buf) = match (&mut self.k, &mut self.v) {
            (Some(k_buf), Some(v_buf)) => {
                if needed > self.capacity {
                    let next_cap = needed
                        .max(self.capacity.saturating_add(self.grow_chunk))
                        .min(self.hard_max_seq_len);
                    let add_slots = next_cap.saturating_sub(self.capacity);
                    if add_slots > 0 {
                        let mut k_ext_shape = src_k.dims().to_vec();
                        k_ext_shape[self.dim] = add_slots;
                        let k_ext = Tensor::zeros(k_ext_shape, src_k.dtype(), src_k.device())?;
                        *k_buf = Tensor::cat(&[&*k_buf, &k_ext], self.dim)?;

                        let mut v_ext_shape = src_v.dims().to_vec();
                        v_ext_shape[self.dim] = add_slots;
                        let v_ext = Tensor::zeros(v_ext_shape, src_v.dtype(), src_v.device())?;
                        *v_buf = Tensor::cat(&[&*v_buf, &v_ext], self.dim)?;

                        self.capacity = next_cap;
                    }
                }
                (k_buf, v_buf)
            }
            _ => {
                let init_cap = self.capacity.max(needed).min(self.hard_max_seq_len);
                self.capacity = init_cap;
                let mut k_shape = src_k.dims().to_vec();
                k_shape[self.dim] = init_cap;
                let mut v_shape = src_v.dims().to_vec();
                v_shape[self.dim] = init_cap;
                let k_buf = self
                    .k
                    .insert(Tensor::zeros(k_shape, src_k.dtype(), src_k.device())?);
                let v_buf = self
                    .v
                    .insert(Tensor::zeros(v_shape, src_v.dtype(), src_v.device())?);
                (k_buf, v_buf)
            }
        };
        k_buf.slice_set(src_k, self.dim, self.current_seq_len)?;
        v_buf.slice_set(src_v, self.dim, self.current_seq_len)?;
        self.current_seq_len = needed;

        Ok((
            k_buf.narrow(self.dim, 0, self.current_seq_len)?,
            v_buf.narrow(self.dim, 0, self.current_seq_len)?,
        ))
    }
}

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
    /// Optional soft upper bound on generated `<think>...</think>` reasoning
    /// tokens when `disable_thinking == false`. Once reached, the runtime
    /// closes the thinking block so remaining `max_new_tokens` produce the
    /// final visible answer.
    pub max_thinking_tokens: Option<usize>,
    pub repeat_penalty: f32,
    pub repeat_last_n: usize,
}

impl Default for GenerationOptions {
    fn default() -> Self {
        Self {
            max_new_tokens: 1024,
            disable_thinking: true,
            max_thinking_tokens: None,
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
    /// Prompt tokens served directly from the model's warm prefix KV cache
    /// without re-running prefill forward passes.
    pub cached_input_tokens: u64,
    pub output_tokens: u64,
    /// Generated tokens produced inside Qwen3 `<think>...</think>` reasoning
    /// blocks (subset of `output_tokens`).
    pub reasoning_tokens: u64,
    pub stop_reason: GenerationStopReason,
}

/// Snapshot of a loaded model's warm prefix KV cache occupancy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PrefixCacheStats {
    pub entries: usize,
    pub total_tokens: usize,
    pub allocated_bytes: usize,
}

struct PrefixKvCacheEntry {
    tokens: Vec<u32>,
    kv_caches: Vec<BoundedKvCache>,
    last_used: Instant,
}

impl PrefixKvCacheEntry {
    fn allocated_bytes(&self) -> usize {
        self.kv_caches
            .iter()
            .map(BoundedKvCache::allocated_bytes)
            .sum()
    }
}

struct PrefixKvCachePool {
    entries: Vec<PrefixKvCacheEntry>,
    max_bytes: usize,
}

impl PrefixKvCachePool {
    fn new(max_bytes: usize) -> Self {
        Self {
            entries: Vec::new(),
            max_bytes,
        }
    }

    fn total_allocated_bytes(&self) -> usize {
        self.entries
            .iter()
            .map(PrefixKvCacheEntry::allocated_bytes)
            .sum()
    }
}

/// Minimum `max_new_tokens` required to enable Qwen3 `<think>...</think>`
/// reasoning while still reserving enough tokens for the visible final answer.
const MIN_NEW_TOKENS_FOR_THINKING: usize = 16;

/// Estimate actual retained buffer bytes for a single K or V tensor.
///
/// Candle's Metal allocator rounds each buffer allocation up to the next power
/// of two, so accounting for `next_power_of_two()` prevents 512 MiB logical
/// caches from silently retaining ~896 MiB on Apple Silicon Metal heaps.
pub(crate) fn retained_tensor_bytes(logical_bytes: usize, is_metal: bool) -> usize {
    if logical_bytes == 0 {
        return 0;
    }
    if is_metal {
        logical_bytes
            .checked_next_power_of_two()
            .unwrap_or(usize::MAX)
    } else {
        logical_bytes
    }
}

/// Measure actual retained bytes for a K or V tensor.
///
/// On Apple Silicon Metal, reads the underlying `MTLBuffer::length()` directly
/// via `storage_and_layout()` so pooled larger-buffer reuse is accounted for
/// accurately against the 512 MiB cap; falls back to `retained_tensor_bytes`
/// on CPU and non-Metal targets.
fn tensor_retained_bytes(t: &Tensor) -> usize {
    let logical = t.elem_count().saturating_mul(t.dtype().size_in_bytes());
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        let (storage, _) = t.storage_and_layout();
        if let candle_core::Storage::Metal(metal) = &*storage {
            return metal.buffer().length().max(logical);
        }
    }
    retained_tensor_bytes(logical, t.device().is_metal())
}

/// Resolve effective `(disable_thinking, max_thinking_tokens)` clamped against
/// `max_new_tokens` so short completions never exhaust all output tokens inside
/// `<think>...</think>` and return empty visible `Text`.
pub(crate) fn resolve_effective_thinking(
    disable_thinking: bool,
    requested_budget: Option<usize>,
    max_new_tokens: usize,
) -> (bool, Option<usize>) {
    if disable_thinking || max_new_tokens < MIN_NEW_TOKENS_FOR_THINKING {
        return (true, None);
    }
    let answer_reserve = (max_new_tokens / 4).clamp(8, 128);
    let max_allowed = max_new_tokens.saturating_sub(answer_reserve).max(1);
    let clamped = match requested_budget {
        Some(budget) if budget > 0 => Some(budget.min(max_allowed)),
        _ => Some(max_allowed),
    };
    (false, clamped)
}

fn longest_common_prefix(a: &[u32], b: &[u32]) -> usize {
    a.iter().zip(b.iter()).take_while(|(x, y)| x == y).count()
}

/// On-demand row-wise quantized embedding lookup directly from the GGUF file.
///
/// Avoids dequantizing the entire 151,936-row `token_embd.weight` table to F32
/// at startup (saving ~622 MB for Qwen3-0.6B and ~1.24 GB for Qwen3-1.7B).
/// No file handle is held while idle; callers open a short-lived shared-read
/// handle scoped to a single generation call.
struct OnDemandEmbeddingTable {
    gguf_path: PathBuf,
    data_offset: u64,
    dtype: GgmlDType,
    vocab_size: usize,
    hidden_size: usize,
    row_bytes: usize,
    device: Device,
}

impl OnDemandEmbeddingTable {
    fn from_gguf(
        gguf_path: &Path,
        ct: &gguf_file::Content,
        file_len: u64,
        device: &Device,
    ) -> Result<Self, String> {
        let info = ct
            .tensor_infos
            .get("token_embd.weight")
            .ok_or_else(|| "GGUF missing required tensor 'token_embd.weight'".to_owned())?;
        let dims = info.shape.dims();
        if dims.len() != 2 {
            return Err(format!(
                "GGUF tensor 'token_embd.weight' must be 2D, got {dims:?}"
            ));
        }
        let vocab_size = dims[0];
        let hidden_size = dims[1];
        let block_size = info.ggml_dtype.block_size();
        let type_size = info.ggml_dtype.type_size();
        if vocab_size == 0 || hidden_size == 0 || block_size == 0 || hidden_size % block_size != 0 {
            return Err(format!(
                "GGUF tensor 'token_embd.weight' has incompatible shape {dims:?} for {:?}",
                info.ggml_dtype
            ));
        }
        let row_bytes = (hidden_size / block_size)
            .checked_mul(type_size)
            .ok_or_else(|| "GGUF embedding row_bytes overflow".to_owned())?;
        let data_offset = ct
            .tensor_data_offset
            .checked_add(info.offset)
            .ok_or_else(|| "GGUF embedding data_offset overflow".to_owned())?;
        let total_bytes = (vocab_size as u64)
            .checked_mul(row_bytes as u64)
            .ok_or_else(|| "GGUF embedding total_bytes overflow".to_owned())?;
        let end_offset = data_offset
            .checked_add(total_bytes)
            .ok_or_else(|| "GGUF embedding end_offset overflow".to_owned())?;
        if end_offset > file_len {
            return Err(format!(
                "GGUF tensor 'token_embd.weight' extends past EOF ({end_offset} > {file_len})"
            ));
        }
        Ok(Self {
            gguf_path: gguf_path.to_path_buf(),
            data_offset,
            dtype: info.ggml_dtype,
            vocab_size,
            hidden_size,
            row_bytes,
            device: device.clone(),
        })
    }

    fn open_file(&self) -> Result<File, String> {
        open_shared_read(&self.gguf_path).map_err(|err| {
            format!(
                "Failed to open GGUF '{}' for embedding lookup: {err}",
                self.gguf_path.display()
            )
        })
    }

    fn embed_ids(&self, ids: &[u32], file: &File) -> candle_core::Result<Tensor> {
        let mut raw_rows = vec![0u8; ids.len() * self.row_bytes];
        for (row_idx, &id) in ids.iter().enumerate() {
            let token_idx = id as usize;
            if token_idx >= self.vocab_size {
                candle_core::bail!(
                    "token ID {id} out of range for embedding table (vocab_size={})",
                    self.vocab_size
                );
            }
            let offset = self
                .data_offset
                .saturating_add((token_idx as u64) * (self.row_bytes as u64));
            let dst = &mut raw_rows[row_idx * self.row_bytes..(row_idx + 1) * self.row_bytes];
            read_exact_at(file, dst, offset).map_err(|err| {
                candle_core::Error::Io(std::io::Error::new(
                    err.kind(),
                    format!("failed reading embedding row {id} at offset {offset}: {err}"),
                ))
            })?;
        }

        let qtensor = ggml_file::qtensor_from_ggml(
            self.dtype,
            &raw_rows,
            vec![ids.len(), self.hidden_size],
            &Device::Cpu,
        )?;
        let cpu_f32 = qtensor.dequantize(&Device::Cpu)?;
        if matches!(self.device, Device::Cpu) {
            Ok(cpu_f32)
        } else {
            cpu_f32.to_device(&self.device)
        }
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
        kv: &mut BoundedKvCache,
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

        let (k, v) = kv.append(&k.contiguous()?, &v.contiguous()?)?;
        let ctx = grouped_gqa_attention(
            &q,
            &k,
            &v,
            self.num_q_heads,
            self.num_kv_heads,
            self.head_dim,
            mask,
        )?;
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
        kv: &mut BoundedKvCache,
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
    embed_table: OnDemandEmbeddingTable,
    layers: Vec<Qwen3Layer>,
    output_norm: RmsNorm,
    lm_head: QMatMul,
    inv_freq: Vec<f64>,
    prefix_cache: Mutex<PrefixKvCachePool>,
}

impl LoadedQwen3Model {
    /// Load a quantized Qwen3 GGUF model onto the target Candle device.
    ///
    /// Wraps the file in `BufReader` for fast metadata/tensor parsing, keeps
    /// `token_embd.weight` unexpanded via row-wise on-demand lookup, and drops
    /// the load handle immediately so no persistent file lock is held while idle.
    pub fn load_from_gguf(
        gguf_path: &Path,
        device: Device,
        acceleration: LocalAccelerationMode,
    ) -> Result<Self, String> {
        let file = open_shared_read(gguf_path).map_err(|err| {
            format!(
                "Failed to open built-in local model GGUF '{}': {err}",
                gguf_path.display()
            )
        })?;
        let file_len = file
            .metadata()
            .map_err(|err| {
                format!(
                    "Failed reading GGUF metadata for '{}': {err}",
                    gguf_path.display()
                )
            })?
            .len();
        let mut reader = BufReader::new(file);
        let ct = gguf_file::Content::read(&mut reader)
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
        let embed_table = OnDemandEmbeddingTable::from_gguf(gguf_path, &ct, file_len, &device)?;

        let lm_head = if ct.tensor_infos.contains_key("output.weight") {
            load_qmatmul(&ct, &mut reader, "output.weight", &device)?
        } else {
            load_qmatmul(&ct, &mut reader, "token_embd.weight", &device)?
        };

        let output_norm = load_rms_norm(
            &ct,
            &mut reader,
            "output_norm.weight",
            config.rms_norm_eps,
            &device,
        )?;

        let mut layers = Vec::with_capacity(config.num_layers);
        for idx in 0..config.num_layers {
            layers.push(Qwen3Layer::load(&ct, &mut reader, idx, &config, &device)?);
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
            embed_table,
            layers,
            output_norm,
            lm_head,
            inv_freq,
            prefix_cache: Mutex::new(PrefixKvCachePool::new(DEFAULT_PREFIX_CACHE_MAX_BYTES)),
        })
    }

    /// Release all retained prefix KV cache buffers immediately (dropping
    /// tensors strictly outside the mutex).
    pub fn clear_prefix_cache(&self) {
        let evicted = {
            let mut pool = self.prefix_cache.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut pool.entries)
        };
        drop(evicted);
    }

    /// Inspect current warm prefix KV cache occupancy.
    pub fn prefix_cache_stats(&self) -> PrefixCacheStats {
        let pool = self.prefix_cache.lock().unwrap_or_else(|e| e.into_inner());
        PrefixCacheStats {
            entries: pool.entries.len(),
            total_tokens: pool.entries.iter().map(|e| e.tokens.len()).sum(),
            allocated_bytes: pool.total_allocated_bytes(),
        }
    }

    #[cfg(test)]
    pub(crate) fn set_prefix_cache_max_bytes(&self, max_bytes: usize) {
        let evicted = {
            let mut pool = self.prefix_cache.lock().unwrap_or_else(|e| e.into_inner());
            pool.max_bytes = max_bytes;
            if max_bytes == 0 {
                std::mem::take(&mut pool.entries)
            } else {
                Vec::new()
            }
        };
        drop(evicted);
    }

    fn max_cached_tokens_for_budget(&self, max_bytes: usize) -> usize {
        let total_tensors = self.config.num_layers.saturating_mul(2);
        let single_tensor_bytes_per_token = self
            .config
            .num_kv_heads
            .saturating_mul(self.config.head_dim)
            .saturating_mul(DType::F32.size_in_bytes());
        if total_tensors == 0 || single_tensor_bytes_per_token == 0 || max_bytes == 0 {
            return 0;
        }
        let per_tensor_budget = max_bytes / total_tensors;
        if per_tensor_budget == 0 {
            return 0;
        }
        let usable_per_tensor = if self.device.is_metal() {
            // Largest power-of-two buffer allocation <= per_tensor_budget so
            // Metal's next_power_of_two() allocator stays within max_bytes.
            1usize << (usize::BITS - 1 - per_tensor_budget.leading_zeros())
        } else {
            per_tensor_budget
        };
        usable_per_tensor / single_tensor_bytes_per_token
    }

    fn fresh_kv_caches(&self, prompt_len: usize, max_new_tokens: usize) -> Vec<BoundedKvCache> {
        (0..self.config.num_layers)
            .map(|_| BoundedKvCache::new(2, prompt_len, max_new_tokens, self.config.context_length))
            .collect()
    }

    /// Take exclusive ownership of the best matching cached prefix KV cache (if
    /// any) and arm it for `prompt_tokens`, leaving at least 1 uncached token
    /// so exact `last_logits` are always produced without caching logits.
    fn checkout_prefix_cache(
        &self,
        prompt_tokens: &[u32],
        max_new_tokens: usize,
    ) -> (Vec<BoundedKvCache>, usize) {
        let max_reuse = prompt_tokens.len().saturating_sub(1);
        if max_reuse == 0 {
            return (self.fresh_kv_caches(prompt_tokens.len(), max_new_tokens), 0);
        }

        let candidate = {
            let mut pool = self.prefix_cache.lock().unwrap_or_else(|e| e.into_inner());
            let best = pool
                .entries
                .iter()
                .enumerate()
                .filter_map(|(idx, entry)| {
                    let common = longest_common_prefix(&entry.tokens, prompt_tokens).min(max_reuse);
                    (common >= MIN_PREFIX_REUSE_TOKENS).then_some((idx, common))
                })
                .max_by_key(|&(_, common)| common);
            best.map(|(idx, reuse_len)| (pool.entries.swap_remove(idx), reuse_len))
        };

        let Some((mut entry, reuse_len)) = candidate else {
            return (self.fresh_kv_caches(prompt_tokens.len(), max_new_tokens), 0);
        };

        let valid_shape = entry.kv_caches.len() == self.config.num_layers
            && reuse_len <= self.config.context_length
            && entry
                .kv_caches
                .iter()
                .all(|kv| kv.current_seq_len() == entry.tokens.len());

        if !valid_shape {
            drop(entry);
            return (self.fresh_kv_caches(prompt_tokens.len(), max_new_tokens), 0);
        }

        for kv in &mut entry.kv_caches {
            if kv
                .prepare_for_reuse(
                    reuse_len,
                    prompt_tokens.len(),
                    max_new_tokens,
                    self.config.context_length,
                )
                .is_err()
            {
                drop(entry);
                return (self.fresh_kv_caches(prompt_tokens.len(), max_new_tokens), 0);
            }
        }

        (entry.kv_caches, reuse_len)
    }

    /// Return a clean, layer-synchronized KV cache to the prefix pool subject
    /// to `max_bytes` compaction and LRU slot limits, dropping any evicted
    /// tensors strictly outside the mutex.
    fn checkin_prefix_cache(
        &self,
        mut executed_tokens: Vec<u32>,
        mut kv_caches: Vec<BoundedKvCache>,
    ) {
        if executed_tokens.is_empty()
            || kv_caches.len() != self.config.num_layers
            || kv_caches
                .iter()
                .any(|kv| kv.current_seq_len() != executed_tokens.len())
        {
            return;
        }

        let max_bytes = {
            let pool = self.prefix_cache.lock().unwrap_or_else(|e| e.into_inner());
            pool.max_bytes
        };
        if max_bytes == 0 {
            return;
        }

        let mut entry_bytes: usize = kv_caches.iter().map(BoundedKvCache::allocated_bytes).sum();
        if entry_bytes > max_bytes {
            let max_tokens = self.max_cached_tokens_for_budget(max_bytes);
            let retain_len = executed_tokens.len().min(max_tokens);
            if retain_len == 0 {
                return;
            }
            for kv in &mut kv_caches {
                if kv.compact(retain_len).is_err() {
                    return;
                }
            }
            executed_tokens.truncate(retain_len);
            entry_bytes = kv_caches.iter().map(BoundedKvCache::allocated_bytes).sum();
            if entry_bytes > max_bytes {
                return;
            }
        }

        let new_entry = PrefixKvCacheEntry {
            tokens: executed_tokens,
            kv_caches,
            last_used: Instant::now(),
        };

        let evicted = {
            let mut pool = self.prefix_cache.lock().unwrap_or_else(|e| e.into_inner());
            if pool.max_bytes == 0 || entry_bytes > pool.max_bytes {
                vec![new_entry]
            } else {
                let mut evicted = Vec::new();
                pool.entries.push(new_entry);
                while pool.entries.len() > MAX_PREFIX_CACHE_SLOTS
                    || (pool.entries.len() > 1 && pool.total_allocated_bytes() > pool.max_bytes)
                {
                    if let Some((oldest_idx, _)) = pool
                        .entries
                        .iter()
                        .enumerate()
                        .min_by_key(|(_, entry)| entry.last_used)
                    {
                        evicted.push(pool.entries.swap_remove(oldest_idx));
                    } else {
                        break;
                    }
                }
                evicted
            }
        };
        drop(evicted);
    }

    /// Run streaming causal generation emitting visible text deltas only.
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
        self.generate_chat_stream_events(messages, options, cancel, |delta| match delta {
            LocalStreamDelta::Text(text) => on_delta(&text),
            LocalStreamDelta::Thinking(_) => Ok(()),
        })
    }

    /// Run streaming causal generation with safe multi-turn prefix KV cache
    /// reuse, Qwen3 `<think>...</think>` reasoning stream parsing, optional
    /// thinking-budget soft close, and per-token cooperative cancellation.
    pub fn generate_chat_stream_events<F>(
        &self,
        messages: &[ChatMessage],
        options: &GenerationOptions,
        cancel: &CancellationToken,
        mut on_delta: F,
    ) -> Result<GenerationSummary, String>
    where
        F: FnMut(LocalStreamDelta) -> Result<(), String>,
    {
        if cancel.is_cancelled() {
            return Ok(GenerationSummary {
                input_tokens: 0,
                cached_input_tokens: 0,
                output_tokens: 0,
                reasoning_tokens: 0,
                stop_reason: GenerationStopReason::Cancelled,
            });
        }

        let (effective_disable_thinking, effective_thinking_budget) = resolve_effective_thinking(
            options.disable_thinking,
            options.max_thinking_tokens,
            options.max_new_tokens,
        );

        let embed_file = self.embed_table.open_file()?;
        let encoded_segments = self
            .tokenizer
            .encode_chat_prompt_segments(messages, effective_disable_thinking);
        let max_prompt_tokens = self
            .config
            .context_length
            .saturating_sub(options.max_new_tokens.min(self.config.context_length / 2))
            .max(1);
        let prompt_tokens = budget_chat_prompt_tokens(encoded_segments, max_prompt_tokens)?;
        let input_tokens = prompt_tokens.len() as u64;

        let (mut kv_caches, reuse_len) =
            self.checkout_prefix_cache(&prompt_tokens, options.max_new_tokens);
        let cached_input_tokens = reuse_len as u64;
        let mut executed_tokens = Vec::with_capacity(
            prompt_tokens
                .len()
                .saturating_add(options.max_new_tokens.min(256)),
        );
        executed_tokens.extend_from_slice(&prompt_tokens[..reuse_len]);

        // Prefill only the uncached suffix in chunks so cancellation stays responsive.
        let mut offset = reuse_len;
        let mut last_logits: Option<Tensor> = None;
        for chunk in prompt_tokens[reuse_len..].chunks(PREFILL_CHUNK_SIZE) {
            if cancel.is_cancelled() {
                self.checkin_prefix_cache(executed_tokens, kv_caches);
                return Ok(GenerationSummary {
                    input_tokens,
                    cached_input_tokens,
                    output_tokens: 0,
                    reasoning_tokens: 0,
                    stop_reason: GenerationStopReason::Cancelled,
                });
            }
            let logits = self
                .forward_tokens(chunk, offset, &mut kv_caches, &embed_file)
                .map_err(|err| format!("Local model prefill failed: {err}"))?;
            executed_tokens.extend_from_slice(chunk);
            offset += chunk.len();
            last_logits = Some(logits);
        }

        let Some(mut logits) = last_logits else {
            self.checkin_prefix_cache(executed_tokens, kv_caches);
            return Ok(GenerationSummary {
                input_tokens: 0,
                cached_input_tokens: 0,
                output_tokens: 0,
                reasoning_tokens: 0,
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
        let mut think_parser = ThinkStreamParser::new(effective_disable_thinking);
        let mut output_tokens = 0u64;
        let mut reasoning_tokens = 0u64;
        let mut forced_think_close = false;
        let mut stop_reason = GenerationStopReason::Length;
        let kv_hard_limit = kv_caches
            .first()
            .map_or(self.config.context_length, BoundedKvCache::hard_max_seq_len)
            .min(self.config.context_length);

        let think_open_id = self.tokenizer.think_open_id();
        let think_close_id = self.tokenizer.think_close_id();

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

            if think_open_id == Some(next_token) {
                // Only honor `<think>` control token at the leading boundary;
                // drop duplicate/late control tokens so literal `<think>` never leaks.
                if think_parser.can_enter_think() {
                    let flushed = utf8.finish();
                    if !flushed.is_empty() {
                        for delta in think_parser.push(&flushed) {
                            on_delta(delta)?;
                        }
                    }
                    for delta in think_parser.push("<think>") {
                        on_delta(delta)?;
                    }
                    if !effective_disable_thinking && think_parser.is_inside_think() {
                        reasoning_tokens += 1;
                    }
                }
            } else if think_close_id == Some(next_token) {
                // Only honor `</think>` control token while actually inside a think block;
                // drop orphan `</think>` tokens without leaking literal text or miscounting.
                if think_parser.is_inside_think() {
                    let flushed = utf8.finish();
                    if !flushed.is_empty() {
                        for delta in think_parser.push(&flushed) {
                            on_delta(delta)?;
                        }
                    }
                    for delta in think_parser.push("</think>") {
                        on_delta(delta)?;
                    }
                    if !effective_disable_thinking {
                        reasoning_tokens += 1;
                    }
                }
            } else {
                let was_inside_think = think_parser.is_inside_think();
                if let Some(bytes) = self.tokenizer.token_bytes(next_token, true) {
                    let decoded = utf8.push(bytes);
                    for delta in think_parser.push(&decoded) {
                        on_delta(delta)?;
                    }
                }
                if !effective_disable_thinking
                    && (was_inside_think || think_parser.is_inside_think())
                {
                    reasoning_tokens += 1;
                }
            }

            if output_tokens as usize >= options.max_new_tokens || offset >= kv_hard_limit {
                stop_reason = GenerationStopReason::Length;
                break;
            }

            logits = self
                .forward_tokens(&[next_token], offset, &mut kv_caches, &embed_file)
                .map_err(|err| format!("Local model decode failed: {err}"))?;
            executed_tokens.push(next_token);
            offset += 1;

            if !effective_disable_thinking
                && !forced_think_close
                && think_parser.is_inside_think()
                && effective_thinking_budget
                    .is_some_and(|budget| reasoning_tokens as usize >= budget)
            {
                let mut close_tokens: Vec<u32> = if let Some(close_id) = think_close_id {
                    vec![close_id]
                } else {
                    self.tokenizer.encode("</think>")
                };
                // Only transition `think_parser` out of InThink when closing tokens
                // are actually injected into the KV cache; otherwise keep InThink so
                // continued model monologue cannot leak into visible Text.
                if !close_tokens.is_empty()
                    && offset.saturating_add(close_tokens.len()) <= kv_hard_limit
                    && (output_tokens as usize) < options.max_new_tokens
                {
                    for tok in self.tokenizer.encode("\n\n") {
                        if offset + close_tokens.len() < kv_hard_limit {
                            close_tokens.push(tok);
                        }
                    }
                    logits = self
                        .forward_tokens(&close_tokens, offset, &mut kv_caches, &embed_file)
                        .map_err(|err| format!("Local model think-close failed: {err}"))?;
                    executed_tokens.extend_from_slice(&close_tokens);
                    offset += close_tokens.len();

                    forced_think_close = true;
                    let flushed = utf8.finish();
                    if !flushed.is_empty() {
                        for delta in think_parser.push(&flushed) {
                            on_delta(delta)?;
                        }
                    }
                    for delta in think_parser.push("</think>") {
                        on_delta(delta)?;
                    }
                }
            }
        }

        if stop_reason != GenerationStopReason::Cancelled {
            let tail_utf8 = utf8.finish();
            if !tail_utf8.is_empty() {
                for delta in think_parser.push(&tail_utf8) {
                    on_delta(delta)?;
                }
            }
            for delta in think_parser.finish() {
                on_delta(delta)?;
            }
        }

        self.checkin_prefix_cache(executed_tokens, kv_caches);

        Ok(GenerationSummary {
            input_tokens,
            cached_input_tokens,
            output_tokens,
            reasoning_tokens,
            stop_reason,
        })
    }

    fn forward_tokens(
        &self,
        tokens: &[u32],
        offset: usize,
        kv_caches: &mut [BoundedKvCache],
        embed_file: &File,
    ) -> candle_core::Result<Tensor> {
        let seq_len = tokens.len();
        let mut x = self
            .embed_table
            .embed_ids(tokens, embed_file)?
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

/// Fit encoded ChatML segments within `max_tokens` by trimming older middle
/// history turns on whole turn boundaries.
///
/// Always preserves leading system instructions, the latest user turn, and the
/// assistant generation prefix intact; returns an explicit context-limit error
/// if those required segments alone exceed `max_tokens`.
pub(crate) fn budget_chat_prompt_tokens(
    encoded: EncodedChatPrompt,
    max_tokens: usize,
) -> Result<Vec<u32>, String> {
    let latest_len = encoded.latest_user_turn.as_ref().map_or(0, Vec::len);
    let required = encoded
        .system_tokens
        .len()
        .saturating_add(latest_len)
        .saturating_add(encoded.generation_prefix.len());
    if required > max_tokens {
        return Err(format!(
            "Prompt exceeds built-in local model context limit ({required} required tokens for system instructions, latest user turn, and assistant prefix > {max_tokens} available prompt tokens)"
        ));
    }

    let mut remaining = max_tokens.saturating_sub(required);
    let mut kept_history: Vec<Vec<u32>> = Vec::new();
    for turn in encoded.history_turns.into_iter().rev() {
        if turn.len() <= remaining {
            remaining -= turn.len();
            kept_history.push(turn);
        } else {
            break;
        }
    }
    kept_history.reverse();

    let total_len = max_tokens.saturating_sub(remaining);
    let mut out = Vec::with_capacity(total_len.max(1));
    out.extend(encoded.system_tokens);
    for turn in kept_history {
        out.extend(turn);
    }
    if let Some(latest) = encoded.latest_user_turn {
        out.extend(latest);
    }
    out.extend(encoded.generation_prefix);
    if out.is_empty() {
        out.push(0);
    }
    Ok(out)
}

/// Apply repeat penalty at most once per unique token ID in `recent_tokens`,
/// then select the argmax token greedily.
pub(crate) fn sample_greedy_with_penalty(
    logits: &Tensor,
    recent_tokens: &[u32],
    repeat_penalty: f32,
) -> candle_core::Result<u32> {
    let mut scores = logits.to_vec1::<f32>()?;
    if scores.is_empty() {
        return Ok(0);
    }
    if (repeat_penalty - 1.0).abs() > 1e-4 && !recent_tokens.is_empty() {
        let mut unique_recent: Vec<u32> = recent_tokens.to_vec();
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
        if val.is_finite() && val > best_val {
            best_val = val;
            best_idx = idx;
        }
    }
    Ok(best_idx as u32)
}

fn load_qmatmul<R: Read + Seek>(
    ct: &gguf_file::Content,
    reader: &mut R,
    name: &str,
    device: &Device,
) -> Result<QMatMul, String> {
    let qt = ct
        .tensor(reader, name, device)
        .map_err(|err| format!("Failed loading GGUF tensor '{name}': {err}"))?;
    QMatMul::from_qtensor(qt)
        .map_err(|err| format!("Failed preparing QMatMul for tensor '{name}': {err}"))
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
        .map_err(|err| format!("Failed loading GGUF tensor '{name}': {err}"))?;
    let weight = qt
        .dequantize(device)
        .and_then(|t| t.to_dtype(DType::F32))
        .map_err(|err| format!("Failed dequantizing RMSNorm '{name}': {err}"))?;
    Ok(RmsNorm::new(weight, eps))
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
    if num_layers == 0 || hidden_size == 0 || num_q_heads == 0 || num_kv_heads == 0 {
        return Err("GGUF model dimensions must be non-zero".to_owned());
    }
    if !num_q_heads.is_multiple_of(num_kv_heads) {
        return Err(format!(
            "GGUF head_count ({num_q_heads}) is not divisible by head_count_kv ({num_kv_heads})"
        ));
    }
    let head_dim = meta_usize(metadata, &format!("{arch}.attention.key_length"))
        .unwrap_or(hidden_size / num_q_heads);
    if head_dim == 0 || !head_dim.is_multiple_of(2) {
        return Err(format!(
            "GGUF attention head_dim ({head_dim}) must be positive and even"
        ));
    }
    let context_length = meta_usize(metadata, &format!("{arch}.context_length")).unwrap_or(40_960);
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
        gguf_file::Value::U8(v) => Some(usize::from(*v)),
        gguf_file::Value::U16(v) => Some(usize::from(*v)),
        gguf_file::Value::U32(v) => usize::try_from(*v).ok(),
        gguf_file::Value::U64(v) => usize::try_from(*v).ok(),
        gguf_file::Value::I32(v) => usize::try_from(*v).ok(),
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

fn compute_rope_cos_sin(
    inv_freq: &[f64],
    offset: usize,
    seq_len: usize,
    device: &Device,
) -> candle_core::Result<(Tensor, Tensor)> {
    let half_dim = inv_freq.len();
    let mut cos_vals = Vec::with_capacity(seq_len * half_dim);
    let mut sin_vals = Vec::with_capacity(seq_len * half_dim);
    for pos in offset..(offset + seq_len) {
        let p = pos as f64;
        for &freq in inv_freq {
            let theta = p * freq;
            cos_vals.push(theta.cos() as f32);
            sin_vals.push(theta.sin() as f32);
        }
    }
    let cos = Tensor::from_vec(cos_vals, (1, 1, seq_len, half_dim), device)?;
    let sin = Tensor::from_vec(sin_vals, (1, 1, seq_len, half_dim), device)?;
    Ok((cos, sin))
}

fn apply_rotary_emb(x: &Tensor, cos: &Tensor, sin: &Tensor) -> candle_core::Result<Tensor> {
    let head_dim = x.dim(D::Minus1)?;
    let half = head_dim / 2;
    let x1 = x.narrow(D::Minus1, 0, half)?;
    let x2 = x.narrow(D::Minus1, half, half)?;
    let rot_first = (x1.broadcast_mul(cos)? - x2.broadcast_mul(sin)?)?;
    let rot_second = (x1.broadcast_mul(sin)? + x2.broadcast_mul(cos)?)?;
    Tensor::cat(&[rot_first, rot_second], D::Minus1)
}

/// Grouped-Query Attention without expanding or copying the historical K/V cache.
///
/// Regroups queries from `(b, num_kv_heads * n_rep, seq_len, head_dim)` into
/// `(b, num_kv_heads, n_rep * seq_len, head_dim)` (zero-copy on contiguous Q) so
/// every query group attends directly against its shared `(b, num_kv_heads, total_len, head_dim)`
/// K/V cache slice without materializing `n_rep` copies of past K/V tensors.
pub(crate) fn grouped_gqa_attention(
    q: &Tensor,
    k: &Tensor,
    v: &Tensor,
    num_q_heads: usize,
    num_kv_heads: usize,
    head_dim: usize,
    mask: Option<&Tensor>,
) -> candle_core::Result<Tensor> {
    let (b, q_heads, seq_len, _) = q.dims4()?;
    debug_assert_eq!(q_heads, num_q_heads);
    let n_rep = num_q_heads / num_kv_heads;
    let scale = 1.0 / (head_dim as f64).sqrt();

    if n_rep == 1 {
        let mut scores = (q.matmul(&k.transpose(2, 3)?)? * scale)?;
        if let Some(mask) = mask {
            scores = scores.broadcast_add(mask)?;
        }
        let probs = candle_nn::ops::softmax_last_dim(&scores)?;
        return probs.matmul(v);
    }

    let total_len = k.dim(2)?;
    let q_grouped = q
        .contiguous()?
        .reshape((b, num_kv_heads, n_rep * seq_len, head_dim))?;
    let mut scores = (q_grouped.matmul(&k.transpose(2, 3)?)? * scale)?;
    if let Some(mask) = mask {
        let scores_5d = scores.reshape((b, num_kv_heads, n_rep, seq_len, total_len))?;
        let mask_5d = mask.unsqueeze(2)?;
        scores = scores_5d.broadcast_add(&mask_5d)?.reshape((
            b,
            num_kv_heads,
            n_rep * seq_len,
            total_len,
        ))?;
    }
    let probs = candle_nn::ops::softmax_last_dim(&scores)?;
    let ctx_grouped = probs.matmul(v)?;
    ctx_grouped.reshape((b, num_q_heads, seq_len, head_dim))
}

pub(crate) fn create_causal_mask(
    seq_len: usize,
    offset: usize,
    device: &Device,
) -> candle_core::Result<Tensor> {
    let total_len = offset + seq_len;
    let mut data = vec![0.0f32; seq_len * total_len];
    for row in 0..seq_len {
        let allowed = offset + row;
        for col in (allowed + 1)..total_len {
            data[row * total_len + col] = f32::NEG_INFINITY;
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
        // FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE
        opts.share_mode(0x0000_0001 | 0x0000_0002 | 0x0000_0004);
    }
    opts.open(path)
}

#[cfg(unix)]
fn read_exact_at(file: &File, buf: &mut [u8], offset: u64) -> std::io::Result<()> {
    use std::os::unix::fs::FileExt;
    file.read_exact_at(buf, offset)
}

#[cfg(windows)]
fn read_exact_at(file: &File, mut buf: &mut [u8], mut offset: u64) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        let n = file.seek_read(buf, offset)?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "unexpected EOF while reading quantized embedding row",
            ));
        }
        buf = &mut buf[n..];
        offset = offset.saturating_add(n as u64);
    }
    Ok(())
}
