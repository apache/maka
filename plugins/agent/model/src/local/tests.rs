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

use super::adapter::collect_chat_messages_with_budget;
use super::qwen3_gguf::{
    BoundedKvCache, GenerationOptions, GenerationStopReason, LoadedQwen3Model,
    budget_chat_prompt_tokens, resolve_effective_thinking, retained_tensor_bytes,
    sample_greedy_with_penalty,
};
use super::tokenizer::{
    ChatMessage, EncodedChatPrompt, GgufBpeTokenizer, LocalStreamDelta, ThinkStreamParser,
    Utf8StreamDecoder,
};
use super::{
    LocalAccelerationMode, LocalModelRuntime, detect_acceleration_mode,
    relative_gguf_path_for_model,
};
use crate::{
    ModelError, ModelEvent, ModelExecutor, ModelRequest, ProviderAuth, ProviderConfig,
    ProviderKind, RequestCompression, StepBuilder, ToolChoiceMode, prompt,
};
use candle_core::{Device, Tensor};
use maka_agent_facts::context::ModelOperation;
use maka_agent_facts::language::Language;
use maka_agent_facts::model::ModelFinishReason;
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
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
fn think_stream_parser_strips_leading_think_block_when_disabled_and_keeps_body_tags() {
    let mut parser = ThinkStreamParser::new(true);
    let mut out = String::new();
    for chunk in [
        "<thi",
        "nk>internal",
        " reasoning</th",
        "ink>\n\n",
        "Cleaned ",
        "text mentioning <think> and </think>.",
    ] {
        for delta in parser.push(chunk) {
            match delta {
                LocalStreamDelta::Text(s) => out.push_str(&s),
                LocalStreamDelta::Thinking(s) => {
                    panic!("unexpected Thinking delta when disabled: {s:?}")
                }
            }
        }
    }
    for delta in parser.finish() {
        match delta {
            LocalStreamDelta::Text(s) => out.push_str(&s),
            LocalStreamDelta::Thinking(s) => {
                panic!("unexpected Thinking delta on finish when disabled: {s:?}")
            }
        }
    }
    assert_eq!(out, "Cleaned text mentioning <think> and </think>.");

    // Unclosed leading <think> at EOF must not leak scratchpad when disabled.
    let mut unclosed = ThinkStreamParser::new(true);
    let mut leaked = Vec::new();
    leaked.extend(unclosed.push("<think>never closed"));
    leaked.extend(unclosed.finish());
    assert!(leaked.is_empty());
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
        max_thinking_tokens: None,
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

#[test]
fn wire_encoding_supports_builtin_local_for_prepare_wire_and_chat_paths() {
    let provider = ProviderConfig {
        connection_id: Some(maka_providers::builtin_local::CONNECTION_ID.into()),
        kind: ProviderKind::BuiltinLocal,
        adapter: Some(maka_providers::builtin_local::ADAPTER.into()),
        model: maka_providers::builtin_local::QWEN3_0_6B_MODEL_ID.into(),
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
    };

    let encoding = crate::WireEncoding::new(
        Language::default(),
        &provider,
        &json!({ "builtinLocal": { "disableThinking": true } }),
        &[],
    )
    .expect("WireEncoding::new must succeed for ProviderKind::BuiltinLocal");
    assert_eq!(encoding.format(), prompt::WireFormat::ChatCompletions);
    assert!(
        encoding
            .codec()
            .contains(maka_providers::builtin_local::NAME),
        "codec should encode builtin-local namespace: {}",
        encoding.codec()
    );
}

#[tokio::test]
async fn concurrent_cold_acquire_deduplicates_load_and_unload_prevents_stale_cache_reinsert() {
    let tmp = TempDirGuard::new("maka-local-singleflight");
    let model_id = maka_providers::builtin_local::QWEN3_0_6B_MODEL_ID;
    let rel = relative_gguf_path_for_model(model_id).expect("known builtin model");
    let gguf_path = tmp.path().join(rel);
    write_synthetic_qwen3_gguf(&gguf_path);

    // 1. Single-flight deduplication: two concurrent cold acquires load weights only ONCE.
    let runtime = LocalModelRuntime::with_root_ttl_and_delay(
        tmp.path(),
        Duration::from_secs(60),
        true,
        Duration::from_millis(60),
    );
    let (lease_a, lease_b) = tokio::join!(runtime.acquire(model_id), runtime.acquire(model_id));
    let lease_a = lease_a.expect("first concurrent acquire");
    let lease_b = lease_b.expect("second concurrent acquire");
    assert_eq!(
        runtime.load_count(),
        1,
        "concurrent cold acquires must share one single-flight load"
    );
    assert!(
        std::sync::Arc::ptr_eq(lease_a.model(), lease_b.model()),
        "both leases should share the same loaded model Arc"
    );
    drop(lease_a);
    drop(lease_b);

    // 2. Concurrent unload_model_and_wait during an in-flight cold load must wait
    //    for the load to finish and prevent stale weights from repopulating cache.
    runtime.unload_model_and_wait(model_id).await;
    assert_eq!(runtime.cached_model_count(), 0);

    let rt_load = runtime.clone();
    let load_task = tokio::spawn(async move { rt_load.acquire(model_id).await });
    tokio::time::sleep(Duration::from_millis(15)).await;

    // Two concurrent unloaders keep ref-counted barrier active until the load settles.
    let ((), ()) = tokio::join!(
        runtime.unload_model_and_wait(model_id),
        runtime.unload_model_and_wait(model_id),
    );

    let load_res = load_task.await.expect("load task join");
    assert!(
        load_res.is_err(),
        "in-flight load superseded by unload must fail rather than hand out stale weights"
    );
    assert_eq!(
        runtime.cached_model_count(),
        0,
        "stale load must never repopulate cache after unload"
    );

    // 3. Holding ModelMutationGuard across file delete/replace blocks concurrent acquire()
    //    until the guard is dropped, even across overlapping unload_model_and_wait calls.
    let mutation_guard = runtime.lock_model_for_mutation(model_id).await;
    assert!(
        runtime.acquire(model_id).await.is_err(),
        "acquire() must fail closed while ModelMutationGuard is held across disk mutation"
    );
    tokio::join!(
        runtime.unload_model_and_wait(model_id),
        runtime.unload_model_and_wait(model_id),
    );
    assert!(
        runtime.acquire(model_id).await.is_err(),
        "held ModelMutationGuard barrier must survive concurrent unloads"
    );
    drop(mutation_guard);
    let after = runtime
        .acquire(model_id)
        .await
        .expect("acquire must succeed once ModelMutationGuard drops");
    drop(after);
}

#[test]
fn repeat_penalty_applies_at_most_once_per_unique_token_and_context_budget_preserves_required_turns()
 {
    // Repeat penalty deduplication: token 0 appears 10x in recent_tokens.
    // With penalty 1.5, score 3.0 -> 3.0 / 1.5 = 2.0 (still beats token 1's 1.8).
    // If penalty were compounded 10x (1.5^10 = 57.7), token 0 would drop to 0.05 and lose!
    let logits = candle_core::Tensor::from_vec(vec![3.0f32, 1.8, 0.5], 3, &Device::Cpu).unwrap();
    let repeated = vec![0u32; 10];
    let picked = sample_greedy_with_penalty(&logits, &repeated, 1.5).unwrap();
    assert_eq!(
        picked, 0,
        "unique repeat penalty must not compound per occurrence"
    );

    // Turn-aware budgeting: drops oldest middle history turns first while preserving
    // leading system instructions, latest user turn, and assistant generation prefix intact.
    let budgeted = budget_chat_prompt_tokens(
        EncodedChatPrompt {
            system_tokens: vec![1, 2, 3, 4],
            history_turns: vec![vec![10, 11, 12], vec![20, 21, 22]],
            latest_user_turn: Some(vec![30, 31, 32]),
            generation_prefix: vec![90, 91],
        },
        12,
    )
    .expect("fits system + newest history turn + latest user + assistant prefix");
    assert_eq!(budgeted, vec![1, 2, 3, 4, 20, 21, 22, 30, 31, 32, 90, 91]);

    // Long system prompt + latest user turn + generation prefix exceeding max_tokens
    // MUST return an explicit context-limit error rather than silently dropping the user query.
    let err = budget_chat_prompt_tokens(
        EncodedChatPrompt {
            system_tokens: vec![1; 10],
            history_turns: vec![],
            latest_user_turn: Some(vec![30, 31, 32]),
            generation_prefix: vec![90, 91],
        },
        11,
    )
    .expect_err("required segments exceeding context limit must fail explicitly");
    assert!(
        err.contains("context limit"),
        "expected explicit context-limit error, got: {err}"
    );
}

#[test]
fn bounded_kv_cache_caps_capacity_within_context_length_for_long_prompts() {
    // 1. Long-context capacity calculation (36,864 prompt + 4,096 output within 40,960 context):
    //    initial capacity starts compact (+256) and hard ceiling never exceeds context_length (40,960).
    let long_cache = BoundedKvCache::new(2, 36_864, 4_096, 40_960);
    assert_eq!(long_cache.capacity(), 36_864 + 256);
    assert_eq!(long_cache.hard_max_seq_len(), 40_960);

    // 2. Real tensor append across growth boundaries: prompt_len=600, max_new_tokens=600,
    //    context_length=1000 -> hard cap = min(1200, 1000) = 1000 (never doubles to 1712!).
    let mut cache = BoundedKvCache::new(2, 600, 600, 1_000);
    assert_eq!(cache.hard_max_seq_len(), 1_000);
    assert_eq!(cache.capacity(), 856);

    let prefill =
        candle_core::Tensor::zeros((1, 1, 600, 2), candle_core::DType::F32, &Device::Cpu).unwrap();
    let (k, _) = cache.append(&prefill, &prefill).unwrap();
    assert_eq!(k.dims(), &[1, 1, 600, 2]);
    assert_eq!(cache.capacity(), 856);

    let step =
        candle_core::Tensor::zeros((1, 1, 1, 2), candle_core::DType::F32, &Device::Cpu).unwrap();
    for step_idx in 1..=400 {
        let (k, _) = cache.append(&step, &step).unwrap();
        assert_eq!(k.dims(), &[1, 1, 600 + step_idx, 2]);
        assert!(
            cache.capacity() <= 1_000,
            "KV cache capacity {} exceeded hard context cap 1000 at step {step_idx}",
            cache.capacity()
        );
    }
    assert_eq!(cache.capacity(), 1_000);

    // Appending past hard_max_seq_len fails closed rather than allocating past context_length.
    assert!(
        cache.append(&step, &step).is_err(),
        "append past hard context cap must fail closed"
    );
}

#[tokio::test]
async fn recipe_prompt_source_enforces_byte_budget_and_cancellation() {
    use maka_agent_facts::context::PreparedContextBreakdown;
    use maka_agent_facts::model::prompt_source::source::{
        ByteCursor, ByteSource, ChargedBuffer, ContentRecipe, MessageMetadata, MessageRecipe,
        MessageSource, NextRecipe, ReadSource, RecipeCursor, RecipeSource, SourceBudget,
        SourceBytes, SourceRead, TextEncoding, TextSource,
    };
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct VecRecipeSource<T>(Vec<T>);
    struct VecRecipeCursor<T>(std::collections::VecDeque<T>);
    impl<T: Send + 'static> RecipeCursor<T> for VecRecipeCursor<T> {
        fn next(&mut self) -> NextRecipe<'_, T> {
            let item = self.0.pop_front();
            Box::pin(async move { Ok(item) })
        }
    }
    impl<T: Clone + Send + Sync + 'static> RecipeSource<T> for VecRecipeSource<T> {
        fn len(&self) -> usize {
            self.0.len()
        }
        fn open(&self, start: usize) -> Box<dyn RecipeCursor<T>> {
            Box::new(VecRecipeCursor(self.0[start..].iter().cloned().collect()))
        }
    }
    impl MessageSource for VecRecipeSource<MessageRecipe> {
        fn open_metadata(&self, _start: usize) -> Box<dyn RecipeCursor<MessageMetadata>> {
            Box::new(VecRecipeCursor(std::collections::VecDeque::new()))
        }
    }

    // Streaming ByteSource that yields chunks of 'a' and tracks if read past the budget.
    struct RepeatingByteSource {
        total_bytes: usize,
        block_forever: bool,
        started: Arc<AtomicBool>,
    }
    struct RepeatingByteCursor {
        remaining: usize,
        block_forever: bool,
        started: Arc<AtomicBool>,
    }
    impl ByteCursor for RepeatingByteCursor {
        fn read_chunk(&mut self, mut buf: ChargedBuffer) -> ReadSource<'_> {
            self.started.store(true, Ordering::SeqCst);
            let block_forever = self.block_forever;
            let to_read = self.remaining.min(buf.as_mut().len());
            self.remaining = self.remaining.saturating_sub(to_read);
            let eof = self.remaining == 0;
            Box::pin(async move {
                if block_forever {
                    std::future::pending::<()>().await;
                }
                buf.as_mut()[..to_read].fill(b'a');
                Ok(SourceRead {
                    buffer: buf,
                    bytes_read: to_read,
                    eof,
                })
            })
        }
    }
    impl ByteSource for RepeatingByteSource {
        fn len(&self) -> Option<u64> {
            Some(self.total_bytes as u64)
        }
        fn open(&self, _budget: Arc<dyn SourceBudget>) -> Box<dyn ByteCursor> {
            Box::new(RepeatingByteCursor {
                remaining: self.total_bytes,
                block_forever: self.block_forever,
                started: Arc::clone(&self.started),
            })
        }
    }

    let make_recipe_prompt = |total_bytes: usize, block_forever: bool, started: Arc<AtomicBool>| {
        let byte_src: Arc<dyn ByteSource> = Arc::new(RepeatingByteSource {
            total_bytes,
            block_forever,
            started,
        });
        let text = TextSource::new(SourceBytes::Source(byte_src), TextEncoding::Utf8);
        let content: Arc<dyn RecipeSource<ContentRecipe>> =
            Arc::new(VecRecipeSource(vec![ContentRecipe::Text {
                text,
                provider_options: None,
            }]));
        let messages: Arc<dyn MessageSource> =
            Arc::new(VecRecipeSource(vec![MessageRecipe::User {
                is_pinned_memory: false,
                degradable_media: false,
                content,
                provider_options: None,
            }]));
        prompt::Prompt::from_recipes(
            messages,
            "test-recipe-budget",
            1,
            PreparedContextBreakdown::default(),
        )
    };

    // 1. Source exceeding configured byte budget fails closed instead of reading unbounded bytes.
    let p_over = make_recipe_prompt(64 * 1024, false, Arc::new(AtomicBool::new(false)));
    let budget_err = collect_chat_messages_with_budget(&p_over, 1024, &CancellationToken::new())
        .await
        .expect_err("source exceeding byte budget must fail closed");
    assert!(
        matches!(budget_err, ModelError::Adapter(ref msg) if msg.contains("budget")),
        "expected budget error, got: {budget_err:?}"
    );

    // 2. Cancellation during an active recipe ByteCursor::read_chunk returns Err(Cancelled) promptly.
    let started = Arc::new(AtomicBool::new(false));
    let p_hang = make_recipe_prompt(1024, true, Arc::clone(&started));
    let cancel = CancellationToken::new();
    let cancel_bg = cancel.clone();
    let started_bg = Arc::clone(&started);
    tokio::spawn(async move {
        while !started_bg.load(Ordering::SeqCst) {
            tokio::task::yield_now().await;
        }
        cancel_bg.cancel();
    });
    let cancel_res = tokio::time::timeout(
        Duration::from_secs(3),
        collect_chat_messages_with_budget(&p_hang, 4096, &cancel),
    )
    .await
    .expect("cancellation during recipe source read must not hang");
    assert!(
        matches!(cancel_res, Err(ModelError::Cancelled)),
        "expected Err(Cancelled), got: {cancel_res:?}"
    );
}

#[test]
fn bpe_encode_handles_16k_unspaced_cjk_in_nlogn_and_byte_fallback_without_double_encoding() {
    // Build a synthetic GGUF with full 256 GPT-2 byte tokens + CJK BPE merges.
    let (byte_to_char, _) = super::tokenizer::gpt2_byte_unicode_tables();
    let mut vocab: Vec<String> = (0..256).map(|b| byte_to_char[b].to_string()).collect();

    // Add merged pieces for UTF-8 bytes of "你" (E4 BD A0) and "好" (E5 A5 BD)
    let ni_01 = format!("{}{}", byte_to_char[0xE4], byte_to_char[0xBD]);
    let ni_full = format!("{ni_01}{}", byte_to_char[0xA0]);
    let hao_01 = format!("{}{}", byte_to_char[0xE5], byte_to_char[0xA5]);
    let hao_full = format!("{hao_01}{}", byte_to_char[0xBD]);
    let nihao = format!("{ni_full}{hao_full}");
    vocab.push(ni_01.clone());
    vocab.push(ni_full.clone());
    vocab.push(hao_01.clone());
    vocab.push(hao_full.clone());
    vocab.push(nihao);

    let merges = vec![
        format!("{} {}", byte_to_char[0xE4], byte_to_char[0xBD]),
        format!("{ni_01} {}", byte_to_char[0xA0]),
        format!("{} {}", byte_to_char[0xE5], byte_to_char[0xA5]),
        format!("{hao_01} {}", byte_to_char[0xBD]),
        format!("{ni_full} {hao_full}"),
    ];

    let mut metadata = std::collections::HashMap::new();
    metadata.insert(
        "tokenizer.ggml.tokens".to_owned(),
        candle_core::quantized::gguf_file::Value::Array(
            vocab
                .into_iter()
                .map(candle_core::quantized::gguf_file::Value::String)
                .collect(),
        ),
    );
    metadata.insert(
        "tokenizer.ggml.merges".to_owned(),
        candle_core::quantized::gguf_file::Value::Array(
            merges
                .into_iter()
                .map(candle_core::quantized::gguf_file::Value::String)
                .collect(),
        ),
    );
    let content = candle_core::quantized::gguf_file::Content {
        magic: candle_core::quantized::gguf_file::VersionedMagic::GgufV3,
        metadata,
        tensor_infos: std::collections::HashMap::new(),
        tensor_data_offset: 0,
    };

    let tok = GgufBpeTokenizer::from_gguf(&content).expect("build BPE tokenizer");

    // 1. Exact round-trip on multi-byte CJK + ASCII space (GPT-2 'Ġ')
    let sample = "你好 世界";
    let ids = tok.encode(sample);
    assert_eq!(tok.decode(&ids, true), sample);
    // "你好" merged into a single token (id 260)
    assert_eq!(ids[0], 260);

    // 2. Performance regression guard: 16,000 unspaced CJK characters (48,000 UTF-8 bytes)
    let long_cjk = "你好".repeat(8_000);
    let start = std::time::Instant::now();
    let long_ids = tok.encode(&long_cjk);
    let elapsed = start.elapsed();
    assert_eq!(long_ids.len(), 8_000);
    assert!(
        elapsed < Duration::from_secs(2),
        "16k unspaced CJK BPE encoding took too long: {elapsed:?}"
    );
}

