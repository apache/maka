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

use super::qwen3_gguf::{GenerationOptions, GenerationStopReason, LoadedQwen3Model};
use super::tokenizer::{ChatMessage, ThinkBlockFilter, Utf8StreamDecoder};
use super::{
    LocalAccelerationMode, LocalModelRuntime, detect_acceleration_mode,
    relative_gguf_path_for_model,
};
use crate::{
    ModelError, ModelEvent, ModelExecutor, ModelRequest, ProviderAuth, ProviderConfig,
    ProviderKind, RequestCompression, StepBuilder, ToolChoiceMode, prompt,
};
use candle_core::Device;
use maka_agent_facts::context::ModelOperation;
use maka_agent_facts::language::Language;
use maka_agent_facts::model::ModelFinishReason;
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("{prefix}-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).expect("create temp test dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Write a tiny valid GGUF v3 Qwen3 causal LM fixture (~12 KB) to `path`.
///
/// Dimensions: 1 layer, hidden=8, ffn=16, q_heads=2, kv_heads=1, head_dim=4,
/// vocab=16 (including ChatML + <think> tokens + multi-byte UTF-8 pieces).
/// Weights are deterministic F32 tensors designed so `output.weight` strongly
/// favors a predictable non-EOS token, ensuring deterministic multi-token generation.
fn write_synthetic_qwen3_gguf(path: &Path) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create gguf parent");
    }

    const HIDDEN: usize = 8;
    const FFN: usize = 16;
    const Q_HEADS: usize = 2;
    const KV_HEADS: usize = 1;
    const HEAD_DIM: usize = 4;
    const VOCAB: usize = 16;

    // 16 tokens: ASCII words, multi-byte UTF-8 piece, and Qwen3 special tokens.
    let vocab: [&str; VOCAB] = [
        "hello",
        "Ġworld",
        "!",
        "Ċ",
        "Ġ",
        "a",
        "b",
        "user",
        "system",
        "assistant",
        "ok",
        "<|endoftext|>",
        "<|im_start|>",
        "<|im_end|>",
        "<think>",
        "</think>",
    ];
    let token_types: [u32; VOCAB] = [
        1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, // normal
        3, 3, 3, 4, 4, // control / user-defined
    ];

    let mut hdr = Vec::new();
    let push_str = |buf: &mut Vec<u8>, s: &str| {
        buf.extend_from_slice(&(s.len() as u64).to_le_bytes());
        buf.extend_from_slice(s.as_bytes());
    };
    let push_kv_str = |buf: &mut Vec<u8>, k: &str, v: &str| {
        push_str(buf, k);
        buf.extend_from_slice(&8u32.to_le_bytes()); // STRING
        push_str(buf, v);
    };
    let push_kv_u32 = |buf: &mut Vec<u8>, k: &str, v: u32| {
        push_str(buf, k);
        buf.extend_from_slice(&4u32.to_le_bytes()); // UINT32
        buf.extend_from_slice(&v.to_le_bytes());
    };
    let push_kv_f32 = |buf: &mut Vec<u8>, k: &str, v: f32| {
        push_str(buf, k);
        buf.extend_from_slice(&6u32.to_le_bytes()); // FLOAT32
        buf.extend_from_slice(&v.to_le_bytes());
    };

    // Build tensors (14 tensors: token_embd, output_norm, output, + 11 layer-0 tensors)
    let mut tensors: Vec<(&str, Vec<u64>, Vec<f32>)> = Vec::new();
    let mut emb = vec![0.1f32; VOCAB * HIDDEN];
    // Give token 10 ("ok") a distinct positive direction along dim 0
    for r in 0..VOCAB {
        emb[r * HIDDEN] = 0.5;
    }
    tensors.push(("token_embd.weight", vec![HIDDEN as u64, VOCAB as u64], emb));
    tensors.push(("output_norm.weight", vec![HIDDEN as u64], vec![1.0; HIDDEN]));

    let mut out_w = vec![0.0f32; VOCAB * HIDDEN];
    // Strongly favor token 0 ("hello") and token 10 ("ok") so greedy decode emits visible text
    for c in 0..HIDDEN {
        out_w[10 * HIDDEN + c] = 3.0;
        out_w[c] = 2.0;
    }
    tensors.push(("output.weight", vec![HIDDEN as u64, VOCAB as u64], out_w));

    // Layer 0
    tensors.push((
        "blk.0.attn_norm.weight",
        vec![HIDDEN as u64],
        vec![1.0; HIDDEN],
    ));
    tensors.push((
        "blk.0.attn_q.weight",
        vec![HIDDEN as u64, (Q_HEADS * HEAD_DIM) as u64],
        vec![0.05; HIDDEN * Q_HEADS * HEAD_DIM],
    ));
    tensors.push((
        "blk.0.attn_k.weight",
        vec![HIDDEN as u64, (KV_HEADS * HEAD_DIM) as u64],
        vec![0.05; HIDDEN * KV_HEADS * HEAD_DIM],
    ));
    tensors.push((
        "blk.0.attn_v.weight",
        vec![HIDDEN as u64, (KV_HEADS * HEAD_DIM) as u64],
        vec![0.05; HIDDEN * KV_HEADS * HEAD_DIM],
    ));
    tensors.push((
        "blk.0.attn_output.weight",
        vec![(Q_HEADS * HEAD_DIM) as u64, HIDDEN as u64],
        vec![0.05; Q_HEADS * HEAD_DIM * HIDDEN],
    ));
    tensors.push((
        "blk.0.attn_q_norm.weight",
        vec![HEAD_DIM as u64],
        vec![1.0; HEAD_DIM],
    ));
    tensors.push((
        "blk.0.attn_k_norm.weight",
        vec![HEAD_DIM as u64],
        vec![1.0; HEAD_DIM],
    ));
    tensors.push((
        "blk.0.ffn_norm.weight",
        vec![HIDDEN as u64],
        vec![1.0; HIDDEN],
    ));
    tensors.push((
        "blk.0.ffn_gate.weight",
        vec![HIDDEN as u64, FFN as u64],
        vec![0.05; HIDDEN * FFN],
    ));
    tensors.push((
        "blk.0.ffn_up.weight",
        vec![HIDDEN as u64, FFN as u64],
        vec![0.05; HIDDEN * FFN],
    ));
    tensors.push((
        "blk.0.ffn_down.weight",
        vec![FFN as u64, HIDDEN as u64],
        vec![0.05; FFN * HIDDEN],
    ));

    let kv_count = 14u64;
    hdr.extend_from_slice(b"GGUF");
    hdr.extend_from_slice(&3u32.to_le_bytes()); // version 3
    hdr.extend_from_slice(&(tensors.len() as u64).to_le_bytes());
    hdr.extend_from_slice(&kv_count.to_le_bytes());

    push_kv_str(&mut hdr, "general.architecture", "qwen3");
    push_kv_u32(&mut hdr, "qwen3.block_count", 1);
    push_kv_u32(&mut hdr, "qwen3.context_length", 256);
    push_kv_u32(&mut hdr, "qwen3.embedding_length", HIDDEN as u32);
    push_kv_u32(&mut hdr, "qwen3.feed_forward_length", FFN as u32);
    push_kv_u32(&mut hdr, "qwen3.attention.head_count", Q_HEADS as u32);
    push_kv_u32(&mut hdr, "qwen3.attention.head_count_kv", KV_HEADS as u32);
    push_kv_u32(&mut hdr, "qwen3.attention.key_length", HEAD_DIM as u32);
    push_kv_f32(&mut hdr, "qwen3.rope.freq_base", 1_000_000.0);
    push_kv_f32(&mut hdr, "qwen3.attention.layer_norm_rms_epsilon", 1e-6);
    push_kv_u32(&mut hdr, "tokenizer.ggml.eos_token_id", 13);

    // tokenizer.ggml.tokens (array of strings)
    push_str(&mut hdr, "tokenizer.ggml.tokens");
    hdr.extend_from_slice(&9u32.to_le_bytes()); // ARRAY
    hdr.extend_from_slice(&8u32.to_le_bytes()); // element STRING
    hdr.extend_from_slice(&(VOCAB as u64).to_le_bytes());
    for tok in vocab {
        push_str(&mut hdr, tok);
    }

    // tokenizer.ggml.token_type (array of u32)
    push_str(&mut hdr, "tokenizer.ggml.token_type");
    hdr.extend_from_slice(&9u32.to_le_bytes()); // ARRAY
    hdr.extend_from_slice(&4u32.to_le_bytes()); // element UINT32
    hdr.extend_from_slice(&(VOCAB as u64).to_le_bytes());
    for ty in token_types {
        hdr.extend_from_slice(&ty.to_le_bytes());
    }

    // tokenizer.ggml.merges (empty string array)
    push_str(&mut hdr, "tokenizer.ggml.merges");
    hdr.extend_from_slice(&9u32.to_le_bytes());
    hdr.extend_from_slice(&8u32.to_le_bytes());
    hdr.extend_from_slice(&0u64.to_le_bytes());

    // Tensor directory + 32-byte aligned data buffer
    let mut data_buf = Vec::new();
    for (name, dims, values) in &tensors {
        let offset = data_buf.len() as u64;
        push_str(&mut hdr, name);
        hdr.extend_from_slice(&(dims.len() as u32).to_le_bytes());
        for &d in dims {
            hdr.extend_from_slice(&d.to_le_bytes());
        }
        hdr.extend_from_slice(&0u32.to_le_bytes()); // GGML_TYPE_F32 = 0
        hdr.extend_from_slice(&offset.to_le_bytes());

        for &v in values {
            data_buf.extend_from_slice(&v.to_le_bytes());
        }
        while !data_buf.len().is_multiple_of(32) {
            data_buf.push(0);
        }
    }

    // Align header end to 32 bytes before tensor data block
    while !hdr.len().is_multiple_of(32) {
        hdr.push(0);
    }
    hdr.extend_from_slice(&data_buf);
    fs::write(path, hdr).expect("write synthetic gguf");
}