#[test]
fn qwen2_pretokenizer_and_byte_unicode_bpe_match_golden_token_ids() {
    use super::tokenizer::split_qwen2_pretoken_chunks;

    // 1. Exact Qwen2 pre-tokenizer chunking invariants
    assert_eq!(split_qwen2_pretoken_chunks("\n\n"), vec!["\n\n"]);
    assert_eq!(split_qwen2_pretoken_chunks("\nhello"), vec!["\n", "hello"]);
    assert_eq!(
        split_qwen2_pretoken_chunks("    def foo():\n        return 1\n"),
        vec![
            "   ", " def", " foo", "():\n", "       ", " return", " ", "1", "\n"
        ]
    );
    assert_eq!(
        split_qwen2_pretoken_chunks("hello ! world"),
        vec!["hello", " !", " world"]
    );
    assert_eq!(
        split_qwen2_pretoken_chunks("don't won't I've we'll"),
        vec!["don", "'t", " won", "'t", " I", "'ve", " we", "'ll"]
    );
    assert_eq!(
        split_qwen2_pretoken_chunks("2026年12月31日"),
        vec!["2", "0", "2", "6", "年", "1", "2", "月", "3", "1", "日"]
    );
    assert_eq!(
        split_qwen2_pretoken_chunks("a\r\nb"),
        vec!["a", "\r\n", "b"]
    );
    assert_eq!(
        split_qwen2_pretoken_chunks("foo...\n\nbar"),
        vec!["foo", "...\n\n", "bar"]
    );

    // 2. Byte-unicode collision & golden merge tests (matching Qwen3 vocab layout)
    let (byte_to_char, _) = super::tokenizer::gpt2_byte_unicode_tables();
    let mut vocab: Vec<String> = (0u8..=255u8)
        .map(|b| byte_to_char[b as usize].to_string())
        .collect();
    let id_double_nl = vocab.len() as u32;
    vocab.push(format!(
        "{}{}",
        byte_to_char[b'\n' as usize], byte_to_char[b'\n' as usize]
    ));
    let id_e_acute = vocab.len() as u32;
    vocab.push(format!("{}{}", byte_to_char[0xC3], byte_to_char[0xA9]));
    let id_g_dot = vocab.len() as u32;
    vocab.push(format!("{}{}", byte_to_char[0xC4], byte_to_char[0xA0]));
    let id_c_dot = vocab.len() as u32;
    vocab.push(format!("{}{}", byte_to_char[0xC4], byte_to_char[0x8A]));
    let id_a_macron = vocab.len() as u32;
    vocab.push(format!("{}{}", byte_to_char[0xC4], byte_to_char[0x81]));
    let id_im_start = vocab.len() as u32;
    vocab.push("<|im_start|>".to_owned());
    let id_im_end = vocab.len() as u32;
    vocab.push("<|im_end|>".to_owned());
    let id_think_open = vocab.len() as u32;
    vocab.push("<think>".to_owned());
    let id_think_close = vocab.len() as u32;
    vocab.push("</think>".to_owned());

    let merges = vec![
        format!(
            "{} {}",
            byte_to_char[b'\n' as usize], byte_to_char[b'\n' as usize]
        ),
        format!("{} {}", byte_to_char[0xC3], byte_to_char[0xA9]),
        format!("{} {}", byte_to_char[0xC4], byte_to_char[0xA0]),
        format!("{} {}", byte_to_char[0xC4], byte_to_char[0x8A]),
        format!("{} {}", byte_to_char[0xC4], byte_to_char[0x81]),
    ];

    let mut metadata = std::collections::HashMap::new();
    metadata.insert(
        "tokenizer.ggml.tokens".to_owned(),
        candle_core::quantized::gguf_file::Value::Array(
            vocab
                .into_iter()
                .map(candle_core::quantized::gguf_file::Value::String)
                .collect(),
        ),
    );
    metadata.insert(
        "tokenizer.ggml.merges".to_owned(),
        candle_core::quantized::gguf_file::Value::Array(
            merges
                .into_iter()
                .map(candle_core::quantized::gguf_file::Value::String)
                .collect(),
        ),
    );
    let content = candle_core::quantized::gguf_file::Content {
        magic: candle_core::quantized::gguf_file::VersionedMagic::GgufV3,
        metadata,
        tensor_infos: std::collections::HashMap::new(),
        tensor_data_offset: 0,
    };
    let tok = GgufBpeTokenizer::from_gguf(&content).expect("build tokenizer");

    // Non-ASCII UTF-8 characters must map through GPT-2 byte-unicode first and never hit single-byte slots.
    assert_eq!(tok.encode("é"), vec![id_e_acute]);
    assert_ne!(tok.encode("é"), vec![0xE9]);
    assert_eq!(tok.decode(&[id_e_acute], true), "é");

    assert_eq!(tok.encode("Ġ"), vec![id_g_dot]);
    assert_ne!(tok.encode("Ġ"), vec![0x20]);
    assert_eq!(tok.decode(&[id_g_dot], true), "Ġ");

    assert_eq!(tok.encode("Ċ"), vec![id_c_dot]);
    assert_ne!(tok.encode("Ċ"), vec![0x0A]);
    assert_eq!(tok.decode(&[id_c_dot], true), "Ċ");

    assert_eq!(tok.encode("ā"), vec![id_a_macron]);
    assert_ne!(tok.encode("ā"), vec![0x01]);
    assert_eq!(tok.decode(&[id_a_macron], true), "ā");

    // Adjacent newlines collapse to the single ĊĊ token.
    assert_eq!(tok.encode("\n\n"), vec![id_double_nl]);

    // Qwen3 no-think suffix must match '<|im_start|>assistant\n<think>\n\n</think>\n\n'.
    let prompt_ids = tok.encode_chat_prompt(
        &[ChatMessage {
            role: "user",
            content: "hi".into(),
        }],
        true,
    );
    let expected_suffix = [id_think_open, id_double_nl, id_think_close, id_double_nl];
    assert!(
        prompt_ids.ends_with(&expected_suffix),
        "expected Qwen3 no-think suffix ending with two trailing newlines, got tail {:?}",
        &prompt_ids[prompt_ids.len().saturating_sub(8)..]
    );
    assert!(prompt_ids.contains(&id_im_start));
    assert!(prompt_ids.contains(&id_im_end));
}

#[tokio::test]
async fn streaming_cancel_with_full_bounded_channel_never_deadlocks_and_releases_lease() {
    let tmp = TempDirGuard::new("maka-local-cancel-deadlock");
    let model_id = maka_providers::builtin_local::QWEN3_0_6B_MODEL_ID;
    let rel = relative_gguf_path_for_model(model_id).expect("known builtin model");
    write_synthetic_qwen3_gguf(&tmp.path().join(rel));

    let runtime = LocalModelRuntime::with_root_and_ttl(tmp.path(), Duration::from_secs(60), true);
    let executor = ModelExecutor::new(Duration::from_secs(10))
        .expect("executor")
        .with_local_runtime(runtime.clone());

    let request = ModelRequest {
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
        max_output_tokens: Some(256), // far larger than bounded channel capacity (32)
    };

    let cancel = CancellationToken::new();
    let mut stream = executor
        .stream(request, cancel.clone())
        .await
        .expect("open builtin local stream");

    // Read the first event, then pause long enough for the fast synthetic worker
    // to fill the 32-item bounded channel and block inside tx.blocking_send.
    let _first = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("first event should not hang");
    tokio::time::sleep(Duration::from_millis(80)).await;

    // Cancel while channel is full and drain stream; drop(rx) before gen_handle.await
    // must unblock the worker immediately instead of deadlocking.
    cancel.cancel();
    let drained = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(item) = stream.next().await {
            if matches!(item, Err(ModelError::Cancelled)) {
                break;
            }
        }
    })
    .await;
    assert!(
        drained.is_ok(),
        "stream cancellation deadlocked while bounded channel was full"
    );

    // Drop stream and confirm unload_model_and_wait finishes immediately (ActiveModelLease released).
    drop(stream);
    let unloaded = tokio::time::timeout(
        Duration::from_secs(5),
        runtime.unload_model_and_wait(model_id),
    )
    .await;
    assert!(
        unloaded.is_ok(),
        "unload_model_and_wait hung because ActiveModelLease remained pinned after cancel"
    );
}

#[test]
fn grouped_gqa_attention_matches_reference_repeat_kv_for_prefill_and_decode() {
    use super::qwen3_gguf::{BoundedKvCache, create_causal_mask, grouped_gqa_attention};

    fn ref_attention(
        q: &Tensor,
        k: &Tensor,
        v: &Tensor,
        num_q_heads: usize,
        num_kv_heads: usize,
        head_dim: usize,
        mask: Option<&Tensor>,
    ) -> Tensor {
        let n_rep = num_q_heads / num_kv_heads;
        let repeat = |x: &Tensor| -> Tensor {
            if n_rep == 1 {
                return x.contiguous().unwrap();
            }
            let (b, kv_h, s, d) = x.dims4().unwrap();
            x.unsqueeze(2)
                .unwrap()
                .expand((b, kv_h, n_rep, s, d))
                .unwrap()
                .contiguous()
                .unwrap()
                .reshape((b, kv_h * n_rep, s, d))
                .unwrap()
        };
        let kr = repeat(k);
        let vr = repeat(v);
        let scale = 1.0 / (head_dim as f64).sqrt();
        let mut scores = (q.matmul(&kr.transpose(2, 3).unwrap()).unwrap() * scale).unwrap();
        if let Some(m) = mask {
            scores = scores.broadcast_add(m).unwrap();
        }
        let probs = candle_nn::ops::softmax_last_dim(&scores).unwrap();
        probs.matmul(&vr).unwrap()
    }

    let mut devices = vec![("cpu", Device::Cpu)];
    let (pref_dev, pref_mode) = super::select_device();
    if pref_mode == LocalAccelerationMode::MetalGpu {
        devices.push(("metal", pref_dev));
    }

    for (dev_name, device) in devices {
        // Test MHA (n_rep=1), Qwen3-0.6B/1.7B GQA (n_rep=2), and Qwen3-4B GQA (n_rep=4)
        for &(num_q_heads, num_kv_heads) in &[(4usize, 4usize), (8, 4), (16, 4)] {
            let head_dim = 8usize;
            let prefill_len = 5usize;
            let mut kv = BoundedKvCache::new(2, prefill_len, 8, 64);

            let make_vals = |n: usize, seed: usize| -> Vec<f32> {
                (0..n)
                    .map(|i| (((i * 37 + seed * 13) % 97) as f32 - 48.0) * 0.02)
                    .collect()
            };

            let q_pre = Tensor::from_vec(
                make_vals(num_q_heads * prefill_len * head_dim, 1),
                (1, num_q_heads, prefill_len, head_dim),
                &device,
            )
            .unwrap();
            let k_pre = Tensor::from_vec(
                make_vals(num_kv_heads * prefill_len * head_dim, 2),
                (1, num_kv_heads, prefill_len, head_dim),
                &device,
            )
            .unwrap();
            let v_pre = Tensor::from_vec(
                make_vals(num_kv_heads * prefill_len * head_dim, 3),
                (1, num_kv_heads, prefill_len, head_dim),
                &device,
            )
            .unwrap();

            let (k_cached, v_cached) = kv.append(&k_pre, &v_pre).unwrap();
            let mut mask_vals = vec![0.0f32; prefill_len * prefill_len];
            for r in 0..prefill_len {
                for c in (r + 1)..prefill_len {
                    mask_vals[r * prefill_len + c] = f32::NEG_INFINITY;
                }
            }
            let mask =
                Tensor::from_vec(mask_vals, (1, 1, prefill_len, prefill_len), &device).unwrap();

            let actual_pre = grouped_gqa_attention(
                &q_pre,
                &k_cached,
                &v_cached,
                num_q_heads,
                num_kv_heads,
                head_dim,
                Some(&mask),
            )
            .unwrap();
            let expected_pre = ref_attention(
                &q_pre,
                &k_cached,
                &v_cached,
                num_q_heads,
                num_kv_heads,
                head_dim,
                Some(&mask),
            );
            let diff_pre: f32 = (&actual_pre - &expected_pre)
                .unwrap()
                .abs()
                .unwrap()
                .flatten_all()
                .unwrap()
                .to_vec1::<f32>()
                .unwrap()
                .into_iter()
                .fold(0.0f32, f32::max);
            assert!(
                diff_pre < 1e-5,
                "[{dev_name}] prefill GQA mismatch (q={num_q_heads}, kv={num_kv_heads}): max_diff={diff_pre}"
            );

            // Decode step (seq_len = 1 against narrowed multi-slot BoundedKvCache)
            let q_dec = Tensor::from_vec(
                make_vals(num_q_heads * head_dim, 4),
                (1, num_q_heads, 1, head_dim),
                &device,
            )
            .unwrap();
            let k_dec = Tensor::from_vec(
                make_vals(num_kv_heads * head_dim, 5),
                (1, num_kv_heads, 1, head_dim),
                &device,
            )
            .unwrap();
            let v_dec = Tensor::from_vec(
                make_vals(num_kv_heads * head_dim, 6),
                (1, num_kv_heads, 1, head_dim),
                &device,
            )
            .unwrap();
            let (k_all, v_all) = kv.append(&k_dec, &v_dec).unwrap();

            let actual_dec = grouped_gqa_attention(
                &q_dec,
                &k_all,
                &v_all,
                num_q_heads,
                num_kv_heads,
                head_dim,
                None,
            )
            .unwrap();
            let expected_dec = ref_attention(
                &q_dec,
                &k_all,
                &v_all,
                num_q_heads,
                num_kv_heads,
                head_dim,
                None,
            );
            let diff_dec: f32 = (&actual_dec - &expected_dec)
                .unwrap()
                .abs()
                .unwrap()
                .flatten_all()
                .unwrap()
                .to_vec1::<f32>()
                .unwrap()
                .into_iter()
                .fold(0.0f32, f32::max);
            assert!(
                diff_dec < 1e-5,
                "[{dev_name}] decode GQA mismatch (q={num_q_heads}, kv={num_kv_heads}): max_diff={diff_dec}"
            );

            // Chunked-prefill step (offset > 0 && seq_len > 1 using production create_causal_mask)
            let chunk_len = 3usize;
            let chunk_offset = prefill_len + 1;
            let q_chunk = Tensor::from_vec(
                make_vals(num_q_heads * chunk_len * head_dim, 7),
                (1, num_q_heads, chunk_len, head_dim),
                &device,
            )
            .unwrap();
            let k_chunk = Tensor::from_vec(
                make_vals(num_kv_heads * chunk_len * head_dim, 8),
                (1, num_kv_heads, chunk_len, head_dim),
                &device,
            )
            .unwrap();
            let v_chunk = Tensor::from_vec(
                make_vals(num_kv_heads * chunk_len * head_dim, 9),
                (1, num_kv_heads, chunk_len, head_dim),
                &device,
            )
            .unwrap();
            let (k_chunk_all, v_chunk_all) = kv.append(&k_chunk, &v_chunk).unwrap();
            let chunk_mask = create_causal_mask(chunk_len, chunk_offset, &device).unwrap();

            let actual_chunk = grouped_gqa_attention(
                &q_chunk,
                &k_chunk_all,
                &v_chunk_all,
                num_q_heads,
                num_kv_heads,
                head_dim,
                Some(&chunk_mask),
            )
            .unwrap();
            let expected_chunk = ref_attention(
                &q_chunk,
                &k_chunk_all,
                &v_chunk_all,
                num_q_heads,
                num_kv_heads,
                head_dim,
                Some(&chunk_mask),
            );
            let diff_chunk: f32 = (&actual_chunk - &expected_chunk)
                .unwrap()
                .abs()
                .unwrap()
                .flatten_all()
                .unwrap()
                .to_vec1::<f32>()
                .unwrap()
                .into_iter()
                .fold(0.0f32, f32::max);
            assert!(
                diff_chunk < 1e-5,
                "[{dev_name}] chunked-prefill GQA mismatch (q={num_q_heads}, kv={num_kv_heads}, offset={chunk_offset}, seq_len={chunk_len}): max_diff={diff_chunk}"
            );
        }
    }
}

#[tokio::test]
async fn switching_models_evicts_inactive_cached_model_while_preserving_active_lease() {
    let dir = TempDirGuard::new("maka-local-switch");
    for model_id in [
        maka_providers::builtin_local::QWEN3_0_6B_MODEL_ID,
        maka_providers::builtin_local::QWEN3_1_7B_MODEL_ID,
        maka_providers::builtin_local::QWEN3_4B_MODEL_ID,
    ] {
        let rel = super::relative_gguf_path_for_model(model_id).expect("known built-in model");
        let gguf_path = dir.path().join(rel);
        std::fs::create_dir_all(gguf_path.parent().unwrap()).expect("mkdir");
        write_synthetic_qwen3_gguf(&gguf_path);
    }

    let runtime = LocalModelRuntime::with_root_and_ttl(dir.path(), Duration::from_secs(300), true);

    // 1. Load 0.6B and release lease -> remains cached as the single resident model.
    let lease_06b = runtime
        .acquire(maka_providers::builtin_local::QWEN3_0_6B_MODEL_ID)
        .await
        .expect("acquire 0.6b");
    assert_eq!(runtime.cached_model_count(), 1);
    drop(lease_06b);
    assert_eq!(runtime.cached_model_count(), 1);

    // 2. Switch to 1.7B -> inactive 0.6B is evicted immediately so only 1 model is resident.
    let lease_17b = runtime
        .acquire(maka_providers::builtin_local::QWEN3_1_7B_MODEL_ID)
        .await
        .expect("acquire 1.7b");
    assert_eq!(
        runtime.cached_model_count(),
        1,
        "switching to 1.7B must evict inactive 0.6B immediately"
    );

    // 3. While 1.7B STILL holds an active lease, acquire 4B -> 1.7B stays resident until idle.
    let lease_4b = runtime
        .acquire(maka_providers::builtin_local::QWEN3_4B_MODEL_ID)
        .await
        .expect("acquire 4b");
    assert_eq!(
        runtime.cached_model_count(),
        2,
        "actively leased 1.7B must not be evicted mid-inference"
    );

    // 4. Release 1.7B, then re-acquire 4B (cache hit) -> now-inactive 1.7B is evicted.
    drop(lease_17b);
    let lease_4b_hit = runtime
        .acquire(maka_providers::builtin_local::QWEN3_4B_MODEL_ID)
        .await
        .expect("cache hit 4b");
    assert_eq!(
        runtime.cached_model_count(),
        1,
        "cache hit on 4B must evict inactive 1.7B"
    );
    drop(lease_4b_hit);
    drop(lease_4b);
}

#[tokio::test]
async fn waiter_acquire_evicts_inactive_other_cached_model() {
    let dir = TempDirGuard::new("maka-local-waiter-evict");
    let model_a = maka_providers::builtin_local::QWEN3_0_6B_MODEL_ID;
    let model_b = maka_providers::builtin_local::QWEN3_1_7B_MODEL_ID;
    for model_id in [model_a, model_b] {
        let rel = super::relative_gguf_path_for_model(model_id).expect("known built-in model");
        let gguf_path = dir.path().join(rel);
        std::fs::create_dir_all(gguf_path.parent().unwrap()).expect("mkdir");
        write_synthetic_qwen3_gguf(&gguf_path);
    }

    let runtime = LocalModelRuntime::with_root_and_ttl(dir.path(), Duration::from_secs(300), true);

    // 1. Load model A and drop its lease so A stays cached as an inactive resident model.
    let lease_a = runtime.acquire(model_a).await.expect("acquire model A");
    let loaded_a = Arc::clone(lease_a.model());
    drop(lease_a);
    assert_eq!(runtime.cached_model_count(), 1);

    // 2. Register an in-flight load for model B so the next acquire(B) enters AcquireAction::Wait.
    let path_b = runtime.resolve_model_path(model_b).expect("resolve B");
    let stamp_b = super::FileStamp::from_path(&path_b).expect("stamp B");
    let flight = Arc::new(super::InFlightLoad::new(path_b.clone(), stamp_b.clone(), 0));
    {
        let mut state = runtime.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .in_flight_loads
            .insert(model_b.to_owned(), Arc::clone(&flight));
    }

    let rt_waiter = Arc::clone(&runtime);
    let waiter = tokio::spawn(async move { rt_waiter.acquire(model_b).await });
    tokio::task::yield_now().await;
    tokio::time::sleep(Duration::from_millis(20)).await;

    // 3. Simulate leader completing model B into cache (leaving inactive A still in cache),
    //    then wake the AcquireAction::Wait task and verify it evicts inactive A immediately.
    {
        let mut state = runtime.state.lock().unwrap_or_else(|e| e.into_inner());
        state.in_flight_loads.remove(model_b);
        state.cached.insert(
            model_b.to_owned(),
            super::CachedModel {
                path: path_b,
                stamp: stamp_b,
                model: Arc::clone(&loaded_a),
                last_used: std::time::Instant::now(),
            },
        );
        assert_eq!(
            state.cached.len(),
            2,
            "both inactive A and newly inserted B are cached before waiter wakes"
        );
    }
    flight.finish(Ok(loaded_a));

    let lease_b = waiter
        .await
        .expect("waiter join")
        .expect("waiter acquire B");
    assert_eq!(
        runtime.cached_model_count(),
        1,
        "AcquireAction::Wait must evict inactive model A upon acquiring B"
    );
    drop(lease_b);
}

#[tokio::test]
async fn cold_load_evicts_and_drops_previous_model_before_loading_new_model_and_sweeps_post_load() {
    let dir = TempDirGuard::new("maka-local-preload-evict");
    let model_a = maka_providers::builtin_local::QWEN3_1_7B_MODEL_ID;
    let model_b = maka_providers::builtin_local::QWEN3_4B_MODEL_ID;
    for model_id in [model_a, model_b] {
        let rel = super::relative_gguf_path_for_model(model_id).expect("known built-in model");
        let gguf_path = dir.path().join(rel);
        std::fs::create_dir_all(gguf_path.parent().unwrap()).expect("mkdir");
        write_synthetic_qwen3_gguf(&gguf_path);
    }

    let runtime = LocalModelRuntime::with_root_ttl_and_delay(
        dir.path(),
        Duration::from_secs(300),
        true,
        Duration::from_millis(120),
    );

    // 1. Pre-load eviction: load A, release its lease so only the cache owns it.
    let lease_a = runtime.acquire(model_a).await.expect("acquire A");
    let weak_a = Arc::downgrade(lease_a.model());
    drop(lease_a);
    assert_eq!(runtime.cached_model_count(), 1);
    assert!(weak_a.upgrade().is_some());

    // Start cold-loading B; before B's load_delay finishes, A must ALREADY be removed
    // from the cache and dropped inside spawn_blocking (freeing VRAM before load_from_gguf).
    let rt_b = Arc::clone(&runtime);
    let load_b = tokio::spawn(async move { rt_b.acquire(model_b).await });
    tokio::time::sleep(Duration::from_millis(45)).await;
    assert_eq!(
        runtime.cached_model_count(),
        0,
        "inactive model A must be removed from cache before B finishes loading"
    );
    assert!(
        weak_a.upgrade().is_none(),
        "inactive model A weights must be dropped before B loads"
    );
    let lease_b = load_b.await.expect("join B").expect("acquire B");
    assert_eq!(runtime.cached_model_count(), 1);

    // 2. Post-load sweep: keep B actively leased while A starts cold-loading, then drop
    //    B's lease mid-load; post-load sweep must evict & drop B outside the lock.
    let weak_b = Arc::downgrade(lease_b.model());
    let rt_a = Arc::clone(&runtime);
    let load_a = tokio::spawn(async move { rt_a.acquire(model_a).await });
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(
        runtime.cached_model_count(),
        1,
        "actively leased model B must remain cached while A starts loading"
    );
    drop(lease_b);
    let lease_a2 = load_a.await.expect("join A2").expect("acquire A2");
    assert_eq!(
        runtime.cached_model_count(),
        1,
        "post-load sweep must evict B once its lease ended mid-load"
    );
    // Allow spawn_blocking off-executor drop of B to settle.
    for _ in 0..20 {
        if weak_b.upgrade().is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        weak_b.upgrade().is_none(),
        "post-load evicted model B must be dropped off-executor"
    );
    drop(lease_a2);
}

#[test]
#[ignore = "Requires locally downloaded Qwen3 GGUF weight set via MAKA_LOCAL_BENCH_GGUF"]
fn real_qwen3_gguf_golden_tokenizer_and_metal_cpu_benchmark() {
    let path = std::env::var("MAKA_LOCAL_BENCH_GGUF")
        .expect("set MAKA_LOCAL_BENCH_GGUF to a downloaded Qwen3 GGUF weight path");
    let gguf_path = Path::new(&path);
    assert!(gguf_path.exists(), "GGUF path does not exist: {path}");

    let run_backend = |label: &str, device: Device, mode: LocalAccelerationMode| {
        let t_load = std::time::Instant::now();
        let model = LoadedQwen3Model::load_from_gguf(gguf_path, device, mode)
            .unwrap_or_else(|e| panic!("load on {label} failed: {e}"));
        let load_ms = t_load.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(model.config.context_length, 40_960);

        // Golden token-ID verification against reference Qwen2/Qwen3 tokenizer on real 151,936 vocab
        let golden_cases: &[(&str, &[u32])] = &[
            ("é", &[963]),
            ("café", &[924, 58858]),
            ("Ġ", &[144242]),
            ("Ċ", &[148848]),
            ("ā", &[30657]),
            ("\n\n", &[271]),
            ("\nhello", &[198, 14990]),
            (
                "    def foo():\n        return 1\n",
                &[262, 707, 15229, 3932, 286, 470, 220, 16, 198],
            ),
            ("hello ! world", &[14990, 753, 1879]),
            (
                "don't won't I've we'll",
                &[15007, 944, 2765, 944, 358, 3003, 582, 3278],
            ),
            (
                "2026年12月31日",
                &[17, 15, 17, 21, 7948, 16, 17, 9754, 18, 16, 8903],
            ),
            (
                "今天天气不错，我们来测试一下本地模型！",
                &[
                    100644, 104307, 100832, 3837, 97639, 36407, 81705, 100158, 104603, 104949, 6313,
                ],
            ),
            ("a\r\nb", &[64, 319, 65]),
            ("foo...\n\nbar", &[7975, 2146, 2257]),
        ];
        for &(input, expected) in golden_cases {
            let actual = model.tokenizer.encode(input);
            assert_eq!(
                actual.as_slice(),
                expected,
                "[{label}] golden token-ID mismatch for {input:?}"
            );
            assert_eq!(
                model.tokenizer.decode(&actual, true),
                input,
                "[{label}] decode round-trip mismatch for {input:?}"
            );
        }

        let prompts: &[(&str, Vec<ChatMessage>)] = &[
            (
                "zh_dictation_polish",
                vec![
                    ChatMessage {
                        role: "system",
                        content: "你是语音听写润色助手。请修正口语停顿、错别字和标点，保持原意不变，只输出润色后的文本。".into(),
                    },
                    ChatMessage {
                        role: "user",
                        content: "呃那个今天下午三点咱们开个会啊主要讨论一下那个本地模型接入的进度然后把性能数据也整理一下".into(),
                    },
                ],
            ),
            (
                "en_dictation_polish",
                vec![
                    ChatMessage {
                        role: "system",
                        content: "You are a voice dictation polisher. Fix filler words, grammar, and punctuation while preserving meaning. Output only the polished text.".into(),
                    },
                    ChatMessage {
                        role: "user",
                        content: "um so like lets ship the local model pull request tomorrow morning after all the benchmarks pass okay".into(),
                    },
                ],
            ),
            (
                "dictation_polish_with_dictionary",
                vec![
                    ChatMessage {
                        role: "system",
                        content: "You are a speech-to-text transcript post-processor. Your ONLY job is to clean up raw dictated text wrapped inside <transcript>...</transcript>. Remove spoken filler words, resolve self-corrections, apply preferred spellings, add natural punctuation, and output ONLY the cleaned transcript text with no XML tags or commentary.

Preferred custom dictionary spellings:
- Maka
- Qwen3-ASR
- AppKit
- TypeScript".into(),
                    },
                    ChatMessage {
                        role: "user",
                        content: "<transcript>呃那个我们今天把 maka 的本地 qwen3 asr 和 appkit 截图还有 typescript 检查都跑通一下嗯不对应该是全部门禁都验证完再提交</transcript>".into(),
                    },
                ],
            ),
            (
                "general_qa",
                vec![
                    ChatMessage {
                        role: "system",
                        content: "Answer concisely in 1-2 sentences.".into(),
                    },
                    ChatMessage {
                        role: "user",
                        content: "Why is an incremental KV cache faster than concatenating tensors every token?".into(),
                    },
                ],
            ),
        ];

        println!("=== Backend: {label} (load={load_ms:.1} ms, accel={mode:?}) ===");
        let opts = GenerationOptions {
            max_new_tokens: 96,
            disable_thinking: true,
            max_thinking_tokens: None,
            repeat_penalty: 1.08,
            repeat_last_n: 64,
        };
        for (name, msgs) in prompts {
            let t0 = std::time::Instant::now();
            let mut ttft_ms: Option<f64> = None;
            let mut output = String::new();
            let summary = model
                .generate_chat_stream(msgs, &opts, &CancellationToken::new(), |delta| {
                    if ttft_ms.is_none() && !delta.is_empty() {
                        ttft_ms = Some(t0.elapsed().as_secs_f64() * 1000.0);
                    }
                    output.push_str(delta);
                    Ok(())
                })
                .unwrap_or_else(|e| panic!("[{label}/{name}] generation failed: {e}"));
            let total_s = t0.elapsed().as_secs_f64();
            let tok_s = if total_s > 0.0 {
                summary.output_tokens as f64 / total_s
            } else {
                0.0
            };
            println!(
                "  [{name}] in={} out={} stop={:?} ttft={:.1}ms total={:.2}s speed={:.1} tok/s\n    output: {}",
                summary.input_tokens,
                summary.output_tokens,
                summary.stop_reason,
                ttft_ms.unwrap_or(-1.0),
                total_s,
                tok_s,
                output.replace('\n', "\\n"),
            );
            assert!(
                !output.trim().is_empty(),
                "[{label}/{name}] expected non-empty generated text"
            );
            assert!(
                !output.contains("<think>") && !output.contains("</think>"),
                "[{label}/{name}] leaked think tags: {output:?}"
            );
        }
    };

    // 1. Metal GPU (preferred on Apple Silicon)
    let (pref_dev, pref_mode) = super::select_device();
    run_backend("Metal/Preferred", pref_dev, pref_mode);

    // 2. CPU fallback
    run_backend("CPU", Device::Cpu, LocalAccelerationMode::Cpu);
}

/// Write a tiny valid GGUF v3 Qwen3 fixture with rich position-sensitive
/// non-uniform weights so any prefix KV cache offset, truncation, RoPE, or
/// causal-mask error immediately diverges from cold prefill.
fn write_position_sensitive_qwen3_gguf(path: &Path) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create gguf parent");
    }

    const HIDDEN: usize = 8;
    const FFN: usize = 16;
    const Q_HEADS: usize = 2;
    const KV_HEADS: usize = 1;
    const HEAD_DIM: usize = 4;
    const VOCAB: usize = 16;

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
    let token_types: [u32; VOCAB] = [1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 3, 3, 3, 3, 3];

    let mut hdr = Vec::new();
    let push_str = |buf: &mut Vec<u8>, s: &str| {
        buf.extend_from_slice(&(s.len() as u64).to_le_bytes());
        buf.extend_from_slice(s.as_bytes());
    };
    let push_kv_str = |buf: &mut Vec<u8>, k: &str, v: &str| {
        push_str(buf, k);
        buf.extend_from_slice(&8u32.to_le_bytes());
        push_str(buf, v);
    };
    let push_kv_u32 = |buf: &mut Vec<u8>, k: &str, v: u32| {
        push_str(buf, k);
        buf.extend_from_slice(&4u32.to_le_bytes());
        buf.extend_from_slice(&v.to_le_bytes());
    };
    let push_kv_f32 = |buf: &mut Vec<u8>, k: &str, v: f32| {
        push_str(buf, k);
        buf.extend_from_slice(&6u32.to_le_bytes());
        buf.extend_from_slice(&v.to_le_bytes());
    };

    let mut tensors: Vec<(&str, Vec<u64>, Vec<f32>)> = Vec::new();
    let mut emb = vec![0.0f32; VOCAB * HIDDEN];
    for r in 0..VOCAB {
        for c in 0..HIDDEN {
            let phase = (r as f32 + 1.0) * 0.41 + (c as f32 + 1.0) * 0.73;
            emb[r * HIDDEN + c] = phase.sin() * 0.75 + (phase * 0.5).cos() * 0.25;
        }
    }
    tensors.push(("token_embd.weight", vec![HIDDEN as u64, VOCAB as u64], emb));
    tensors.push(("output_norm.weight", vec![HIDDEN as u64], vec![1.0; HIDDEN]));

    // Strongly suppress special tokens (11..16) so greedy decode selects among visible tokens 0..11
    // based on the true attention-dependent hidden state.
    let mut out_w = vec![0.0f32; VOCAB * HIDDEN];
    for r in 0..VOCAB {
        for c in 0..HIDDEN {
            if r >= 11 {
                out_w[r * HIDDEN + c] = -5.0;
            } else {
                let phase = (r as f32 + 1.0) * 0.57 - (c as f32 + 1.0) * 0.31;
                out_w[r * HIDDEN + c] = phase.cos() * 1.4;
            }
        }
    }
    tensors.push(("output.weight", vec![HIDDEN as u64, VOCAB as u64], out_w));

    let fill_wave = |len: usize, seed: f32| -> Vec<f32> {
        (0..len)
            .map(|i| ((i as f32 + 1.0) * seed).sin() * 0.25)
            .collect()
    };

    tensors.push((
        "blk.0.attn_norm.weight",
        vec![HIDDEN as u64],
        vec![1.0; HIDDEN],
    ));
    tensors.push((
        "blk.0.attn_q.weight",
        vec![HIDDEN as u64, (Q_HEADS * HEAD_DIM) as u64],
        fill_wave(HIDDEN * Q_HEADS * HEAD_DIM, 0.37),
    ));
    tensors.push((
        "blk.0.attn_k.weight",
        vec![HIDDEN as u64, (KV_HEADS * HEAD_DIM) as u64],
        fill_wave(HIDDEN * KV_HEADS * HEAD_DIM, 0.53),
    ));
    tensors.push((
        "blk.0.attn_v.weight",
        vec![HIDDEN as u64, (KV_HEADS * HEAD_DIM) as u64],
        fill_wave(HIDDEN * KV_HEADS * HEAD_DIM, 0.71),
    ));
    tensors.push((
        "blk.0.attn_output.weight",
        vec![(Q_HEADS * HEAD_DIM) as u64, HIDDEN as u64],
        fill_wave(Q_HEADS * HEAD_DIM * HIDDEN, 0.29),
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
        fill_wave(HIDDEN * FFN, 0.19),
    ));
    tensors.push((
        "blk.0.ffn_up.weight",
        vec![HIDDEN as u64, FFN as u64],
        fill_wave(HIDDEN * FFN, 0.23),
    ));
    tensors.push((
        "blk.0.ffn_down.weight",
        vec![FFN as u64, HIDDEN as u64],
        fill_wave(FFN * HIDDEN, 0.43),
    ));

    hdr.extend_from_slice(b"GGUF");
    hdr.extend_from_slice(&3u32.to_le_bytes());
    hdr.extend_from_slice(&(tensors.len() as u64).to_le_bytes());
    hdr.extend_from_slice(&14u64.to_le_bytes());

    push_kv_str(&mut hdr, "general.architecture", "qwen3");
    push_kv_u32(&mut hdr, "qwen3.block_count", 1);
    push_kv_u32(&mut hdr, "qwen3.embedding_length", HIDDEN as u32);
    push_kv_u32(&mut hdr, "qwen3.attention.head_count", Q_HEADS as u32);
    push_kv_u32(&mut hdr, "qwen3.attention.head_count_kv", KV_HEADS as u32);
    push_kv_u32(&mut hdr, "qwen3.attention.key_length", HEAD_DIM as u32);
    push_kv_u32(&mut hdr, "qwen3.context_length", 128);
    push_kv_f32(&mut hdr, "qwen3.rope.freq_base", 10_000.0);
    push_kv_f32(&mut hdr, "qwen3.attention.layer_norm_rms_epsilon", 1e-6);
    push_kv_u32(&mut hdr, "tokenizer.ggml.eos_token_id", 11);

    push_str(&mut hdr, "tokenizer.ggml.tokens");
    hdr.extend_from_slice(&9u32.to_le_bytes());
    hdr.extend_from_slice(&8u32.to_le_bytes());
    hdr.extend_from_slice(&(VOCAB as u64).to_le_bytes());
    for tok in vocab {
        push_str(&mut hdr, tok);
    }

    push_str(&mut hdr, "tokenizer.ggml.token_type");
    hdr.extend_from_slice(&9u32.to_le_bytes());
    hdr.extend_from_slice(&4u32.to_le_bytes());
    hdr.extend_from_slice(&(VOCAB as u64).to_le_bytes());
    for ty in token_types {
        hdr.extend_from_slice(&ty.to_le_bytes());
    }

    push_str(&mut hdr, "tokenizer.ggml.merges");
    hdr.extend_from_slice(&9u32.to_le_bytes());
    hdr.extend_from_slice(&8u32.to_le_bytes());
    hdr.extend_from_slice(&0u64.to_le_bytes());

    push_kv_str(&mut hdr, "tokenizer.ggml.model", "gpt2");

    let mut data = Vec::new();
    let mut offsets = Vec::with_capacity(tensors.len());
    for (_, _, values) in &tensors {
        let align = 32usize;
        let rem = data.len() % align;
        if rem != 0 {
            data.resize(data.len() + (align - rem), 0);
        }
        offsets.push(data.len() as u64);
        for v in values {
            data.extend_from_slice(&v.to_le_bytes());
        }
    }

    for ((name, dims, _), offset) in tensors.iter().zip(offsets.iter()) {
        push_str(&mut hdr, name);
        hdr.extend_from_slice(&(dims.len() as u32).to_le_bytes());
        for d in dims {
            hdr.extend_from_slice(&d.to_le_bytes());
        }
        hdr.extend_from_slice(&0u32.to_le_bytes());
        hdr.extend_from_slice(&offset.to_le_bytes());
    }

    let align = 32usize;
    let rem = hdr.len() % align;
    if rem != 0 {
        hdr.resize(hdr.len() + (align - rem), 0);
    }
    hdr.extend_from_slice(&data);
    fs::write(path, hdr).expect("write position-sensitive synthetic gguf");
}