#[test]
fn utf8_stream_decoder_preserves_split_multibyte_cjk() {
    let mut decoder = Utf8StreamDecoder::default();
    let bytes = "你好世界".as_bytes();
    let mut combined = String::new();
    for byte in bytes {
        combined.push_str(&decoder.push(&[*byte]));
    }
    combined.push_str(&decoder.finish());
    assert_eq!(combined, "你好世界");
}

#[test]
fn think_block_filter_strips_leading_think_block_across_chunks() {
    let mut filter = ThinkBlockFilter::new(true);
    let mut out = String::new();
    for chunk in [
        "<thi",
        "nk>internal",
        " reasoning</th",
        "ink>

",
        "Cleaned ",
        "text.",
    ] {
        out.push_str(&filter.push(chunk));
    }
    out.push_str(&filter.finish());
    assert_eq!(out, "Cleaned text.");
}

#[test]
fn synthetic_qwen3_gguf_loads_and_generates_on_cpu_and_preferred_device() {
    let tmp = TempDirGuard::new("maka-qwen3-gguf");
    let gguf = tmp.path().join("tiny.gguf");
    write_synthetic_qwen3_gguf(&gguf);

    let model = LoadedQwen3Model::load_from_gguf(&gguf, Device::Cpu, LocalAccelerationMode::Cpu)
        .expect("load synthetic gguf on CPU");
    assert_eq!(model.config.num_layers, 1);
    assert_eq!(model.tokenizer.vocab_size(), 16);

    let messages = vec![
        ChatMessage {
            role: "system",
            content: "ok".into(),
        },
        ChatMessage {
            role: "user",
            content: "hello".into(),
        },
    ];
    let opts = GenerationOptions {
        max_new_tokens: 4,
        disable_thinking: true,
        repeat_penalty: 1.0,
        repeat_last_n: 0,
    };
    let mut streamed = String::new();
    let summary = model
        .generate_chat_stream(&messages, &opts, &CancellationToken::new(), |delta| {
            streamed.push_str(delta);
            Ok(())
        })
        .expect("generate on CPU");

    assert!(summary.input_tokens > 0);
    assert_eq!(summary.output_tokens, 4);
    assert_eq!(summary.stop_reason, GenerationStopReason::Length);
    assert!(!streamed.is_empty(), "expected non-empty streamed output");

    // Also verify preferred device (Metal GPU on Apple Silicon, CPU elsewhere)
    let (pref_dev, pref_mode) = super::select_device();
    assert_eq!(pref_mode, detect_acceleration_mode());
    let pref_model = LoadedQwen3Model::load_from_gguf(&gguf, pref_dev, pref_mode)
        .expect("load synthetic gguf on preferred device");
    let mut pref_out = String::new();
    let pref_summary = pref_model
        .generate_chat_stream(&messages, &opts, &CancellationToken::new(), |delta| {
            pref_out.push_str(delta);
            Ok(())
        })
        .expect("generate on preferred device");
    assert_eq!(pref_summary.output_tokens, 4);
    assert_eq!(pref_out, streamed);
}