/// Write a deterministic GGUF v3 Qwen3 fixture whose control-typed `<think>`
/// and `</think>` tokens (`token_type = 3`) follow an exact Markov transition:
/// - `"Ċ"` (3) -> `<think>` (14)
/// - `<think>` (14) -> `"hello"` (0)
/// - `"hello"` (0) -> `</think>` (15) (or loops on `"hello"` when `loop_think == true`)
/// - `</think>` (15) -> `"ok"` (10)
/// - `"ok"` (10) -> `<|endoftext|>` (11, EOS)
///
/// Zero attention/FFN output projections keep residual state exact so each
/// step's greedy argmax follows the transition table deterministically.
fn write_thinking_state_machine_qwen3_gguf(path: &Path, loop_think: bool) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create gguf parent");
    }

    const HIDDEN: usize = 8;
    const FFN: usize = 16;
    const Q_HEADS: usize = 2;
    const KV_HEADS: usize = 1;
    const HEAD_DIM: usize = 4;
    const VOCAB: usize = 16;

    let vocab: [&str; VOCAB] = [
        "hello",
        "Ġworld",
        "!",
        "Ċ",
        "ĊĊ",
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
    // Mark <think> (14) and </think> (15) as CONTROL (3), matching real Qwen3 GGUF behavior.
    let token_types: [u32; VOCAB] = [1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 3, 3, 3, 3, 3];

    let mut hdr = Vec::new();
    let push_str = |buf: &mut Vec<u8>, s: &str| {
        buf.extend_from_slice(&(s.len() as u64).to_le_bytes());
        buf.extend_from_slice(s.as_bytes());
    };
    let push_kv_str = |buf: &mut Vec<u8>, k: &str, v: &str| {
        push_str(buf, k);
        buf.extend_from_slice(&8u32.to_le_bytes());
        push_str(buf, v);
    };
    let push_kv_u32 = |buf: &mut Vec<u8>, k: &str, v: u32| {
        push_str(buf, k);
        buf.extend_from_slice(&4u32.to_le_bytes());
        buf.extend_from_slice(&v.to_le_bytes());
    };
    let push_kv_f32 = |buf: &mut Vec<u8>, k: &str, v: f32| {
        push_str(buf, k);
        buf.extend_from_slice(&6u32.to_le_bytes());
        buf.extend_from_slice(&v.to_le_bytes());
    };

    let mut emb = vec![0.0f32; VOCAB * HIDDEN];
    // Default basis dim 5 for other tokens
    for r in 0..VOCAB {
        emb[r * HIDDEN + 5] = 1.0;
    }
    let set_basis = |buf: &mut [f32], tok: usize, dim: usize| {
        for c in 0..HIDDEN {
            buf[tok * HIDDEN + c] = if c == dim { 1.0 } else { 0.0 };
        }
    };
    set_basis(&mut emb, 3, 0); // "Ċ" -> dim 0
    set_basis(&mut emb, 14, 1); // "<think>" -> dim 1
    set_basis(&mut emb, 0, 2); // "hello" -> dim 2
    set_basis(&mut emb, 15, 3); // "</think>" -> dim 3
    set_basis(&mut emb, 4, 3); // "ĊĊ" (\n\n after </think>) -> dim 3
    set_basis(&mut emb, 10, 4); // "ok" -> dim 4

    let mut out_w = vec![0.0f32; VOCAB * HIDDEN];
    // dim 0 ("Ċ"): emit <think> (14)
    out_w[14 * HIDDEN] = 10.0;
    // dim 1 ("<think>"): emit "hello" (0)
    out_w[1] = 10.0;
    // dim 2 ("hello"): emit "hello" (0) if looping else "</think>" (15)
    if loop_think {
        out_w[2] = 10.0;
    } else {
        out_w[15 * HIDDEN + 2] = 10.0;
    }
    // dim 3 ("</think>"): emit "ok" (10)
    out_w[10 * HIDDEN + 3] = 10.0;
    // dim 4 ("ok"): emit <|endoftext|> (11)
    out_w[11 * HIDDEN + 4] = 10.0;
    // dim 5 (fallback): emit "ok" (10)
    out_w[10 * HIDDEN + 5] = 10.0;

    let tensors: Vec<(&str, Vec<u64>, Vec<f32>)> = vec![
        ("token_embd.weight", vec![HIDDEN as u64, VOCAB as u64], emb),
        ("output_norm.weight", vec![HIDDEN as u64], vec![1.0; HIDDEN]),
        ("output.weight", vec![HIDDEN as u64, VOCAB as u64], out_w),
        (
            "blk.0.attn_norm.weight",
            vec![HIDDEN as u64],
            vec![1.0; HIDDEN],
        ),
        (
            "blk.0.attn_q.weight",
            vec![HIDDEN as u64, (Q_HEADS * HEAD_DIM) as u64],
            vec![0.0; HIDDEN * Q_HEADS * HEAD_DIM],
        ),
        (
            "blk.0.attn_k.weight",
            vec![HIDDEN as u64, (KV_HEADS * HEAD_DIM) as u64],
            vec![0.0; HIDDEN * KV_HEADS * HEAD_DIM],
        ),
        (
            "blk.0.attn_v.weight",
            vec![HIDDEN as u64, (KV_HEADS * HEAD_DIM) as u64],
            vec![0.0; HIDDEN * KV_HEADS * HEAD_DIM],
        ),
        (
            "blk.0.attn_output.weight",
            vec![(Q_HEADS * HEAD_DIM) as u64, HIDDEN as u64],
            vec![0.0; Q_HEADS * HEAD_DIM * HIDDEN],
        ),
        (
            "blk.0.attn_q_norm.weight",
            vec![HEAD_DIM as u64],
            vec![1.0; HEAD_DIM],
        ),
        (
            "blk.0.attn_k_norm.weight",
            vec![HEAD_DIM as u64],
            vec![1.0; HEAD_DIM],
        ),
        (
            "blk.0.ffn_norm.weight",
            vec![HIDDEN as u64],
            vec![1.0; HIDDEN],
        ),
        (
            "blk.0.ffn_gate.weight",
            vec![HIDDEN as u64, FFN as u64],
            vec![0.0; HIDDEN * FFN],
        ),
        (
            "blk.0.ffn_up.weight",
            vec![HIDDEN as u64, FFN as u64],
            vec![0.0; HIDDEN * FFN],
        ),
        (
            "blk.0.ffn_down.weight",
            vec![FFN as u64, HIDDEN as u64],
            vec![0.0; FFN * HIDDEN],
        ),
    ];

    hdr.extend_from_slice(b"GGUF");
    hdr.extend_from_slice(&3u32.to_le_bytes());
    hdr.extend_from_slice(&(tensors.len() as u64).to_le_bytes());
    hdr.extend_from_slice(&14u64.to_le_bytes());

    push_kv_str(&mut hdr, "general.architecture", "qwen3");
    push_kv_u32(&mut hdr, "qwen3.block_count", 1);
    push_kv_u32(&mut hdr, "qwen3.embedding_length", HIDDEN as u32);
    push_kv_u32(&mut hdr, "qwen3.attention.head_count", Q_HEADS as u32);
    push_kv_u32(&mut hdr, "qwen3.attention.head_count_kv", KV_HEADS as u32);
    push_kv_u32(&mut hdr, "qwen3.attention.key_length", HEAD_DIM as u32);
    push_kv_u32(&mut hdr, "qwen3.context_length", 128);
    push_kv_f32(&mut hdr, "qwen3.rope.freq_base", 10_000.0);
    push_kv_f32(&mut hdr, "qwen3.attention.layer_norm_rms_epsilon", 1e-6);
    push_kv_u32(&mut hdr, "tokenizer.ggml.eos_token_id", 11);

    push_str(&mut hdr, "tokenizer.ggml.tokens");
    hdr.extend_from_slice(&9u32.to_le_bytes());
    hdr.extend_from_slice(&8u32.to_le_bytes());
    hdr.extend_from_slice(&(VOCAB as u64).to_le_bytes());
    for tok in vocab {
        push_str(&mut hdr, tok);
    }

    push_str(&mut hdr, "tokenizer.ggml.token_type");
    hdr.extend_from_slice(&9u32.to_le_bytes());
    hdr.extend_from_slice(&4u32.to_le_bytes());
    hdr.extend_from_slice(&(VOCAB as u64).to_le_bytes());
    for ty in token_types {
        hdr.extend_from_slice(&ty.to_le_bytes());
    }

    push_str(&mut hdr, "tokenizer.ggml.merges");
    hdr.extend_from_slice(&9u32.to_le_bytes());
    hdr.extend_from_slice(&8u32.to_le_bytes());
    hdr.extend_from_slice(&1u64.to_le_bytes());
    push_str(&mut hdr, "Ċ Ċ");

    push_kv_str(&mut hdr, "tokenizer.ggml.model", "gpt2");

    let mut data = Vec::new();
    let mut offsets = Vec::with_capacity(tensors.len());
    for (_, _, values) in &tensors {
        let align = 32usize;
        let rem = data.len() % align;
        if rem != 0 {
            data.resize(data.len() + (align - rem), 0);
        }
        offsets.push(data.len() as u64);
        for v in values {
            data.extend_from_slice(&v.to_le_bytes());
        }
    }

    for ((name, dims, _), offset) in tensors.iter().zip(offsets.iter()) {
        push_str(&mut hdr, name);
        hdr.extend_from_slice(&(dims.len() as u32).to_le_bytes());
        for d in dims {
            hdr.extend_from_slice(&d.to_le_bytes());
        }
        hdr.extend_from_slice(&0u32.to_le_bytes());
        hdr.extend_from_slice(&offset.to_le_bytes());
    }

    let align = 32usize;
    let rem = hdr.len() % align;
    if rem != 0 {
        hdr.resize(hdr.len() + (align - rem), 0);
    }
    hdr.extend_from_slice(&data);
    fs::write(path, hdr).expect("write thinking state-machine gguf");
}

#[test]
fn prefix_kv_cache_matches_cold_prefill_on_cpu_and_preferred_device() {
    let dir = TempDirGuard::new("maka-prefix-kv-eq");
    let gguf = dir.path().join("pos_qwen3.gguf");
    write_position_sensitive_qwen3_gguf(&gguf);

    let turn1 = vec![
        ChatMessage {
            role: "system",
            content: "ok hello world".into(),
        },
        ChatMessage {
            role: "user",
            content: "hello a".into(),
        },
    ];
    let turn2 = vec![
        ChatMessage {
            role: "system",
            content: "ok hello world".into(),
        },
        ChatMessage {
            role: "user",
            content: "hello a".into(),
        },
        ChatMessage {
            role: "assistant",
            content: "ok!".into(),
        },
        ChatMessage {
            role: "user",
            content: "hello b".into(),
        },
    ];
    let turn3 = vec![
        ChatMessage {
            role: "system",
            content: "ok hello world".into(),
        },
        ChatMessage {
            role: "user",
            content: "hello a".into(),
        },
        ChatMessage {
            role: "assistant",
            content: "ok!".into(),
        },
        ChatMessage {
            role: "user",
            content: "hello b".into(),
        },
        ChatMessage {
            role: "assistant",
            content: "hello world!".into(),
        },
        ChatMessage {
            role: "user",
            content: "ok a b".into(),
        },
    ];

    let opts = GenerationOptions {
        max_new_tokens: 6,
        disable_thinking: true,
        max_thinking_tokens: None,
        repeat_penalty: 1.05,
        repeat_last_n: 32,
    };

    let verify_device = |label: &str, device: Device, mode: LocalAccelerationMode| {
        let warm =
            LoadedQwen3Model::load_from_gguf(&gguf, device.clone(), mode).expect("load warm model");
        let cold = LoadedQwen3Model::load_from_gguf(&gguf, device, mode)
            .expect("load cold reference model");
        cold.set_prefix_cache_max_bytes(0);

        let mut prev_cached = 0u64;
        for (idx, msgs) in [&turn1, &turn2, &turn3].iter().enumerate() {
            let mut warm_out = String::new();
            let warm_sum = warm
                .generate_chat_stream(msgs, &opts, &CancellationToken::new(), |d| {
                    warm_out.push_str(d);
                    Ok(())
                })
                .expect("warm generation");

            let mut cold_out = String::new();
            let cold_sum = cold
                .generate_chat_stream(msgs, &opts, &CancellationToken::new(), |d| {
                    cold_out.push_str(d);
                    Ok(())
                })
                .expect("cold generation");

            assert_eq!(cold_sum.cached_input_tokens, 0);
            assert_eq!(warm_sum.input_tokens, cold_sum.input_tokens);
            assert_eq!(warm_sum.output_tokens, cold_sum.output_tokens);
            assert_eq!(warm_sum.stop_reason, cold_sum.stop_reason);
            assert_eq!(
                warm_out,
                cold_out,
                "[{label}] turn {} warm prefix KV output diverged from cold prefill",
                idx + 1
            );
            if idx == 0 {
                assert_eq!(warm_sum.cached_input_tokens, 0);
            } else {
                assert!(
                    warm_sum.cached_input_tokens > prev_cached,
                    "[{label}] turn {} expected growing cached prefix ({} > {})",
                    idx + 1,
                    warm_sum.cached_input_tokens,
                    prev_cached
                );
                assert!(warm_sum.cached_input_tokens < warm_sum.input_tokens);
            }
            prev_cached = warm_sum.cached_input_tokens;
        }
    };

    verify_device("CPU", Device::Cpu, LocalAccelerationMode::Cpu);
    let (pref_dev, pref_mode) = super::select_device();
    verify_device("Preferred", pref_dev, pref_mode);
}

#[test]
fn prefix_kv_cache_handles_branch_divergence_truncation_and_identical_prompt_repeat() {
    let dir = TempDirGuard::new("maka-prefix-kv-diverge");
    let gguf = dir.path().join("pos_qwen3.gguf");
    write_position_sensitive_qwen3_gguf(&gguf);

    let warm = LoadedQwen3Model::load_from_gguf(&gguf, Device::Cpu, LocalAccelerationMode::Cpu)
        .expect("load warm");
    let cold = LoadedQwen3Model::load_from_gguf(&gguf, Device::Cpu, LocalAccelerationMode::Cpu)
        .expect("load cold");
    cold.set_prefix_cache_max_bytes(0);

    let opts = GenerationOptions {
        max_new_tokens: 5,
        disable_thinking: true,
        max_thinking_tokens: None,
        repeat_penalty: 1.0,
        repeat_last_n: 0,
    };

    let run_pair = |msgs: &[ChatMessage]| -> (String, super::qwen3_gguf::GenerationSummary) {
        let mut warm_out = String::new();
        let warm_sum = warm
            .generate_chat_stream(msgs, &opts, &CancellationToken::new(), |d| {
                warm_out.push_str(d);
                Ok(())
            })
            .expect("warm run");
        let mut cold_out = String::new();
        let cold_sum = cold
            .generate_chat_stream(msgs, &opts, &CancellationToken::new(), |d| {
                cold_out.push_str(d);
                Ok(())
            })
            .expect("cold run");
        assert_eq!(warm_out, cold_out);
        assert_eq!(warm_sum.output_tokens, cold_sum.output_tokens);
        (warm_out, warm_sum)
    };

    let prompt_a = vec![
        ChatMessage {
            role: "system",
            content: "ok hello world".into(),
        },
        ChatMessage {
            role: "user",
            content: "hello a b!".into(),
        },
    ];
    let (_, sum_a1) = run_pair(&prompt_a);
    assert_eq!(sum_a1.cached_input_tokens, 0);

    // Exact prompt repeat reuses input_tokens - 1 so exact last_logits are recomputed from 1 token.
    let (_, sum_a2) = run_pair(&prompt_a);
    assert_eq!(sum_a2.cached_input_tokens, sum_a2.input_tokens - 1);

    // Shorter diverged branch truncates the cached KV back to the exact matching prefix.
    let prompt_branch = vec![
        ChatMessage {
            role: "system",
            content: "ok hello world".into(),
        },
        ChatMessage {
            role: "user",
            content: "b".into(),
        },
    ];
    let (_, sum_branch) = run_pair(&prompt_branch);
    assert!(sum_branch.cached_input_tokens > 0);
    assert!(sum_branch.cached_input_tokens < sum_branch.input_tokens);

    // Unrelated system prompt misses cache (0 reused) and coexists in the 2-slot LRU pool.
    let prompt_unrelated = vec![
        ChatMessage {
            role: "system",
            content: "b a".into(),
        },
        ChatMessage {
            role: "user",
            content: "ok".into(),
        },
    ];
    let (_, sum_unrelated) = run_pair(&prompt_unrelated);
    assert_eq!(sum_unrelated.cached_input_tokens, 0);
    assert_eq!(warm.prefix_cache_stats().entries, 2);

    // Returning to prompt_branch still hits the coexisting slot without thrashing.
    let (_, sum_branch_again) = run_pair(&prompt_branch);
    assert_eq!(
        sum_branch_again.cached_input_tokens,
        sum_branch_again.input_tokens - 1
    );
}