#[tokio::test]
async fn model_executor_streams_builtin_local_end_to_end_and_supports_cancel_and_unload() {
    let tmp = TempDirGuard::new("maka-local-exec");
    let model_id = maka_providers::builtin_local::QWEN3_0_6B_MODEL_ID;
    let rel = relative_gguf_path_for_model(model_id).expect("known builtin model");
    let gguf_path = tmp.path().join(rel);
    write_synthetic_qwen3_gguf(&gguf_path);

    let runtime = LocalModelRuntime::with_root_and_ttl(tmp.path(), Duration::from_millis(40), true);
    let executor = ModelExecutor::new(Duration::from_secs(10))
        .expect("executor")
        .with_local_runtime(runtime.clone());

    let make_request = |max_tokens: u64| ModelRequest {
        operation: ModelOperation::default(),
        language: Language::default(),
        provider: ProviderConfig {
            connection_id: Some(maka_providers::builtin_local::CONNECTION_ID.into()),
            kind: ProviderKind::BuiltinLocal,
            adapter: Some(maka_providers::builtin_local::ADAPTER.into()),
            model: model_id.into(),
            base_url: maka_providers::builtin_local::BASE_URL.into(),
            auth: ProviderAuth::RequestHeaders(BTreeMap::new()),
            remote: None,
            capabilities: Default::default(),
            input_modalities: Default::default(),
            media_transport: Default::default(),
            image_input: None,
            network: Default::default(),
            headers: BTreeMap::new(),
            body_overlay: None,
            request_compression: RequestCompression::None,
        },
        prompt: prompt::Prompt::from_messages(vec![prompt::Message::user("hello")]),
        tools: Vec::new(),
        tool_choice: ToolChoiceMode::Auto,
        provider_options: json!({ "builtinLocal": { "disableThinking": true } }),
        max_output_tokens: Some(max_tokens),
    };

    // 1. Streaming execution through ModelExecutor
    let mut stream = executor
        .stream(make_request(3), CancellationToken::new())
        .await
        .expect("open builtin local stream");
    let mut builder = StepBuilder::default();
    let mut saw_delta = false;
    while let Some(item) = stream.next().await {
        let emission = item.expect("next event");
        if matches!(emission.event, ModelEvent::PartDelta { .. }) {
            saw_delta = true;
        }
        builder.push(emission.event).expect("push event");
    }
    stream.cancel_and_wait().await.expect("stream cleanup");
    let step = builder.finish().expect("finish step");
    assert!(saw_delta, "expected streaming PartDelta events");
    assert_eq!(step.finish_reason, ModelFinishReason::Length);
    assert!(step.usage.input_tokens.unwrap_or(0) > 0);
    assert_eq!(step.usage.output_tokens, Some(3));
    assert_eq!(runtime.cached_model_count(), 1);

    // 2. Cooperative cancellation
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let cancel_res = executor.stream(make_request(8), cancelled).await;
    match cancel_res {
        Err(ModelError::Cancelled) => {}
        Ok(mut s) => {
            let mut got_cancelled = false;
            while let Some(res) = s.next().await {
                if matches!(res, Err(ModelError::Cancelled)) {
                    got_cancelled = true;
                    break;
                }
            }
            let _ = s.cancel_and_wait().await;
            assert!(got_cancelled, "expected ModelError::Cancelled");
        }
        Err(other) => panic!("unexpected error on cancelled local stream: {other:?}"),
    }

    // 3. Synchronous unload_model_and_wait waits for active lease to drop
    let lease = runtime.acquire(model_id).await.expect("acquire lease");
    let rt_unload = runtime.clone();
    let unload_task = tokio::spawn(async move {
        rt_unload.unload_model_and_wait(model_id).await;
    });
    tokio::time::sleep(Duration::from_millis(15)).await;
    assert!(
        !unload_task.is_finished(),
        "unload must wait for active lease"
    );
    drop(lease);
    unload_task
        .await
        .expect("unload completes after lease drop");
    assert_eq!(runtime.cached_model_count(), 0);

    // 4. Idle TTL eviction automatically drops cached model after idle window
    {
        let _lease = runtime.acquire(model_id).await.expect("re-acquire");
        assert_eq!(runtime.cached_model_count(), 1);
    }
    tokio::time::sleep(Duration::from_millis(90)).await;
    assert_eq!(
        runtime.cached_model_count(),
        0,
        "idle reaper should evict unused built-in local model"
    );
}