#[tokio::test]
async fn prefix_kv_cache_compacts_under_byte_budget_and_clears_on_unload_and_switch() {
    let dir = TempDirGuard::new("maka-prefix-kv-budget");
    let model_a_path = dir
        .path()
        .join(relative_gguf_path_for_model("qwen3-0.6b-q4km").expect("0.6b rel path"));
    let model_b_path = dir
        .path()
        .join(relative_gguf_path_for_model("qwen3-1.7b-q4km").expect("1.7b rel path"));
    write_position_sensitive_qwen3_gguf(&model_a_path);
    write_position_sensitive_qwen3_gguf(&model_b_path);

    let runtime = LocalModelRuntime::with_root_and_ttl(dir.path(), Duration::from_secs(60), true);
    let lease_a = runtime.acquire("qwen3-0.6b-q4km").await.expect("acquire A");
    let model_a = Arc::clone(lease_a.model());
    let weak_a = Arc::downgrade(&model_a);

    // 1 layer * 2 (K+V) * 1 kv_head * 4 head_dim * 4 bytes = 32 bytes/token.
    // Set budget to 4 tokens = 128 bytes to force compaction on check-in.
    model_a.set_prefix_cache_max_bytes(128);

    let opts = GenerationOptions {
        max_new_tokens: 4,
        disable_thinking: true,
        max_thinking_tokens: None,
        repeat_penalty: 1.0,
        repeat_last_n: 0,
    };
    let msgs = vec![
        ChatMessage {
            role: "system",
            content: "ok hello world".into(),
        },
        ChatMessage {
            role: "user",
            content: "hello a b!".into(),
        },
    ];
    let _ = model_a
        .generate_chat_stream(&msgs, &opts, &CancellationToken::new(), |_| Ok(()))
        .expect("run 1");

    let stats = model_a.prefix_cache_stats();
    assert_eq!(stats.entries, 1);
    assert_eq!(stats.total_tokens, 4);
    assert!(stats.allocated_bytes <= 128);

    // Subsequent identical prompt safely reuses exact 4 compacted tokens and matches cold prefill.
    let cold =
        LoadedQwen3Model::load_from_gguf(&model_a_path, Device::Cpu, LocalAccelerationMode::Cpu)
            .expect("load cold");
    cold.set_prefix_cache_max_bytes(0);
    let mut warm_out = String::new();
    let warm_sum = model_a
        .generate_chat_stream(&msgs, &opts, &CancellationToken::new(), |d| {
            warm_out.push_str(d);
            Ok(())
        })
        .expect("run 2");
    let mut cold_out = String::new();
    let _ = cold
        .generate_chat_stream(&msgs, &opts, &CancellationToken::new(), |d| {
            cold_out.push_str(d);
            Ok(())
        })
        .expect("cold run");
    assert_eq!(warm_sum.cached_input_tokens, 4);
    assert_eq!(warm_out, cold_out);

    // Release lease & strong ref, then switch to 1.7B: model A and its prefix KV cache must drop.
    drop(model_a);
    drop(lease_a);
    let lease_b = runtime.acquire("qwen3-1.7b-q4km").await.expect("acquire B");
    assert_eq!(
        weak_a.strong_count(),
        0,
        "switching to 1.7B must evict 0.6B and release its prefix KV cache"
    );

    // Populate B's prefix cache, then explicitly unload B and confirm immediate clear + drop.
    let weak_b = Arc::downgrade(lease_b.model());
    let _ = lease_b
        .model()
        .generate_chat_stream(&msgs, &opts, &CancellationToken::new(), |_| Ok(()))
        .expect("run B");
    assert!(lease_b.model().prefix_cache_stats().entries > 0);
    drop(lease_b);
    runtime.unload_model_and_wait("qwen3-1.7b-q4km").await;
    // Give the off-executor blocking drop a brief turn to finish clearing tensors.
    for _ in 0..20 {
        if weak_b.strong_count() == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(
        weak_b.strong_count(),
        0,
        "unload_model_and_wait must clear prefix KV cache and drop model B"
    );
}

#[test]
fn prefix_kv_cache_concurrent_generations_isolate_without_aliasing() {
    let dir = TempDirGuard::new("maka-prefix-kv-concurrent");
    let gguf = dir.path().join("pos_qwen3.gguf");
    write_position_sensitive_qwen3_gguf(&gguf);

    let model = Arc::new(
        LoadedQwen3Model::load_from_gguf(&gguf, Device::Cpu, LocalAccelerationMode::Cpu)
            .expect("load model"),
    );
    let cold = LoadedQwen3Model::load_from_gguf(&gguf, Device::Cpu, LocalAccelerationMode::Cpu)
        .expect("load cold");
    cold.set_prefix_cache_max_bytes(0);

    let opts = GenerationOptions {
        max_new_tokens: 6,
        disable_thinking: true,
        max_thinking_tokens: None,
        repeat_penalty: 1.0,
        repeat_last_n: 0,
    };
    let msgs_a = vec![
        ChatMessage {
            role: "system",
            content: "ok hello world".into(),
        },
        ChatMessage {
            role: "user",
            content: "hello a".into(),
        },
    ];
    let msgs_b = vec![
        ChatMessage {
            role: "system",
            content: "ok hello world".into(),
        },
        ChatMessage {
            role: "user",
            content: "b a ok".into(),
        },
    ];

    let mut expected_a = String::new();
    cold.generate_chat_stream(&msgs_a, &opts, &CancellationToken::new(), |d| {
        expected_a.push_str(d);
        Ok(())
    })
    .expect("cold A");
    let mut expected_b = String::new();
    cold.generate_chat_stream(&msgs_b, &opts, &CancellationToken::new(), |d| {
        expected_b.push_str(d);
        Ok(())
    })
    .expect("cold B");

    // Warm up the prefix cache once, then launch two concurrent generations.
    model
        .generate_chat_stream(&msgs_a, &opts, &CancellationToken::new(), |_| Ok(()))
        .expect("warmup");

    let m1 = Arc::clone(&model);
    let m2 = Arc::clone(&model);
    let o1 = opts.clone();
    let o2 = opts;
    let h1 = std::thread::spawn(move || {
        let mut out = String::new();
        m1.generate_chat_stream(&msgs_a, &o1, &CancellationToken::new(), |d| {
            out.push_str(d);
            Ok(())
        })
        .expect("thread 1");
        out
    });
    let h2 = std::thread::spawn(move || {
        let mut out = String::new();
        m2.generate_chat_stream(&msgs_b, &o2, &CancellationToken::new(), |d| {
            out.push_str(d);
            Ok(())
        })
        .expect("thread 2");
        out
    });

    assert_eq!(h1.join().expect("join 1"), expected_a);
    assert_eq!(h2.join().expect("join 2"), expected_b);
}

#[test]
fn think_stream_parser_splits_thinking_and_text_across_chunk_and_utf8_boundaries() {
    // Thinking enabled: streams Thinking then Text cleanly with zero tag leaks.
    let mut parser = ThinkStreamParser::new(false);
    let input = "\n<think>\n先分析问题：\n1+1=2。\n</think>\n\n最终答案是 2。";
    let mut thinking = String::new();
    let mut text = String::new();
    for ch in input.chars() {
        let mut buf = [0u8; 4];
        for delta in parser.push(ch.encode_utf8(&mut buf)) {
            match delta {
                LocalStreamDelta::Thinking(s) => thinking.push_str(&s),
                LocalStreamDelta::Text(s) => text.push_str(&s),
            }
        }
    }
    for delta in parser.finish() {
        match delta {
            LocalStreamDelta::Thinking(s) => thinking.push_str(&s),
            LocalStreamDelta::Text(s) => text.push_str(&s),
        }
    }
    assert_eq!(thinking, "先分析问题：\n1+1=2。");
    assert_eq!(text, "最终答案是 2。");

    // Thinking enabled with direct answer (no <think> block at all).
    let mut no_think = ThinkStreamParser::new(false);
    let mut deltas = no_think.push("Direct answer.");
    deltas.extend(no_think.finish());
    let no_think_text: String = deltas
        .into_iter()
        .map(|d| match d {
            LocalStreamDelta::Text(s) => s,
            LocalStreamDelta::Thinking(s) => panic!("unexpected thinking: {s:?}"),
        })
        .collect();
    assert_eq!(no_think_text, "Direct answer.");

    // Unclosed <think> on finish: emitted as Thinking when enabled, dropped when disabled.
    let mut open_enabled = ThinkStreamParser::new(false);
    let mut enabled_out = open_enabled.push("<think>partial reasoning");
    enabled_out.extend(open_enabled.finish());
    let enabled_thinking: String = enabled_out
        .into_iter()
        .map(|d| match d {
            LocalStreamDelta::Thinking(s) => s,
            LocalStreamDelta::Text(s) => panic!("unexpected visible text: {s:?}"),
        })
        .collect();
    assert_eq!(enabled_thinking, "partial reasoning");

    let mut open_disabled = ThinkStreamParser::new(true);
    let mut disabled_out = open_disabled.push("<think>hidden scratchpad");
    disabled_out.extend(open_disabled.finish());
    assert!(disabled_out.is_empty());
}

#[tokio::test]
async fn qwen3_thinking_mode_streams_reasoning_and_text_parts_through_model_executor() {
    let dir = TempDirGuard::new("maka-thinking-executor");
    let model_id = "qwen3-0.6b-q4km";
    let rel = relative_gguf_path_for_model(model_id).expect("rel path");
    write_thinking_state_machine_qwen3_gguf(&dir.path().join(rel), false);

    let runtime = LocalModelRuntime::with_root_and_ttl(dir.path(), Duration::from_secs(60), true);
    let executor = ModelExecutor::new(Duration::from_secs(10))
        .expect("executor")
        .with_local_runtime(runtime);

    let provider = ProviderConfig {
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
    };

    // 1. Thinking enabled (disableThinking = false): emits Thinking part -> Text part + reasoning_tokens.
    let prompt_msgs = prompt::Prompt::from_messages(vec![
        prompt::Message::System {
            content: "ok".into(),
            provider_options: None,
        },
        prompt::Message::user("a"),
    ]);
    let req_think = ModelRequest {
        operation: ModelOperation::Inference,
        language: Language::EN,
        provider: provider.clone(),
        prompt: prompt_msgs.clone(),
        tools: Vec::new(),
        tool_choice: ToolChoiceMode::Auto,
        provider_options: json!({
            "builtinLocal": {
                "disableThinking": false,
                "thinkingLevel": "medium",
                "maxThinkingTokens": 1024
            }
        }),
        max_output_tokens: Some(16),
    };

    let mut stream = executor
        .stream(req_think, CancellationToken::new())
        .await
        .expect("open thinking stream");
    let mut builder = StepBuilder::default();
    let mut part_kinds = Vec::new();
    let mut thinking_text = String::new();
    let mut visible_text = String::new();
    let mut current_kind = None;
    let mut finish_usage = None;
    while let Some(item) = stream.next().await {
        let ev = item.expect("stream event").event;
        match &ev {
            ModelEvent::PartStarted { text_kind, .. } => {
                part_kinds.push(*text_kind);
                current_kind = Some(*text_kind);
            }
            ModelEvent::PartDelta { text, .. } => match current_kind {
                Some(maka_agent_facts::model::TextKind::Thinking) => thinking_text.push_str(text),
                Some(maka_agent_facts::model::TextKind::Text) => visible_text.push_str(text),
                None => panic!("delta without open part"),
            },
            ModelEvent::PartFinished { .. } => {
                current_kind = None;
            }
            ModelEvent::Finished { reason, usage, .. } => {
                assert_eq!(*reason, ModelFinishReason::Stop);
                finish_usage = Some(usage.clone());
            }
            _ => {}
        }
        builder
            .push(ev)
            .expect("StepBuilder accepts Thinking+Text events");
    }
    stream.cancel_and_wait().await.expect("cleanup");
    let step = builder.finish().expect("finish thinking step");
    assert_eq!(step.parts.len(), 2);
    assert!(matches!(
        &step.parts[0],
        maka_agent_facts::model::ModelPart::Text {
            text_kind: maka_agent_facts::model::TextKind::Thinking,
            text,
            ..
        } if text.chunks().collect::<String>() == "hello"
    ));
    assert!(matches!(
        &step.parts[1],
        maka_agent_facts::model::ModelPart::Text {
            text_kind: maka_agent_facts::model::TextKind::Text,
            text,
            ..
        } if text.chunks().collect::<String>() == "ok"
    ));
    assert_eq!(
        part_kinds,
        vec![
            maka_agent_facts::model::TextKind::Thinking,
            maka_agent_facts::model::TextKind::Text,
        ]
    );
    assert_eq!(thinking_text, "hello");
    assert_eq!(visible_text, "ok");
    let usage = finish_usage.expect("terminal usage");
    assert_eq!(usage.output_tokens, Some(4));
    assert_eq!(usage.reasoning_tokens, Some(3));

    // 2. Thinking disabled (disableThinking = true, default / dictation polish):
    // strips <think>...</think> even when control-typed, emits only Text part, reasoning_tokens = None,
    // and reuses cached prefix from Turn 1 via cache_read_tokens!
    let req_off = ModelRequest {
        operation: ModelOperation::Inference,
        language: Language::EN,
        provider,
        prompt: prompt_msgs,
        tools: Vec::new(),
        tool_choice: ToolChoiceMode::Auto,
        provider_options: json!({
            "builtinLocal": {
                "disableThinking": true,
                "thinkingLevel": "none"
            }
        }),
        max_output_tokens: Some(16),
    };
    let mut stream_off = executor
        .stream(req_off, CancellationToken::new())
        .await
        .expect("open off stream");
    let mut off_kinds = Vec::new();
    let mut off_text = String::new();
    let mut off_usage = None;
    while let Some(item) = stream_off.next().await {
        let ev = item.expect("off event").event;
        match ev {
            ModelEvent::PartStarted { text_kind, .. } => off_kinds.push(text_kind),
            ModelEvent::PartDelta { text, .. } => off_text.push_str(&text),
            ModelEvent::Finished { usage, .. } => off_usage = Some(usage),
            _ => {}
        }
    }
    stream_off.cancel_and_wait().await.expect("cleanup off");
    assert_eq!(off_kinds, vec![maka_agent_facts::model::TextKind::Text]);
    assert_eq!(off_text, "ok");
    let off_usage = off_usage.expect("off usage");
    assert_eq!(off_usage.reasoning_tokens, None);
    assert!(
        off_usage.cache_read_tokens.unwrap_or(0) > 0,
        "expected warm prefix cache_read_tokens on second request"
    );
}

#[test]
fn qwen3_thinking_budget_forces_clean_close_into_visible_answer() {
    let dir = TempDirGuard::new("maka-thinking-budget");
    let gguf = dir.path().join("loop_think.gguf");
    write_thinking_state_machine_qwen3_gguf(&gguf, true);

    let model = LoadedQwen3Model::load_from_gguf(&gguf, Device::Cpu, LocalAccelerationMode::Cpu)
        .expect("load loop_think gguf");
    let msgs = vec![
        ChatMessage {
            role: "system",
            content: "ok".into(),
        },
        ChatMessage {
            role: "user",
            content: "a".into(),
        },
    ];
    let opts = GenerationOptions {
        max_new_tokens: 16,
        disable_thinking: false,
        max_thinking_tokens: Some(3),
        repeat_penalty: 1.0,
        repeat_last_n: 0,
    };
    let mut thinking = String::new();
    let mut answer = String::new();
    let summary = model
        .generate_chat_stream_events(&msgs, &opts, &CancellationToken::new(), |delta| {
            match delta {
                LocalStreamDelta::Thinking(s) => thinking.push_str(&s),
                LocalStreamDelta::Text(s) => answer.push_str(&s),
            }
            Ok(())
        })
        .expect("budgeted thinking generation");

    assert_eq!(summary.stop_reason, GenerationStopReason::Stop);
    assert_eq!(summary.reasoning_tokens, 3);
    assert_eq!(thinking, "hellohello");
    assert_eq!(answer, "ok");
}

#[test]
fn prepare_for_reuse_preallocates_target_capacity_once_and_matches_cold_prefill() {
    // 1. Direct BoundedKvCache check: after compacting to 4 tokens, preparing for a
    //    longer 60-token prompt pre-allocates full target_cap in one shot so subsequent
    //    multi-chunk appends trigger zero further reallocations.
    let mut kv = BoundedKvCache::new(2, 16, 16, 128);
    let init_k = Tensor::arange(0f32, 16.0 * 4.0, &Device::Cpu)
        .unwrap()
        .reshape((1, 1, 16, 4))
        .unwrap();
    let init_v = (&init_k + 100.0).unwrap();
    let _ = kv.append(&init_k, &init_v).expect("initial append");
    kv.compact(4).expect("compact to 4");
    assert_eq!(kv.capacity(), 4);
    assert_eq!(kv.current_seq_len(), 4);

    kv.prepare_for_reuse(4, 60, 16, 128)
        .expect("prepare_for_reuse pre-allocates");
    assert_eq!(kv.current_seq_len(), 4);
    assert_eq!(kv.hard_max_seq_len(), 76);
    assert_eq!(
        kv.capacity(),
        76,
        "prepare_for_reuse must reserve target capacity up front to avoid O(N^2) chunk growth"
    );

    // Append remaining 56 tokens in 4 chunks; capacity stays exactly 76 with zero growth.
    let mut full_k_parts = vec![init_k.narrow(2, 0, 4).unwrap().contiguous().unwrap()];
    let mut full_v_parts = vec![init_v.narrow(2, 0, 4).unwrap().contiguous().unwrap()];
    for chunk_idx in 0..4usize {
        let base = (4 + chunk_idx * 14) as f32;
        let ck = Tensor::arange(base * 4.0, (base + 14.0) * 4.0, &Device::Cpu)
            .unwrap()
            .reshape((1, 1, 14, 4))
            .unwrap();
        let cv = (&ck + 100.0).unwrap();
        let (out_k, out_v) = kv.append(&ck, &cv).expect("chunk append");
        assert_eq!(kv.capacity(), 76);
        full_k_parts.push(ck);
        full_v_parts.push(cv);
        if chunk_idx == 3 {
            let expected_k = Tensor::cat(&full_k_parts, 2).unwrap();
            let expected_v = Tensor::cat(&full_v_parts, 2).unwrap();
            let k_diff = (&out_k - &expected_k)
                .unwrap()
                .abs()
                .unwrap()
                .flatten_all()
                .unwrap()
                .max(0)
                .unwrap()
                .to_scalar::<f32>()
                .unwrap();
            let v_diff = (&out_v - &expected_v)
                .unwrap()
                .abs()
                .unwrap()
                .flatten_all()
                .unwrap()
                .max(0)
                .unwrap()
                .to_scalar::<f32>()
                .unwrap();
            assert!(k_diff < 1e-6 && v_diff < 1e-6);
        }
    }

    // 2. End-to-end model check: compact short prefix then reuse with a much longer suffix.
    let dir = TempDirGuard::new("maka-prefix-prealloc");
    let gguf = dir.path().join("pos.gguf");
    write_position_sensitive_qwen3_gguf(&gguf);
    let warm = LoadedQwen3Model::load_from_gguf(&gguf, Device::Cpu, LocalAccelerationMode::Cpu)
        .expect("load warm");
    let cold = LoadedQwen3Model::load_from_gguf(&gguf, Device::Cpu, LocalAccelerationMode::Cpu)
        .expect("load cold");
    cold.set_prefix_cache_max_bytes(0);
    warm.set_prefix_cache_max_bytes(128); // 4 tokens

    let opts = GenerationOptions {
        max_new_tokens: 6,
        disable_thinking: true,
        max_thinking_tokens: None,
        repeat_penalty: 1.0,
        repeat_last_n: 0,
    };
    let short_msgs = vec![
        ChatMessage {
            role: "system",
            content: "ok hello world".into(),
        },
        ChatMessage {
            role: "user",
            content: "hello".into(),
        },
    ];
    let _ = warm
        .generate_chat_stream(&short_msgs, &opts, &CancellationToken::new(), |_| Ok(()))
        .expect("seed compact prefix");
    assert_eq!(warm.prefix_cache_stats().total_tokens, 4);

    // Raise budget and send a much longer prompt sharing the 4-token compacted prefix.
    warm.set_prefix_cache_max_bytes(64 * 1024);
    let long_msgs = vec![
        ChatMessage {
            role: "system",
            content: "ok hello world".into(),
        },
        ChatMessage {
            role: "user",
            content: "hello world! a b ok hello world! a b ok hello world! a b ok".into(),
        },
    ];
    let mut warm_out = String::new();
    let warm_sum = warm
        .generate_chat_stream(&long_msgs, &opts, &CancellationToken::new(), |d| {
            warm_out.push_str(d);
            Ok(())
        })
        .expect("warm long suffix");
    let mut cold_out = String::new();
    let _ = cold
        .generate_chat_stream(&long_msgs, &opts, &CancellationToken::new(), |d| {
            cold_out.push_str(d);
            Ok(())
        })
        .expect("cold long suffix");
    assert_eq!(warm_sum.cached_input_tokens, 4);
    assert_eq!(warm_out, cold_out);
}

/// Regression test for multi-KV-head non-contiguous narrow views during
/// `prepare_for_reuse()` when `reuse_len < old_capacity < target_cap`.
///
/// In Candle 0.9.2, calling `Tensor::cat` on a non-contiguous `narrow(2, 0, reuse_len)`
/// with `num_kv_heads > 1` returns a non-contiguous tensor that breaks the next
/// `append()` with `RequiresContiguous { op: "slice-set" }`.
#[test]
fn prepare_for_reuse_multi_kv_head_noncontiguous_prefix_matches_cold_on_cpu_and_metal() {
    let verify_kv_device = |label: &str, device: &Device| {
        const KV_HEADS: usize = 4;
        const HEAD_DIM: usize = 8;
        // Turn 1: prompt=16, max_new=4 -> old_capacity=20, populate 16 slots.
        let mut kv = BoundedKvCache::new(2, 16, 4, 128);
        assert_eq!(kv.capacity(), 20);
        let init_k = Tensor::arange(0f32, (KV_HEADS * 16 * HEAD_DIM) as f32, device)
            .unwrap()
            .reshape((1, KV_HEADS, 16, HEAD_DIM))
            .unwrap();
        let init_v = (&init_k + 1000.0).unwrap();
        let _ = kv
            .append(&init_k, &init_v)
            .expect("initial multi-kv append");

        // Turn 2: reuse_len=10 < old_capacity=20 < target_cap=48 (prompt=32, max_new=16).
        kv.prepare_for_reuse(10, 32, 16, 128)
            .unwrap_or_else(|e| panic!("[{label}] prepare_for_reuse failed: {e}"));
        assert_eq!(kv.current_seq_len(), 10);
        assert_eq!(kv.capacity(), 48);

        // Append remaining 22 tokens in 2 chunks; slice_set must succeed without RequiresContiguous.
        let suffix_k1 =
            Tensor::arange(5000f32, 5000f32 + (KV_HEADS * 11 * HEAD_DIM) as f32, device)
                .unwrap()
                .reshape((1, KV_HEADS, 11, HEAD_DIM))
                .unwrap();
        let suffix_v1 = (&suffix_k1 + 1000.0).unwrap();
        let _ = kv
            .append(&suffix_k1, &suffix_v1)
            .unwrap_or_else(|e| panic!("[{label}] suffix chunk 1 append failed: {e}"));

        let suffix_k2 =
            Tensor::arange(9000f32, 9000f32 + (KV_HEADS * 11 * HEAD_DIM) as f32, device)
                .unwrap()
                .reshape((1, KV_HEADS, 11, HEAD_DIM))
                .unwrap();
        let suffix_v2 = (&suffix_k2 + 1000.0).unwrap();
        let (out_k, out_v) = kv
            .append(&suffix_k2, &suffix_v2)
            .unwrap_or_else(|e| panic!("[{label}] suffix chunk 2 append failed: {e}"));
        assert_eq!(kv.capacity(), 48);

        let expected_k = Tensor::cat(
            &[
                &init_k.narrow(2, 0, 10).unwrap().contiguous().unwrap(),
                &suffix_k1,
                &suffix_k2,
            ],
            2,
        )
        .unwrap();
        let expected_v = Tensor::cat(
            &[
                &init_v.narrow(2, 0, 10).unwrap().contiguous().unwrap(),
                &suffix_v1,
                &suffix_v2,
            ],
            2,
        )
        .unwrap();
        let k_diff = (&out_k - &expected_k)
            .unwrap()
            .abs()
            .unwrap()
            .flatten_all()
            .unwrap()
            .max(0)
            .unwrap()
            .to_scalar::<f32>()
            .unwrap();
        let v_diff = (&out_v - &expected_v)
            .unwrap()
            .abs()
            .unwrap()
            .flatten_all()
            .unwrap()
            .max(0)
            .unwrap()
            .to_scalar::<f32>()
            .unwrap();
        assert!(
            k_diff < 1e-5 && v_diff < 1e-5,
            "[{label}] diff k={k_diff} v={v_diff}"
        );
    };

    verify_kv_device("CPU", &Device::Cpu);
    let (pref_dev, pref_mode) = super::select_device();
    if pref_dev.is_metal() {
        verify_kv_device("Metal", &pref_dev);
    }

    // End-to-end LoadedQwen3Model multi-turn check with num_kv_heads = 2 (q_heads = 4).
    let dir = TempDirGuard::new("maka-multi-kv-head-e2e");
    let gguf = dir.path().join("multi_kv_qwen3.gguf");
    {
        const HIDDEN: usize = 16;
        const FFN: usize = 32;
        const Q_HEADS: usize = 4;
        const KV_HEADS: usize = 2;
        const HEAD_DIM: usize = 4;
        const VOCAB: usize = 16;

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
        let token_types: [u32; VOCAB] = [1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 3, 3, 3, 3, 3];

        let mut emb = vec![0.0f32; VOCAB * HIDDEN];
        for r in 0..VOCAB {
            for c in 0..HIDDEN {
                let phase = (r as f32 + 1.0) * 0.41 + (c as f32 + 1.0) * 0.73;
                emb[r * HIDDEN + c] = phase.sin() * 0.75 + (phase * 0.5).cos() * 0.25;
            }
        }
        let mut out_w = vec![0.0f32; VOCAB * HIDDEN];
        for r in 0..VOCAB {
            for c in 0..HIDDEN {
                if r >= 11 {
                    out_w[r * HIDDEN + c] = -5.0;
                } else {
                    let phase = (r as f32 + 1.0) * 0.57 - (c as f32 + 1.0) * 0.31;
                    out_w[r * HIDDEN + c] = phase.cos() * 1.4;
                }
            }
        }
        let fill_wave = |len: usize, seed: f32| -> Vec<f32> {
            (0..len)
                .map(|i| ((i as f32 + 1.0) * seed).sin() * 0.25)
                .collect()
        };
        let tensors: Vec<(&str, Vec<u64>, Vec<f32>)> = vec![
            ("token_embd.weight", vec![HIDDEN as u64, VOCAB as u64], emb),
            ("output_norm.weight", vec![HIDDEN as u64], vec![1.0; HIDDEN]),
            ("output.weight", vec![HIDDEN as u64, VOCAB as u64], out_w),
            (
                "blk.0.attn_norm.weight",
                vec![HIDDEN as u64],
                vec![1.0; HIDDEN],
            ),
            (
                "blk.0.attn_q.weight",
                vec![HIDDEN as u64, (Q_HEADS * HEAD_DIM) as u64],
                fill_wave(HIDDEN * Q_HEADS * HEAD_DIM, 0.37),
            ),
            (
                "blk.0.attn_k.weight",
                vec![HIDDEN as u64, (KV_HEADS * HEAD_DIM) as u64],
                fill_wave(HIDDEN * KV_HEADS * HEAD_DIM, 0.53),
            ),
            (
                "blk.0.attn_v.weight",
                vec![HIDDEN as u64, (KV_HEADS * HEAD_DIM) as u64],
                fill_wave(HIDDEN * KV_HEADS * HEAD_DIM, 0.71),
            ),
            (
                "blk.0.attn_output.weight",
                vec![(Q_HEADS * HEAD_DIM) as u64, HIDDEN as u64],
                fill_wave(Q_HEADS * HEAD_DIM * HIDDEN, 0.29),
            ),
            (
                "blk.0.attn_q_norm.weight",
                vec![HEAD_DIM as u64],
                vec![1.0; HEAD_DIM],
            ),
            (
                "blk.0.attn_k_norm.weight",
                vec![HEAD_DIM as u64],
                vec![1.0; HEAD_DIM],
            ),
            (
                "blk.0.ffn_norm.weight",
                vec![HIDDEN as u64],
                vec![1.0; HIDDEN],
            ),
            (
                "blk.0.ffn_gate.weight",
                vec![HIDDEN as u64, FFN as u64],
                fill_wave(HIDDEN * FFN, 0.19),
            ),
            (
                "blk.0.ffn_up.weight",
                vec![HIDDEN as u64, FFN as u64],
                fill_wave(HIDDEN * FFN, 0.23),
            ),
            (
                "blk.0.ffn_down.weight",
                vec![FFN as u64, HIDDEN as u64],
                fill_wave(FFN * HIDDEN, 0.43),
            ),
        ];

        let mut hdr = Vec::new();
        let push_str = |buf: &mut Vec<u8>, s: &str| {
            buf.extend_from_slice(&(s.len() as u64).to_le_bytes());
            buf.extend_from_slice(s.as_bytes());
        };
        let push_kv_str = |buf: &mut Vec<u8>, k: &str, v: &str| {
            push_str(buf, k);
            buf.extend_from_slice(&8u32.to_le_bytes());
            push_str(buf, v);
        };
        let push_kv_u32 = |buf: &mut Vec<u8>, k: &str, v: u32| {
            push_str(buf, k);
            buf.extend_from_slice(&4u32.to_le_bytes());
            buf.extend_from_slice(&v.to_le_bytes());
        };
        let push_kv_f32 = |buf: &mut Vec<u8>, k: &str, v: f32| {
            push_str(buf, k);
            buf.extend_from_slice(&6u32.to_le_bytes());
            buf.extend_from_slice(&v.to_le_bytes());
        };

        hdr.extend_from_slice(b"GGUF");
        hdr.extend_from_slice(&3u32.to_le_bytes());
        hdr.extend_from_slice(&(tensors.len() as u64).to_le_bytes());
        hdr.extend_from_slice(&14u64.to_le_bytes());
        push_kv_str(&mut hdr, "general.architecture", "qwen3");
        push_kv_u32(&mut hdr, "qwen3.block_count", 1);
        push_kv_u32(&mut hdr, "qwen3.embedding_length", HIDDEN as u32);
        push_kv_u32(&mut hdr, "qwen3.attention.head_count", Q_HEADS as u32);
        push_kv_u32(&mut hdr, "qwen3.attention.head_count_kv", KV_HEADS as u32);
        push_kv_u32(&mut hdr, "qwen3.attention.key_length", HEAD_DIM as u32);
        push_kv_u32(&mut hdr, "qwen3.context_length", 128);
        push_kv_f32(&mut hdr, "qwen3.rope.freq_base", 10_000.0);
        push_kv_f32(&mut hdr, "qwen3.attention.layer_norm_rms_epsilon", 1e-6);
        push_kv_u32(&mut hdr, "tokenizer.ggml.eos_token_id", 11);

        push_str(&mut hdr, "tokenizer.ggml.tokens");
        hdr.extend_from_slice(&9u32.to_le_bytes());
        hdr.extend_from_slice(&8u32.to_le_bytes());
        hdr.extend_from_slice(&(VOCAB as u64).to_le_bytes());
        for tok in vocab {
            push_str(&mut hdr, tok);
        }
        push_str(&mut hdr, "tokenizer.ggml.token_type");
        hdr.extend_from_slice(&9u32.to_le_bytes());
        hdr.extend_from_slice(&4u32.to_le_bytes());
        hdr.extend_from_slice(&(VOCAB as u64).to_le_bytes());
        for ty in token_types {
            hdr.extend_from_slice(&ty.to_le_bytes());
        }
        push_str(&mut hdr, "tokenizer.ggml.merges");
        hdr.extend_from_slice(&9u32.to_le_bytes());
        hdr.extend_from_slice(&8u32.to_le_bytes());
        hdr.extend_from_slice(&0u64.to_le_bytes());
        push_kv_str(&mut hdr, "tokenizer.ggml.model", "gpt2");

        let mut data = Vec::new();
        let mut offsets = Vec::with_capacity(tensors.len());
        for (_, _, values) in &tensors {
            let rem = data.len() % 32;
            if rem != 0 {
                data.resize(data.len() + (32 - rem), 0);
            }
            offsets.push(data.len() as u64);
            for v in values {
                data.extend_from_slice(&v.to_le_bytes());
            }
        }
        for ((name, dims, _), offset) in tensors.iter().zip(offsets.iter()) {
            push_str(&mut hdr, name);
            hdr.extend_from_slice(&(dims.len() as u32).to_le_bytes());
            for d in dims {
                hdr.extend_from_slice(&d.to_le_bytes());
            }
            hdr.extend_from_slice(&0u32.to_le_bytes());
            hdr.extend_from_slice(&offset.to_le_bytes());
        }
        let rem = hdr.len() % 32;
        if rem != 0 {
            hdr.resize(hdr.len() + (32 - rem), 0);
        }
        hdr.extend_from_slice(&data);
        fs::write(&gguf, hdr).expect("write multi_kv gguf");
    }

    let turn1 = vec![
        ChatMessage {
            role: "system",
            content: "ok hello world".into(),
        },
        ChatMessage {
            role: "user",
            content: "hello a".into(),
        },
    ];
    let turn2 = vec![
        ChatMessage {
            role: "system",
            content: "ok hello world".into(),
        },
        ChatMessage {
            role: "user",
            content: "hello a".into(),
        },
        ChatMessage {
            role: "assistant",
            content: "ok hello world! a b".into(),
        },
        ChatMessage {
            role: "user",
            content: "hello b a ok hello world!".into(),
        },
    ];
    let opts = GenerationOptions {
        max_new_tokens: 6,
        disable_thinking: true,
        max_thinking_tokens: None,
        repeat_penalty: 1.05,
        repeat_last_n: 32,
    };

    let run_e2e = |label: &str, device: Device, mode: LocalAccelerationMode| {
        let warm =
            LoadedQwen3Model::load_from_gguf(&gguf, device.clone(), mode).expect("load warm");
        let cold = LoadedQwen3Model::load_from_gguf(&gguf, device, mode).expect("load cold");
        cold.set_prefix_cache_max_bytes(0);

        for (idx, msgs) in [&turn1, &turn2].iter().enumerate() {
            let mut warm_out = String::new();
            let warm_sum = warm
                .generate_chat_stream(msgs, &opts, &CancellationToken::new(), |d| {
                    warm_out.push_str(d);
                    Ok(())
                })
                .unwrap_or_else(|e| panic!("[{label}] turn {} warm failed: {e}", idx + 1));
            let mut cold_out = String::new();
            let cold_sum = cold
                .generate_chat_stream(msgs, &opts, &CancellationToken::new(), |d| {
                    cold_out.push_str(d);
                    Ok(())
                })
                .expect("cold turn");
            assert_eq!(warm_out, cold_out, "[{label}] turn {} mismatch", idx + 1);
            assert_eq!(warm_sum.output_tokens, cold_sum.output_tokens);
            if idx == 1 {
                assert!(warm_sum.cached_input_tokens > 0);
            }
        }
    };
    run_e2e("CPU", Device::Cpu, LocalAccelerationMode::Cpu);
    if pref_dev.is_metal() {
        run_e2e("Metal", pref_dev, pref_mode);
    }
}

#[test]
fn metal_retained_bytes_accounting_and_compact_detaches_oversized_backing_storage() {
    // Qwen3-0.6B: 28 layers * 2 tensors = 56 tensors; 8 kv_heads * 128 head_dim * 4B = 4096 B/tok/tensor.
    // 2340 tokens -> 9,584,640 B (~9.14 MiB) logical -> 16 MiB Metal pow2 -> 896 MiB total (> 512 MiB).
    let per_tensor_2340 = 2340usize * 8 * 128 * 4;
    assert_eq!(
        retained_tensor_bytes(per_tensor_2340, false) * 56,
        per_tensor_2340 * 56
    );
    assert_eq!(
        retained_tensor_bytes(per_tensor_2340, true),
        16 * 1024 * 1024
    );
    assert_eq!(
        retained_tensor_bytes(per_tensor_2340, true) * 56,
        896 * 1024 * 1024
    );
    // 2048 tokens -> 8 MiB exact pow2 -> 448 MiB total (<= 512 MiB).
    let per_tensor_2048 = 2048usize * 8 * 128 * 4;
    assert_eq!(
        retained_tensor_bytes(per_tensor_2048, true) * 56,
        448 * 1024 * 1024
    );

    // Compacting a contiguous single-kv-head tensor (1, 1, 32, 4) to 4 slots MUST allocate a
    // brand-new backing storage of 16 elems rather than holding a narrowed view over 128 elems.
    let mut kv = BoundedKvCache::new(2, 32, 0, 64);
    let k = Tensor::arange(0f32, 32.0 * 4.0, &Device::Cpu)
        .unwrap()
        .reshape((1, 1, 32, 4))
        .unwrap();
    let v = (&k + 50.0).unwrap();
    let _ = kv.append(&k, &v).expect("append 32");
    assert_eq!(kv.backing_k_storage_elems(), Some(32 * 4));

    kv.compact(4).expect("compact 32 -> 4");
    assert_eq!(kv.capacity(), 4);
    assert_eq!(kv.current_seq_len(), 4);
    assert_eq!(
        kv.backing_k_storage_elems(),
        Some(4 * 4),
        "compact() must copy into a fresh backing tensor and release the 32-slot storage"
    );

    // Also verify real Metal GPU (when available) buffer().length() accounting + compact copy.
    let (pref_dev, _) = super::select_device();
    if pref_dev.is_metal() {
        let mut metal_kv = BoundedKvCache::new(2, 30, 0, 64);
        let mk = Tensor::zeros((1, 8, 30, 128), candle_core::DType::F32, &pref_dev).unwrap();
        let mv = Tensor::zeros((1, 8, 30, 128), candle_core::DType::F32, &pref_dev).unwrap();
        let _ = metal_kv.append(&mk, &mv).expect("metal append");
        // Logical per tensor: 8 * 30 * 128 * 4 = 122,880 B -> Metal buffer >= 131,072 B; K+V >= 262,144 B.
        assert!(metal_kv.allocated_bytes() >= 262_144);
        metal_kv.compact(16).expect("metal compact 30 -> 16");
        assert_eq!(metal_kv.capacity(), 16);
        // Logical per tensor: 8 * 16 * 128 * 4 = 65,536 B -> Metal buffer >= 65,536 B; K+V >= 131,072 B.
        assert!(metal_kv.allocated_bytes() >= 131_072);
    }

    // If budget is smaller than a single token's retained bytes, check-in drops the slot.
    let dir = TempDirGuard::new("maka-prefix-drop-tiny-budget");
    let gguf = dir.path().join("pos.gguf");
    write_position_sensitive_qwen3_gguf(&gguf);
    let model = LoadedQwen3Model::load_from_gguf(&gguf, Device::Cpu, LocalAccelerationMode::Cpu)
        .expect("load model");
    model.set_prefix_cache_max_bytes(16); // < 32 bytes/token
    let msgs = vec![
        ChatMessage {
            role: "system",
            content: "ok".into(),
        },
        ChatMessage {
            role: "user",
            content: "hello".into(),
        },
    ];
    let _ = model
        .generate_chat_stream(
            &msgs,
            &GenerationOptions {
                max_new_tokens: 4,
                disable_thinking: true,
                max_thinking_tokens: None,
                repeat_penalty: 1.0,
                repeat_last_n: 0,
            },
            &CancellationToken::new(),
            |_| Ok(()),
        )
        .expect("run");
    assert_eq!(model.prefix_cache_stats().entries, 0);
}

#[tokio::test]
async fn thinking_budget_clamps_to_max_new_tokens_and_avoids_empty_text() {
    assert_eq!(
        resolve_effective_thinking(true, Some(1024), 128),
        (true, None)
    );
    assert_eq!(
        resolve_effective_thinking(false, Some(1024), 128),
        (false, Some(96))
    );
    assert_eq!(
        resolve_effective_thinking(false, Some(256), 128),
        (false, Some(96))
    );
    assert_eq!(
        resolve_effective_thinking(false, Some(1024), 4096),
        (false, Some(1024))
    );
    assert_eq!(
        resolve_effective_thinking(false, Some(1024), 8),
        (true, None)
    );
    assert_eq!(
        resolve_effective_thinking(false, Some(3), 16),
        (false, Some(3))
    );

    // End-to-end on looping-think model with medium budget (1024) and small maxTokens (32):
    // clamped budget forces </think> close before hitting 32 so final Text is non-empty!
    let dir = TempDirGuard::new("maka-thinking-clamp-exec");
    let model_id = "qwen3-0.6b-q4km";
    let rel = relative_gguf_path_for_model(model_id).expect("rel path");
    write_thinking_state_machine_qwen3_gguf(&dir.path().join(rel), true);

    let runtime = LocalModelRuntime::with_root_and_ttl(dir.path(), Duration::from_secs(60), true);
    let executor = ModelExecutor::new(Duration::from_secs(10))
        .expect("executor")
        .with_local_runtime(runtime);
    let provider = ProviderConfig {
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
    };
    let prompt_msgs = prompt::Prompt::from_messages(vec![
        prompt::Message::System {
            content: "ok".into(),
            provider_options: None,
        },
        prompt::Message::user("a"),
    ]);

    let req_medium_short = ModelRequest {
        operation: ModelOperation::Inference,
        language: Language::EN,
        provider: provider.clone(),
        prompt: prompt_msgs.clone(),
        tools: Vec::new(),
        tool_choice: ToolChoiceMode::Auto,
        provider_options: json!({
            "builtinLocal": {
                "disableThinking": false,
                "thinkingLevel": "medium",
                "maxThinkingTokens": 1024
            }
        }),
        max_output_tokens: Some(32),
    };
    let mut stream = executor
        .stream(req_medium_short, CancellationToken::new())
        .await
        .expect("open clamped stream");
    let mut thinking_text = String::new();
    let mut visible_text = String::new();
    let mut current_kind = None;
    let mut usage_out = None;
    while let Some(item) = stream.next().await {
        match item.expect("event").event {
            ModelEvent::PartStarted { text_kind, .. } => current_kind = Some(text_kind),
            ModelEvent::PartDelta { text, .. } => match current_kind {
                Some(maka_agent_facts::model::TextKind::Thinking) => thinking_text.push_str(&text),
                Some(maka_agent_facts::model::TextKind::Text) => visible_text.push_str(&text),
                None => panic!("delta without open part"),
            },
            ModelEvent::PartFinished { .. } => current_kind = None,
            ModelEvent::Finished { usage, .. } => usage_out = Some(usage),
            _ => {}
        }
    }
    stream.cancel_and_wait().await.expect("cleanup");
    assert!(
        !thinking_text.is_empty(),
        "expected Thinking part before clamp close"
    );
    assert_eq!(
        visible_text, "ok",
        "clamped thinking must leave room for visible Text"
    );
    assert_eq!(usage_out.expect("usage").reasoning_tokens, Some(24));

    // Tiny maxTokens (8): auto-downgrades to disableThinking so Text is emitted directly.
    let req_tiny = ModelRequest {
        operation: ModelOperation::Inference,
        language: Language::EN,
        provider,
        prompt: prompt_msgs,
        tools: Vec::new(),
        tool_choice: ToolChoiceMode::Auto,
        provider_options: json!({
            "builtinLocal": {
                "disableThinking": false,
                "thinkingLevel": "medium",
                "maxThinkingTokens": 1024
            }
        }),
        max_output_tokens: Some(8),
    };
    let mut tiny_stream = executor
        .stream(req_tiny, CancellationToken::new())
        .await
        .expect("open tiny stream");
    let mut tiny_text = String::new();
    let mut tiny_thinking = false;
    let mut tiny_usage = None;
    while let Some(item) = tiny_stream.next().await {
        match item.expect("event").event {
            ModelEvent::PartStarted {
                text_kind: maka_agent_facts::model::TextKind::Thinking,
                ..
            } => tiny_thinking = true,
            ModelEvent::PartDelta { text, .. } => tiny_text.push_str(&text),
            ModelEvent::Finished { usage, .. } => tiny_usage = Some(usage),
            _ => {}
        }
    }
    tiny_stream.cancel_and_wait().await.expect("cleanup tiny");
    assert!(!tiny_thinking);
    assert_eq!(tiny_text, "ok");
    assert_eq!(tiny_usage.expect("tiny usage").reasoning_tokens, None);
}

#[test]
fn think_stream_parser_three_state_preserves_literal_tags_in_body_with_zero_lag() {
    // 1. Direct body text containing literal <think> and </think> never enters InThink
    //    and streams every chunk immediately with zero 6-byte carry delay.
    let mut direct = ThinkStreamParser::new(false);
    assert!(direct.can_enter_think());
    let first = direct.push("Explain ");
    assert!(!direct.can_enter_think());
    assert!(!direct.is_inside_think());
    assert_eq!(first, vec![LocalStreamDelta::Text("Explain ".into())]);
    assert_eq!(
        direct.push("<think>"),
        vec![LocalStreamDelta::Text("<think>".into())]
    );
    assert_eq!(
        direct.push(" and </think>"),
        vec![LocalStreamDelta::Text(" and </think>".into())]
    );
    assert!(
        direct.finish().is_empty(),
        "InText must hold zero buffered carry"
    );

    // 2. Leading <think>...</think> followed by body text mentioning <think> and </think>.
    let mut with_lead = ThinkStreamParser::new(false);
    let mut thinking = String::new();
    let mut body = String::new();
    for ch in "<think>\nplan\n</think>\n\nUse <think>tags</think> here.".chars() {
        let mut buf = [0u8; 4];
        for delta in with_lead.push(ch.encode_utf8(&mut buf)) {
            match delta {
                LocalStreamDelta::Thinking(s) => thinking.push_str(&s),
                LocalStreamDelta::Text(s) => body.push_str(&s),
            }
        }
    }
    for delta in with_lead.finish() {
        match delta {
            LocalStreamDelta::Thinking(s) => thinking.push_str(&s),
            LocalStreamDelta::Text(s) => body.push_str(&s),
        }
    }
    assert_eq!(thinking, "plan");
    assert_eq!(body, "Use <think>tags</think> here.");
}

/// Write a tiny deterministic GGUF v3 fixture from an explicit transition table
/// (from_token -> next_token) and custom vocabulary/token_types so control-token
/// edge cases (orphan </think>, duplicate <think>, and BPE-split </think> when
/// think_close_id == None) can be verified end-to-end through Candle.
fn write_custom_markov_qwen3_gguf(
    path: &Path,
    vocab: [&str; 16],
    token_types: [u32; 16],
    merges: &[&str],
    transitions: &[(usize, usize)],
) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create gguf parent");
    }
    const HIDDEN: usize = 16;
    const FFN: usize = 16;
    const Q_HEADS: usize = 2;
    const KV_HEADS: usize = 1;
    const HEAD_DIM: usize = 8;
    const VOCAB: usize = 16;

    let mut emb = vec![0.0f32; VOCAB * HIDDEN];
    for r in 0..VOCAB {
        emb[r * HIDDEN + r] = 1.0;
    }
    let mut out_w = vec![0.0f32; VOCAB * HIDDEN];
    for &(from_tok, to_tok) in transitions {
        out_w[to_tok * HIDDEN + from_tok] = 10.0;
    }

    let tensors: Vec<(&str, Vec<u64>, Vec<f32>)> = vec![
        ("token_embd.weight", vec![HIDDEN as u64, VOCAB as u64], emb),
        ("output_norm.weight", vec![HIDDEN as u64], vec![1.0; HIDDEN]),
        ("output.weight", vec![HIDDEN as u64, VOCAB as u64], out_w),
        (
            "blk.0.attn_norm.weight",
            vec![HIDDEN as u64],
            vec![1.0; HIDDEN],
        ),
        (
            "blk.0.attn_q.weight",
            vec![HIDDEN as u64, (Q_HEADS * HEAD_DIM) as u64],
            vec![0.0; HIDDEN * Q_HEADS * HEAD_DIM],
        ),
        (
            "blk.0.attn_k.weight",
            vec![HIDDEN as u64, (KV_HEADS * HEAD_DIM) as u64],
            vec![0.0; HIDDEN * KV_HEADS * HEAD_DIM],
        ),
        (
            "blk.0.attn_v.weight",
            vec![HIDDEN as u64, (KV_HEADS * HEAD_DIM) as u64],
            vec![0.0; HIDDEN * KV_HEADS * HEAD_DIM],
        ),
        (
            "blk.0.attn_output.weight",
            vec![(Q_HEADS * HEAD_DIM) as u64, HIDDEN as u64],
            vec![0.0; Q_HEADS * HEAD_DIM * HIDDEN],
        ),
        (
            "blk.0.attn_q_norm.weight",
            vec![HEAD_DIM as u64],
            vec![1.0; HEAD_DIM],
        ),
        (
            "blk.0.attn_k_norm.weight",
            vec![HEAD_DIM as u64],
            vec![1.0; HEAD_DIM],
        ),
        (
            "blk.0.ffn_norm.weight",
            vec![HIDDEN as u64],
            vec![1.0; HIDDEN],
        ),
        (
            "blk.0.ffn_gate.weight",
            vec![HIDDEN as u64, FFN as u64],
            vec![0.0; HIDDEN * FFN],
        ),
        (
            "blk.0.ffn_up.weight",
            vec![HIDDEN as u64, FFN as u64],
            vec![0.0; HIDDEN * FFN],
        ),
        (
            "blk.0.ffn_down.weight",
            vec![FFN as u64, HIDDEN as u64],
            vec![0.0; FFN * HIDDEN],
        ),
    ];

    let mut hdr = Vec::new();
    let push_str = |buf: &mut Vec<u8>, s: &str| {
        buf.extend_from_slice(&(s.len() as u64).to_le_bytes());
        buf.extend_from_slice(s.as_bytes());
    };
    let push_kv_str = |buf: &mut Vec<u8>, k: &str, v: &str| {
        push_str(buf, k);
        buf.extend_from_slice(&8u32.to_le_bytes());
        push_str(buf, v);
    };
    let push_kv_u32 = |buf: &mut Vec<u8>, k: &str, v: u32| {
        push_str(buf, k);
        buf.extend_from_slice(&4u32.to_le_bytes());
        buf.extend_from_slice(&v.to_le_bytes());
    };
    let push_kv_f32 = |buf: &mut Vec<u8>, k: &str, v: f32| {
        push_str(buf, k);
        buf.extend_from_slice(&6u32.to_le_bytes());
        buf.extend_from_slice(&v.to_le_bytes());
    };

    hdr.extend_from_slice(b"GGUF");
    hdr.extend_from_slice(&3u32.to_le_bytes());
    hdr.extend_from_slice(&(tensors.len() as u64).to_le_bytes());
    hdr.extend_from_slice(&14u64.to_le_bytes());

    push_kv_str(&mut hdr, "general.architecture", "qwen3");
    push_kv_u32(&mut hdr, "qwen3.block_count", 1);
    push_kv_u32(&mut hdr, "qwen3.embedding_length", HIDDEN as u32);
    push_kv_u32(&mut hdr, "qwen3.attention.head_count", Q_HEADS as u32);
    push_kv_u32(&mut hdr, "qwen3.attention.head_count_kv", KV_HEADS as u32);
    push_kv_u32(&mut hdr, "qwen3.attention.key_length", HEAD_DIM as u32);
    push_kv_u32(&mut hdr, "qwen3.context_length", 128);
    push_kv_f32(&mut hdr, "qwen3.rope.freq_base", 10_000.0);
    push_kv_f32(&mut hdr, "qwen3.attention.layer_norm_rms_epsilon", 1e-6);
    push_kv_u32(&mut hdr, "tokenizer.ggml.eos_token_id", 11);

    push_str(&mut hdr, "tokenizer.ggml.tokens");
    hdr.extend_from_slice(&9u32.to_le_bytes());
    hdr.extend_from_slice(&8u32.to_le_bytes());
    hdr.extend_from_slice(&(VOCAB as u64).to_le_bytes());
    for tok in vocab {
        push_str(&mut hdr, tok);
    }

    push_str(&mut hdr, "tokenizer.ggml.token_type");
    hdr.extend_from_slice(&9u32.to_le_bytes());
    hdr.extend_from_slice(&4u32.to_le_bytes());
    hdr.extend_from_slice(&(VOCAB as u64).to_le_bytes());
    for ty in token_types {
        hdr.extend_from_slice(&ty.to_le_bytes());
    }

    push_str(&mut hdr, "tokenizer.ggml.merges");
    hdr.extend_from_slice(&9u32.to_le_bytes());
    hdr.extend_from_slice(&8u32.to_le_bytes());
    hdr.extend_from_slice(&(merges.len() as u64).to_le_bytes());
    for m in merges {
        push_str(&mut hdr, m);
    }

    push_kv_str(&mut hdr, "tokenizer.ggml.model", "gpt2");

    let mut data = Vec::new();
    let mut offsets = Vec::with_capacity(tensors.len());
    for (_, _, values) in &tensors {
        let align = 32usize;
        let rem = data.len() % align;
        if rem != 0 {
            data.resize(data.len() + (align - rem), 0);
        }
        offsets.push(data.len() as u64);
        for v in values {
            data.extend_from_slice(&v.to_le_bytes());
        }
    }
    for ((name, dims, _), offset) in tensors.iter().zip(offsets.iter()) {
        push_str(&mut hdr, name);
        hdr.extend_from_slice(&(dims.len() as u32).to_le_bytes());
        for d in dims {
            hdr.extend_from_slice(&d.to_le_bytes());
        }
        hdr.extend_from_slice(&0u32.to_le_bytes());
        hdr.extend_from_slice(&offset.to_le_bytes());
    }
    let align = 32usize;
    let rem = hdr.len() % align;
    if rem != 0 {
        hdr.resize(hdr.len() + (align - rem), 0);
    }
    hdr.extend_from_slice(&data);
    fs::write(path, hdr).expect("write custom markov gguf");
}

#[test]
fn control_token_guards_drop_orphan_close_duplicate_open_and_bpe_split_close_fallback() {
    let dir = TempDirGuard::new("maka-control-token-guards");
    let std_vocab: [&str; 16] = [
        "hello",
        "world",
        "!",
        "Ċ",
        "ĊĊ",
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
    let std_types: [u32; 16] = [1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 3, 3, 3, 3, 3];
    let msgs = vec![
        ChatMessage {
            role: "system",
            content: "ok".into(),
        },
        ChatMessage {
            role: "user",
            content: "a".into(),
        },
    ];

    // 1. Orphan </think> when not inside think (both disable_thinking=true and false):
    //    "ĊĊ"(4) / "Ċ"(3) -> "</think>"(15) -> "ok"(10) -> EOS(11).
    let orphan_gguf = dir.path().join("orphan_close.gguf");
    write_custom_markov_qwen3_gguf(
        &orphan_gguf,
        std_vocab,
        std_types,
        &["Ċ Ċ"],
        &[(4, 15), (3, 15), (15, 10), (10, 11)],
    );
    let orphan_model =
        LoadedQwen3Model::load_from_gguf(&orphan_gguf, Device::Cpu, LocalAccelerationMode::Cpu)
            .expect("load orphan gguf");
    for disable_thinking in [true, false] {
        let mut thinking = String::new();
        let mut text = String::new();
        let sum = orphan_model
            .generate_chat_stream_events(
                &msgs,
                &GenerationOptions {
                    max_new_tokens: 16,
                    disable_thinking,
                    max_thinking_tokens: Some(8),
                    repeat_penalty: 1.0,
                    repeat_last_n: 0,
                },
                &CancellationToken::new(),
                |d| {
                    match d {
                        LocalStreamDelta::Thinking(s) => thinking.push_str(&s),
                        LocalStreamDelta::Text(s) => text.push_str(&s),
                    }
                    Ok(())
                },
            )
            .expect("orphan run");
        assert!(
            thinking.is_empty(),
            "orphan </think> must not emit Thinking"
        );
        assert_eq!(
            text, "ok",
            "orphan </think> must never leak literal tag into Text"
        );
        assert_eq!(
            sum.reasoning_tokens, 0,
            "orphan </think> must not increment reasoning_tokens"
        );
    }

    // 2. Duplicate <think> while already inside InThink:
    //    3 -> <think>(14) -> "hello"(0) -> duplicate <think>(14) -> "hello"(0) ...
    //    Soft-close injects </think>(15) + "ĊĊ"(4) -> "ok"(10) -> EOS(11).
    let dup_gguf = dir.path().join("dup_open.gguf");
    write_custom_markov_qwen3_gguf(
        &dup_gguf,
        std_vocab,
        std_types,
        &["Ċ Ċ"],
        &[(3, 14), (14, 0), (0, 14), (15, 10), (4, 10), (10, 11)],
    );
    let dup_model =
        LoadedQwen3Model::load_from_gguf(&dup_gguf, Device::Cpu, LocalAccelerationMode::Cpu)
            .expect("load dup gguf");
    let mut dup_thinking = String::new();
    let mut dup_text = String::new();
    let dup_sum = dup_model
        .generate_chat_stream_events(
            &msgs,
            &GenerationOptions {
                max_new_tokens: 20,
                disable_thinking: false,
                max_thinking_tokens: Some(4),
                repeat_penalty: 1.0,
                repeat_last_n: 0,
            },
            &CancellationToken::new(),
            |d| {
                match d {
                    LocalStreamDelta::Thinking(s) => dup_thinking.push_str(&s),
                    LocalStreamDelta::Text(s) => dup_text.push_str(&s),
                }
                Ok(())
            },
        )
        .expect("dup open run");
    assert!(
        !dup_thinking.contains("<think>"),
        "duplicate <think> control token must never leak into Thinking: {dup_thinking:?}"
    );
    assert_eq!(dup_thinking, "hellohellohello");
    assert_eq!(dup_text, "ok");
    assert_eq!(dup_sum.reasoning_tokens, 4);

    // 3. BPE-split fallback when think_close_id == None:
    //    Vocab has NO dedicated "<think>" or "</think>" special tokens - only BPE pieces
    //    "<", "think", "</", ">". Soft-close encodes "</think>" via BPE and injects
    //    into KV cache before closing ThinkStreamParser so the model transitions to "ok".
    let bpe_vocab: [&str; 16] = [
        "hello",
        "<",
        "!",
        "Ċ",
        "ĊĊ",
        "think",
        "b",
        "user",
        "system",
        "assistant",
        "ok",
        "<|endoftext|>",
        "<|im_start|>",
        "<|im_end|>",
        "</",
        ">",
    ];
    let bpe_types: [u32; 16] = [1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 3, 3, 3, 1, 1];
    let bpe_gguf = dir.path().join("bpe_split_close.gguf");
    write_custom_markov_qwen3_gguf(
        &bpe_gguf,
        bpe_vocab,
        bpe_types,
        &["Ċ Ċ"],
        &[
            (3, 1),   // "Ċ" -> "<"
            (1, 5),   // "<" -> "think"
            (5, 15),  // "think" -> ">" (completes "<think>" via BPE)
            (15, 0),  // ">" -> "hello" (reasoning)
            (0, 0),   // "hello" -> "hello" (loops until thinking budget hits)
            (4, 10),  // "ĊĊ" (after BPE-encoded "</think>\n\n") -> "ok"
            (10, 11), // "ok" -> EOS
        ],
    );
    let bpe_model =
        LoadedQwen3Model::load_from_gguf(&bpe_gguf, Device::Cpu, LocalAccelerationMode::Cpu)
            .expect("load bpe split gguf");
    assert_eq!(bpe_model.tokenizer.think_open_id(), None);
    assert_eq!(bpe_model.tokenizer.think_close_id(), None);
    assert!(
        !bpe_model.tokenizer.encode("</think>").is_empty(),
        "BPE fallback must encode </think>"
    );

    let mut bpe_thinking = String::new();
    let mut bpe_text = String::new();
    let bpe_sum = bpe_model
        .generate_chat_stream_events(
            &msgs,
            &GenerationOptions {
                max_new_tokens: 20,
                disable_thinking: false,
                max_thinking_tokens: Some(3),
                repeat_penalty: 1.0,
                repeat_last_n: 0,
            },
            &CancellationToken::new(),
            |d| {
                match d {
                    LocalStreamDelta::Thinking(s) => bpe_thinking.push_str(&s),
                    LocalStreamDelta::Text(s) => bpe_text.push_str(&s),
                }
                Ok(())
            },
        )
        .expect("bpe split close run");
    assert_eq!(bpe_sum.stop_reason, GenerationStopReason::Stop);
    assert_eq!(bpe_sum.reasoning_tokens, 3);
    assert_eq!(bpe_thinking, "hellohello");
    assert_eq!(bpe_text, "ok");
}

/// Real-weight E2E benchmark for multi-turn prefix KV cache TTFT speedup and
/// Qwen3 `<think>...</think>` reasoning separation on Metal GPU and CPU.
///
/// Run manually with a verified local GGUF file:
/// `MAKA_LOCAL_BENCH_GGUF=/tmp/maka-p3-bench/Qwen3-0.6B-Q4_K_M.gguf cargo test --release --locked -p maka-model --lib real_qwen3_multiturn_prefix_cache_and_thinking_benchmark -- --ignored --nocapture`
#[test]
#[ignore = "Requires locally downloaded Qwen3 GGUF weight set via MAKA_LOCAL_BENCH_GGUF"]
fn real_qwen3_multiturn_prefix_cache_and_thinking_benchmark() {
    let gguf_path = PathBuf::from(
        std::env::var("MAKA_LOCAL_BENCH_GGUF")
            .expect("Set MAKA_LOCAL_BENCH_GGUF to a verified local Qwen3 GGUF path"),
    );
    assert!(gguf_path.is_file(), "GGUF missing: {}", gguf_path.display());

    let system_prompt = "You are Maka's built-in on-device assistant running in pure Rust with Candle.         Always answer concisely and accurately in 1-2 sentences.         Follow these style guidelines: (1) preserve exact technical terms such as Candle, Metal GPU, GGUF,         KV Cache, RoPE, and Qwen3; (2) keep explanations concrete and grounded in computer architecture;         (3) avoid filler intros; (4) when asked follow-up questions, build directly on prior turns in the conversation.";

    let turn1 = vec![
        ChatMessage {
            role: "system",
            content: system_prompt.into(),
        },
        ChatMessage {
            role: "user",
            content: "What is a KV cache in transformer inference?".into(),
        },
    ];
    let turn2 = vec![
        ChatMessage {
            role: "system",
            content: system_prompt.into(),
        },
        ChatMessage {
            role: "user",
            content: "What is a KV cache in transformer inference?".into(),
        },
        ChatMessage {
            role: "assistant",
            content: "A KV cache stores previously computed key and value attention tensors for earlier tokens so decoding only computes attention for new tokens.".into(),
        },
        ChatMessage {
            role: "user",
            content: "How does prefix KV cache reuse speed up multi-turn chats?".into(),
        },
    ];
    let turn3 = vec![
        ChatMessage {
            role: "system",
            content: system_prompt.into(),
        },
        ChatMessage {
            role: "user",
            content: "What is a KV cache in transformer inference?".into(),
        },
        ChatMessage {
            role: "assistant",
            content: "A KV cache stores previously computed key and value attention tensors for earlier tokens so decoding only computes attention for new tokens.".into(),
        },
        ChatMessage {
            role: "user",
            content: "How does prefix KV cache reuse speed up multi-turn chats?".into(),
        },
        ChatMessage {
            role: "assistant",
            content: "Prefix KV cache reuse retains the cached key/value tensors for the unchanged system prompt and earlier turns, so the next turn only prefills newly appended tokens.".into(),
        },
        ChatMessage {
            role: "user",
            content: "What must happen if the conversation branches or the user edits an earlier turn?".into(),
        },
    ];

    let off_opts = GenerationOptions {
        max_new_tokens: 48,
        disable_thinking: true,
        max_thinking_tokens: None,
        repeat_penalty: 1.08,
        repeat_last_n: 64,
    };

    let run_backend = |label: &str, device: Device, mode: LocalAccelerationMode| {
        let warm = LoadedQwen3Model::load_from_gguf(&gguf_path, device.clone(), mode)
            .expect("load warm real gguf");
        let cold = LoadedQwen3Model::load_from_gguf(&gguf_path, device, mode)
            .expect("load cold real gguf");
        cold.set_prefix_cache_max_bytes(0);

        println!("=== Multi-turn Prefix KV Benchmark ({label}, accel={mode:?}) ===");
        for (idx, msgs) in [&turn1, &turn2, &turn3].iter().enumerate() {
            let t_cold = std::time::Instant::now();
            let mut cold_ttft = None;
            let mut cold_out = String::new();
            let cold_sum = cold
                .generate_chat_stream(msgs, &off_opts, &CancellationToken::new(), |d| {
                    if cold_ttft.is_none() && !d.is_empty() {
                        cold_ttft = Some(t_cold.elapsed().as_secs_f64() * 1000.0);
                    }
                    cold_out.push_str(d);
                    Ok(())
                })
                .expect("cold turn");

            let t_warm = std::time::Instant::now();
            let mut warm_ttft = None;
            let mut warm_out = String::new();
            let warm_sum = warm
                .generate_chat_stream(msgs, &off_opts, &CancellationToken::new(), |d| {
                    if warm_ttft.is_none() && !d.is_empty() {
                        warm_ttft = Some(t_warm.elapsed().as_secs_f64() * 1000.0);
                    }
                    warm_out.push_str(d);
                    Ok(())
                })
                .expect("warm turn");

            println!(
                "  Turn {}: in={} cached={} | cold_ttft={:.1}ms warm_ttft={:.1}ms | exact_match={}",
                idx + 1,
                warm_sum.input_tokens,
                warm_sum.cached_input_tokens,
                cold_ttft.unwrap_or(-1.0),
                warm_ttft.unwrap_or(-1.0),
                warm_out == cold_out,
            );
            assert_eq!(warm_sum.input_tokens, cold_sum.input_tokens);
            assert_eq!(warm_sum.output_tokens, cold_sum.output_tokens);
            assert_eq!(
                warm_out,
                cold_out,
                "[{label}] turn {} output mismatch",
                idx + 1
            );
            if idx > 0 {
                assert!(warm_sum.cached_input_tokens > 0);
            }
        }

        // Verify real Qwen3 <think>...</think> separation with Low thinking budget.
        let think_msgs = vec![
            ChatMessage {
                role: "system",
                content: "You are a concise math assistant.".into(),
            },
            ChatMessage {
                role: "user",
                content: "What is 17 * 23? Answer briefly.".into(),
            },
        ];
        let think_opts = GenerationOptions {
            max_new_tokens: 256,
            disable_thinking: false,
            max_thinking_tokens: Some(128),
            repeat_penalty: 1.08,
            repeat_last_n: 64,
        };
        let mut thinking = String::new();
        let mut answer = String::new();
        let t_think = std::time::Instant::now();
        let think_sum = warm
            .generate_chat_stream_events(&think_msgs, &think_opts, &CancellationToken::new(), |d| {
                match d {
                    LocalStreamDelta::Thinking(s) => thinking.push_str(&s),
                    LocalStreamDelta::Text(s) => answer.push_str(&s),
                }
                Ok(())
            })
            .expect("thinking generation");
        println!(
            "  [Thinking E2E {label}] in={} out={} reasoning={} stop={:?} total={:.2}s
    thinking({} chars): {}
    answer({} chars): {}",
            think_sum.input_tokens,
            think_sum.output_tokens,
            think_sum.reasoning_tokens,
            think_sum.stop_reason,
            t_think.elapsed().as_secs_f64(),
            thinking.chars().count(),
            thinking.replace('\n', " "),
            answer.chars().count(),
            answer.replace('\n', " "),
        );
        assert!(
            think_sum.reasoning_tokens > 0,
            "expected real Qwen3 reasoning tokens"
        );
        assert!(
            !thinking.trim().is_empty(),
            "expected non-empty Thinking block"
        );
        assert!(
            !answer.trim().is_empty(),
            "expected non-empty final Text block"
        );
        assert!(!answer.contains("<think>") && !answer.contains("</think>"));
    };

    let (pref_dev, pref_mode) = super::select_device();
    run_backend("Metal/Preferred", pref_dev, pref_mode);
    run_backend("CPU", Device::Cpu, LocalAccelerationMode::Cpu);
}
