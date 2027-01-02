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

//! On-demand voice runtime and model asset registry and manager.
//!
//! Manages downloadable voice assets (MIT Silero VAD weights, dynamically loaded
//! ONNX Runtime shared libraries, and future Apache-2.0 local ASR weights) inside
//! Maka's application data directory so no binary weights or inference runtimes
//! are bundled into Git or the main installer.
//!
//! Security and durability guarantees:
//! - Strict ASF Category A license allowlist on catalog entries (rejects GPL/AGPL)
//! - HTTPS-only default trust boundary rejecting loopback, private, link-local,
//!   unspecified, multicast, and cross-origin redirect targets
//! - Path traversal, Windows reserved device name, and symlink escape protection
//!   (including Unix `O_NOFOLLOW | O_NONBLOCK` on opens and `create_new` staging)
//! - Off-executor blocking file I/O into a unique `.staging/` tempfile with
//!   incremental SHA-256 verification, byte ceiling enforcement, `sync_all()`,
//!   and atomic replacement (with rollback-safe backup swap on Windows)
//! - In-flight staging tracking so `cleanup_staging()` never deletes active downloads
//! - RAII cleanup on cancellation, stream failure, checksum mismatch, or drop

use super::is_loopback_url;
use futures_util::future::BoxFuture;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub const SILERO_VAD_V5_ASSET_ID: &str = "silero-vad-v5";
pub const SILERO_VAD_V5_RELATIVE_PATH: &str = "vad/silero-vad-v5/silero_vad.onnx";
pub const SILERO_VAD_V5_VERSION: &str = "5.1.2";
pub const SILERO_VAD_V5_LICENSE: &str = "MIT";
/// Pinned official `snakers4/silero-vad` v5.1.2 ONNX weights (MIT license).
pub const SILERO_VAD_V5_URL: &str = "https://raw.githubusercontent.com/snakers4/silero-vad/6478567951ae5c9979ad7b234185b5515f4be7a1/src/silero_vad/data/silero_vad.onnx";
pub const SILERO_VAD_V5_SHA256: &str =
    "2623a2953f6ff3d2c1e61740c6cdb7168133479b267dfef114a4a3cc5bdd788f";
pub const SILERO_VAD_V5_BYTES: u64 = 2_327_524;

pub const WHISPER_BASE_INT8_MODEL_ID: &str = "whisper-base-int8";
pub const WHISPER_BASE_INT8_VERSION: &str = "openai-whisper-base-int8-bb53ee20";
pub const WHISPER_BASE_INT8_LICENSE: &str = "MIT";

pub const WHISPER_BASE_INT8_ENCODER_ASSET_ID: &str = "whisper-base-int8-encoder";
pub const WHISPER_BASE_INT8_ENCODER_RELATIVE_PATH: &str =
    "asr/whisper-base-int8/base-encoder.int8.onnx";
/// Pinned OpenAI Whisper Base INT8 encoder ONNX export (MIT weights, Apache-2.0 export).
pub const WHISPER_BASE_INT8_ENCODER_URL: &str = "https://huggingface.co/csukuangfj/sherpa-onnx-whisper-base/resolve/bb53ee204431c90d314c1cc08d28d23e5b7927cc/base-encoder.int8.onnx";
pub const WHISPER_BASE_INT8_ENCODER_SHA256: &str =
    "0b8fb1304b6109976038efff5ace81720e00386f3ff6b54ee8c75291ca0a1e11";
pub const WHISPER_BASE_INT8_ENCODER_BYTES: u64 = 29_120_534;

pub const WHISPER_BASE_INT8_DECODER_ASSET_ID: &str = "whisper-base-int8-decoder";
pub const WHISPER_BASE_INT8_DECODER_RELATIVE_PATH: &str =
    "asr/whisper-base-int8/base-decoder.int8.onnx";
/// Pinned OpenAI Whisper Base INT8 decoder ONNX export (MIT weights, Apache-2.0 export).
pub const WHISPER_BASE_INT8_DECODER_URL: &str = "https://huggingface.co/csukuangfj/sherpa-onnx-whisper-base/resolve/bb53ee204431c90d314c1cc08d28d23e5b7927cc/base-decoder.int8.onnx";
pub const WHISPER_BASE_INT8_DECODER_SHA256: &str =
    "9759d217388a01b3a4c7c15533201067b48ae819c4daafc8624e64b9409dc02d";
pub const WHISPER_BASE_INT8_DECODER_BYTES: u64 = 130_672_026;

pub const WHISPER_BASE_INT8_TOKENS_ASSET_ID: &str = "whisper-base-int8-tokens";
pub const WHISPER_BASE_INT8_TOKENS_RELATIVE_PATH: &str = "asr/whisper-base-int8/base-tokens.txt";
/// Pinned OpenAI Whisper Base token vocabulary (MIT weights, Apache-2.0 export).
pub const WHISPER_BASE_INT8_TOKENS_URL: &str = "https://huggingface.co/csukuangfj/sherpa-onnx-whisper-base/resolve/bb53ee204431c90d314c1cc08d28d23e5b7927cc/base-tokens.txt";
pub const WHISPER_BASE_INT8_TOKENS_SHA256: &str =
    "b34b360dbb493e781e479794586d661700670d65564001f23024971d1f2fa126";
pub const WHISPER_BASE_INT8_TOKENS_BYTES: u64 = 816_730;

pub const WHISPER_BASE_INT8_ASSET_IDS: &[&str] = &[
    WHISPER_BASE_INT8_ENCODER_ASSET_ID,
    WHISPER_BASE_INT8_DECODER_ASSET_ID,
    WHISPER_BASE_INT8_TOKENS_ASSET_ID,
];

pub const WHISPER_SMALL_INT8_MODEL_ID: &str = "whisper-small-int8";
pub const WHISPER_SMALL_INT8_VERSION: &str = "openai-whisper-small-int8-8f3c18b3";
pub const WHISPER_SMALL_INT8_LICENSE: &str = "MIT";

pub const WHISPER_SMALL_INT8_ENCODER_ASSET_ID: &str = "whisper-small-int8-encoder";
pub const WHISPER_SMALL_INT8_ENCODER_RELATIVE_PATH: &str =
    "asr/whisper-small-int8/small-encoder.int8.onnx";
/// Pinned OpenAI Whisper Small INT8 encoder ONNX export (MIT weights, Apache-2.0 export).
pub const WHISPER_SMALL_INT8_ENCODER_URL: &str = "https://huggingface.co/csukuangfj/sherpa-onnx-whisper-small/resolve/8f3c18b358db4d1f2fc1eae49d75cd20989e4309/small-encoder.int8.onnx";
pub const WHISPER_SMALL_INT8_ENCODER_SHA256: &str =
    "4cbe7b22fa9026b843b60a68640c747de05bafb1a11b57edc0e66c232d9f33a9";
pub const WHISPER_SMALL_INT8_ENCODER_BYTES: u64 = 112_442_483;

pub const WHISPER_SMALL_INT8_DECODER_ASSET_ID: &str = "whisper-small-int8-decoder";
pub const WHISPER_SMALL_INT8_DECODER_RELATIVE_PATH: &str =
    "asr/whisper-small-int8/small-decoder.int8.onnx";
/// Pinned OpenAI Whisper Small INT8 decoder ONNX export (MIT weights, Apache-2.0 export).
pub const WHISPER_SMALL_INT8_DECODER_URL: &str = "https://huggingface.co/csukuangfj/sherpa-onnx-whisper-small/resolve/8f3c18b358db4d1f2fc1eae49d75cd20989e4309/small-decoder.int8.onnx";
pub const WHISPER_SMALL_INT8_DECODER_SHA256: &str =
    "acad50b5c782696e91b55914cc5ab4f756f1532f76e22aa6fc615f39fb69a8ee";
pub const WHISPER_SMALL_INT8_DECODER_BYTES: u64 = 262_226_114;

pub const WHISPER_SMALL_INT8_TOKENS_ASSET_ID: &str = "whisper-small-int8-tokens";
pub const WHISPER_SMALL_INT8_TOKENS_RELATIVE_PATH: &str = "asr/whisper-small-int8/small-tokens.txt";
/// Pinned OpenAI Whisper Small token vocabulary (MIT weights, Apache-2.0 export).
pub const WHISPER_SMALL_INT8_TOKENS_URL: &str = "https://huggingface.co/csukuangfj/sherpa-onnx-whisper-small/resolve/8f3c18b358db4d1f2fc1eae49d75cd20989e4309/small-tokens.txt";
pub const WHISPER_SMALL_INT8_TOKENS_SHA256: &str =
    "b34b360dbb493e781e479794586d661700670d65564001f23024971d1f2fa126";
pub const WHISPER_SMALL_INT8_TOKENS_BYTES: u64 = 816_730;

pub const WHISPER_SMALL_INT8_ASSET_IDS: &[&str] = &[
    WHISPER_SMALL_INT8_ENCODER_ASSET_ID,
    WHISPER_SMALL_INT8_DECODER_ASSET_ID,
    WHISPER_SMALL_INT8_TOKENS_ASSET_ID,
];

pub const QWEN3_ASR_0_6B_Q8_MODEL_ID: &str = "qwen3-asr-0.6b-q8";
pub const QWEN3_ASR_0_6B_VERSION: &str = "qwen3-asr-0.6b-5eb14417";
pub const QWEN3_ASR_0_6B_LICENSE: &str = "Apache-2.0";

/// Locally derived Q8_0 GGUF quantization cache built atomically from verified
/// official `Qwen/Qwen3-ASR-0.6B` safetensors weights on Apple Silicon Metal.
pub const QWEN3_ASR_0_6B_Q8_GGUF_RELATIVE_PATH: &str =
    "asr/qwen3-asr-0.6b/qwen3-asr-0.6b-q8_0.gguf";
/// Sidecar SHA-256 digest recorded atomically when the derived Q8_0 GGUF is published.
pub const QWEN3_ASR_0_6B_Q8_GGUF_SHA256_RELATIVE_PATH: &str =
    "asr/qwen3-asr-0.6b/qwen3-asr-0.6b-q8_0.gguf.sha256";

pub const QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID: &str = "qwen3-asr-0.6b-weights";
pub const QWEN3_ASR_0_6B_WEIGHTS_RELATIVE_PATH: &str = "asr/qwen3-asr-0.6b/model.safetensors";
/// Pinned official `Qwen/Qwen3-ASR-0.6B` BF16 safetensors weights (Apache-2.0).
pub const QWEN3_ASR_0_6B_WEIGHTS_URL: &str = "https://huggingface.co/Qwen/Qwen3-ASR-0.6B/resolve/5eb144179a02acc5e5ba31e748d22b0cf3e303b0/model.safetensors";
pub const QWEN3_ASR_0_6B_WEIGHTS_SHA256: &str =
    "79d6cbd4c98c7bbffe9db2edac07f56cd6637d0d5944b27f6c2b8353840323ea";
pub const QWEN3_ASR_0_6B_WEIGHTS_BYTES: u64 = 1_876_091_704;

pub const QWEN3_ASR_0_6B_CONFIG_ASSET_ID: &str = "qwen3-asr-0.6b-config";
pub const QWEN3_ASR_0_6B_CONFIG_RELATIVE_PATH: &str = "asr/qwen3-asr-0.6b/config.json";
/// Pinned official `Qwen/Qwen3-ASR-0.6B` model config (Apache-2.0).
pub const QWEN3_ASR_0_6B_CONFIG_URL: &str = "https://huggingface.co/Qwen/Qwen3-ASR-0.6B/resolve/5eb144179a02acc5e5ba31e748d22b0cf3e303b0/config.json";
pub const QWEN3_ASR_0_6B_CONFIG_SHA256: &str =
    "76d3ae4601ce939830b2517f4a6cadb86cc51316c3900af6b020b051c21a478c";
pub const QWEN3_ASR_0_6B_CONFIG_BYTES: u64 = 6_193;

pub const QWEN3_ASR_0_6B_VOCAB_ASSET_ID: &str = "qwen3-asr-0.6b-vocab";
pub const QWEN3_ASR_0_6B_VOCAB_RELATIVE_PATH: &str = "asr/qwen3-asr-0.6b/vocab.json";
/// Pinned official `Qwen/Qwen3-ASR-0.6B` byte-level BPE vocabulary (Apache-2.0).
pub const QWEN3_ASR_0_6B_VOCAB_URL: &str = "https://huggingface.co/Qwen/Qwen3-ASR-0.6B/resolve/5eb144179a02acc5e5ba31e748d22b0cf3e303b0/vocab.json";
pub const QWEN3_ASR_0_6B_VOCAB_SHA256: &str =
    "ca10d7e9fb3ed18575dd1e277a2579c16d108e32f27439684afa0e10b1440910";
pub const QWEN3_ASR_0_6B_VOCAB_BYTES: u64 = 2_776_833;

pub const QWEN3_ASR_0_6B_MERGES_ASSET_ID: &str = "qwen3-asr-0.6b-merges";
pub const QWEN3_ASR_0_6B_MERGES_RELATIVE_PATH: &str = "asr/qwen3-asr-0.6b/merges.txt";
/// Pinned official `Qwen/Qwen3-ASR-0.6B` byte-level BPE merges (Apache-2.0).
pub const QWEN3_ASR_0_6B_MERGES_URL: &str = "https://huggingface.co/Qwen/Qwen3-ASR-0.6B/resolve/5eb144179a02acc5e5ba31e748d22b0cf3e303b0/merges.txt";
pub const QWEN3_ASR_0_6B_MERGES_SHA256: &str =
    "8831e4f1a044471340f7c0a83d7bd71306a5b867e95fd870f74d0c5308a904d5";
pub const QWEN3_ASR_0_6B_MERGES_BYTES: u64 = 1_671_853;

pub const QWEN3_ASR_0_6B_WEIGHTS_ASSET_IDS: &[&str] = &[QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID];

pub const QWEN3_ASR_0_6B_ASSET_IDS: &[&str] = &[
    QWEN3_ASR_0_6B_CONFIG_ASSET_ID,
    QWEN3_ASR_0_6B_VOCAB_ASSET_ID,
    QWEN3_ASR_0_6B_MERGES_ASSET_ID,
    QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID,
];

pub const QWEN3_ASR_1_7B_Q8_MODEL_ID: &str = "qwen3-asr-1.7b-q8";
pub const QWEN3_ASR_1_7B_VERSION: &str = "qwen3-asr-1.7b-7278e1e7";
pub const QWEN3_ASR_1_7B_LICENSE: &str = "Apache-2.0";

pub const QWEN3_ASR_1_7B_Q8_GGUF_RELATIVE_PATH: &str =
    "asr/qwen3-asr-1.7b/qwen3-asr-1.7b-q8_0.gguf";
pub const QWEN3_ASR_1_7B_Q8_GGUF_SHA256_RELATIVE_PATH: &str =
    "asr/qwen3-asr-1.7b/qwen3-asr-1.7b-q8_0.gguf.sha256";

pub const QWEN3_ASR_1_7B_WEIGHTS_1_ASSET_ID: &str = "qwen3-asr-1.7b-weights-1";
pub const QWEN3_ASR_1_7B_WEIGHTS_1_RELATIVE_PATH: &str =
    "asr/qwen3-asr-1.7b/model-00001-of-00002.safetensors";
pub const QWEN3_ASR_1_7B_WEIGHTS_1_URL: &str = "https://huggingface.co/Qwen/Qwen3-ASR-1.7B/resolve/7278e1e70fe206f11671096ffdd38061171dd6e5/model-00001-of-00002.safetensors";
pub const QWEN3_ASR_1_7B_WEIGHTS_1_SHA256: &str =
    "a4cd1f1a04d90b757dc7f7dd26254e69a013b19e80efe590a83c6a3bde8608d6";
pub const QWEN3_ASR_1_7B_WEIGHTS_1_BYTES: u64 = 4_220_320_824;

pub const QWEN3_ASR_1_7B_WEIGHTS_2_ASSET_ID: &str = "qwen3-asr-1.7b-weights-2";
pub const QWEN3_ASR_1_7B_WEIGHTS_2_RELATIVE_PATH: &str =
    "asr/qwen3-asr-1.7b/model-00002-of-00002.safetensors";
pub const QWEN3_ASR_1_7B_WEIGHTS_2_URL: &str = "https://huggingface.co/Qwen/Qwen3-ASR-1.7B/resolve/7278e1e70fe206f11671096ffdd38061171dd6e5/model-00002-of-00002.safetensors";
pub const QWEN3_ASR_1_7B_WEIGHTS_2_SHA256: &str =
    "6e0b9d9e09e2e0238e7ef3cc8a484ab387e91b90f1900bedf88bc92d7929ccfc";
pub const QWEN3_ASR_1_7B_WEIGHTS_2_BYTES: u64 = 478_200_688;

pub const QWEN3_ASR_1_7B_CONFIG_ASSET_ID: &str = "qwen3-asr-1.7b-config";
pub const QWEN3_ASR_1_7B_CONFIG_RELATIVE_PATH: &str = "asr/qwen3-asr-1.7b/config.json";
pub const QWEN3_ASR_1_7B_CONFIG_URL: &str = "https://huggingface.co/Qwen/Qwen3-ASR-1.7B/resolve/7278e1e70fe206f11671096ffdd38061171dd6e5/config.json";
pub const QWEN3_ASR_1_7B_CONFIG_SHA256: &str =
    "2e74a751548b8ad7d7526d29365ad8144c345d8b412b1152d25dc6698452712f";
pub const QWEN3_ASR_1_7B_CONFIG_BYTES: u64 = 6_194;

pub const QWEN3_ASR_1_7B_VOCAB_ASSET_ID: &str = "qwen3-asr-1.7b-vocab";
pub const QWEN3_ASR_1_7B_VOCAB_RELATIVE_PATH: &str = "asr/qwen3-asr-1.7b/vocab.json";
pub const QWEN3_ASR_1_7B_VOCAB_URL: &str = "https://huggingface.co/Qwen/Qwen3-ASR-1.7B/resolve/7278e1e70fe206f11671096ffdd38061171dd6e5/vocab.json";
pub const QWEN3_ASR_1_7B_VOCAB_SHA256: &str =
    "ca10d7e9fb3ed18575dd1e277a2579c16d108e32f27439684afa0e10b1440910";
pub const QWEN3_ASR_1_7B_VOCAB_BYTES: u64 = 2_776_833;

pub const QWEN3_ASR_1_7B_MERGES_ASSET_ID: &str = "qwen3-asr-1.7b-merges";
pub const QWEN3_ASR_1_7B_MERGES_RELATIVE_PATH: &str = "asr/qwen3-asr-1.7b/merges.txt";
pub const QWEN3_ASR_1_7B_MERGES_URL: &str = "https://huggingface.co/Qwen/Qwen3-ASR-1.7B/resolve/7278e1e70fe206f11671096ffdd38061171dd6e5/merges.txt";
pub const QWEN3_ASR_1_7B_MERGES_SHA256: &str =
    "8831e4f1a044471340f7c0a83d7bd71306a5b867e95fd870f74d0c5308a904d5";
pub const QWEN3_ASR_1_7B_MERGES_BYTES: u64 = 1_671_853;

pub const QWEN3_ASR_1_7B_WEIGHTS_ASSET_IDS: &[&str] = &[
    QWEN3_ASR_1_7B_WEIGHTS_1_ASSET_ID,
    QWEN3_ASR_1_7B_WEIGHTS_2_ASSET_ID,
];

pub const QWEN3_ASR_1_7B_ASSET_IDS: &[&str] = &[
    QWEN3_ASR_1_7B_CONFIG_ASSET_ID,
    QWEN3_ASR_1_7B_VOCAB_ASSET_ID,
    QWEN3_ASR_1_7B_MERGES_ASSET_ID,
    QWEN3_ASR_1_7B_WEIGHTS_1_ASSET_ID,
    QWEN3_ASR_1_7B_WEIGHTS_2_ASSET_ID,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Qwen3DerivedGgufSpec {
    pub model_id: &'static str,
    pub gguf_rel_path: &'static str,
    pub gguf_sha256_rel_path: &'static str,
    pub config_asset_id: &'static str,
    pub vocab_asset_id: &'static str,
    pub merges_asset_id: &'static str,
    pub weight_asset_ids: &'static [&'static str],
}

pub(crate) const QWEN3_DERIVED_GGUF_SPECS: &[Qwen3DerivedGgufSpec] = &[
    Qwen3DerivedGgufSpec {
        model_id: QWEN3_ASR_0_6B_Q8_MODEL_ID,
        gguf_rel_path: QWEN3_ASR_0_6B_Q8_GGUF_RELATIVE_PATH,
        gguf_sha256_rel_path: QWEN3_ASR_0_6B_Q8_GGUF_SHA256_RELATIVE_PATH,
        config_asset_id: QWEN3_ASR_0_6B_CONFIG_ASSET_ID,
        vocab_asset_id: QWEN3_ASR_0_6B_VOCAB_ASSET_ID,
        merges_asset_id: QWEN3_ASR_0_6B_MERGES_ASSET_ID,
        weight_asset_ids: QWEN3_ASR_0_6B_WEIGHTS_ASSET_IDS,
    },
    Qwen3DerivedGgufSpec {
        model_id: QWEN3_ASR_1_7B_Q8_MODEL_ID,
        gguf_rel_path: QWEN3_ASR_1_7B_Q8_GGUF_RELATIVE_PATH,
        gguf_sha256_rel_path: QWEN3_ASR_1_7B_Q8_GGUF_SHA256_RELATIVE_PATH,
        config_asset_id: QWEN3_ASR_1_7B_CONFIG_ASSET_ID,
        vocab_asset_id: QWEN3_ASR_1_7B_VOCAB_ASSET_ID,
        merges_asset_id: QWEN3_ASR_1_7B_MERGES_ASSET_ID,
        weight_asset_ids: QWEN3_ASR_1_7B_WEIGHTS_ASSET_IDS,
    },
];

pub(crate) fn qwen3_derived_gguf_spec_for_model(
    model_id: &str,
) -> Option<&'static Qwen3DerivedGgufSpec> {
    QWEN3_DERIVED_GGUF_SPECS
        .iter()
        .find(|spec| spec.model_id == model_id)
}

pub(crate) fn qwen3_derived_gguf_spec_for_weight_asset(
    asset_id: &str,
) -> Option<&'static Qwen3DerivedGgufSpec> {
    QWEN3_DERIVED_GGUF_SPECS
        .iter()
        .find(|spec| spec.weight_asset_ids.contains(&asset_id))
}

/// Deterministic source digest stamped into derived Q8_0 GGUF headers.
/// Single-shard models preserve the raw shard SHA-256 directly; multi-shard models
/// hash the colon-joined ordered shard digests.
pub fn qwen3_combined_source_sha256(shard_shas: &[&str]) -> String {
    if shard_shas.len() == 1 {
        return shard_shas[0].to_ascii_lowercase();
    }
    let joined = shard_shas
        .iter()
        .map(|s| s.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join(":");
    hex::encode(Sha256::digest(joined.as_bytes()))
}

pub(crate) fn qwen3_expected_source_sha256(
    catalog: &VoiceAssetCatalog,
    gguf_spec: &Qwen3DerivedGgufSpec,
) -> Option<String> {
    let mut shas = Vec::with_capacity(gguf_spec.weight_asset_ids.len());
    for weight_id in gguf_spec.weight_asset_ids {
        let spec = catalog.get(weight_id)?;
        shas.push(spec.sha256.as_str());
    }
    Some(qwen3_combined_source_sha256(&shas))
}

pub const ONNX_RUNTIME_ASSET_ID: &str = "onnxruntime";
pub const ONNX_RUNTIME_VERSION: &str = "1.22.0";
pub const ONNX_RUNTIME_LICENSE: &str = "MIT";

/// Official Microsoft ONNX Runtime v1.22.0 archives and extracted libraries (MIT license).
pub const ORT_MACOS_ARM64_URL: &str = "https://github.com/microsoft/onnxruntime/releases/download/v1.22.0/onnxruntime-osx-arm64-1.22.0.tgz";
pub const ORT_MACOS_ARM64_ARCHIVE_BYTES: u64 = 25_943_843;
pub const ORT_MACOS_ARM64_ARCHIVE_SHA256: &str =
    "cab6dcbd77e7ec775390e7b73a8939d45fec3379b017c7cb74f5b204c1a1cc07";
pub const ORT_MACOS_ARM64_ENTRY: &str =
    "onnxruntime-osx-arm64-1.22.0/lib/libonnxruntime.1.22.0.dylib";
pub const ORT_MACOS_ARM64_LIB_BYTES: u64 = 33_481_272;
pub const ORT_MACOS_ARM64_LIB_SHA256: &str =
    "2b885992d3d6fa4130d39ec84a80d7504ff52750027c547bb22c86165f19406a";

pub const ORT_MACOS_X64_URL: &str = "https://github.com/microsoft/onnxruntime/releases/download/v1.22.0/onnxruntime-osx-x86_64-1.22.0.tgz";
pub const ORT_MACOS_X64_ARCHIVE_BYTES: u64 = 27_889_590;
pub const ORT_MACOS_X64_ARCHIVE_SHA256: &str =
    "e4ec94a7696de74fb1b12846569aa94e499958af6ffa186022cfde16c9d617f0";
pub const ORT_MACOS_X64_ENTRY: &str =
    "onnxruntime-osx-x86_64-1.22.0/lib/libonnxruntime.1.22.0.dylib";
pub const ORT_MACOS_X64_LIB_BYTES: u64 = 37_411_816;
pub const ORT_MACOS_X64_LIB_SHA256: &str =
    "283e595e61cf65df7a6b1d59a1616cbd35c8b6399dd90d799d99b71a3ff83160";

pub const ORT_LINUX_X64_URL: &str = "https://github.com/microsoft/onnxruntime/releases/download/v1.22.0/onnxruntime-linux-x64-1.22.0.tgz";
pub const ORT_LINUX_X64_ARCHIVE_BYTES: u64 = 7_798_730;
pub const ORT_LINUX_X64_ARCHIVE_SHA256: &str =
    "8344d55f93d5bc5021ce342db50f62079daf39aaafb5d311a451846228be49b3";
pub const ORT_LINUX_X64_ENTRY: &str = "onnxruntime-linux-x64-1.22.0/lib/libonnxruntime.so.1.22.0";
pub const ORT_LINUX_X64_LIB_BYTES: u64 = 21_042_416;
pub const ORT_LINUX_X64_LIB_SHA256: &str =
    "3da6146e14e7b8aaec625dde11d6114c7457c87a5f93d744897da8781e35c673";

pub const ORT_LINUX_ARM64_URL: &str = "https://github.com/microsoft/onnxruntime/releases/download/v1.22.0/onnxruntime-linux-aarch64-1.22.0.tgz";
pub const ORT_LINUX_ARM64_ARCHIVE_BYTES: u64 = 6_849_865;
pub const ORT_LINUX_ARM64_ARCHIVE_SHA256: &str =
    "bb76395092d150b52c7092dc6b8f2fe4d80f0f3bf0416d2f269193e347e24702";
pub const ORT_LINUX_ARM64_ENTRY: &str =
    "onnxruntime-linux-aarch64-1.22.0/lib/libonnxruntime.so.1.22.0";
pub const ORT_LINUX_ARM64_LIB_BYTES: u64 = 17_643_256;
pub const ORT_LINUX_ARM64_LIB_SHA256: &str =
    "0afd69a0ae38c5099fd0e8604dda398ac43dee67cd9c6394b5142b19e82528de";

pub const ORT_WINDOWS_X64_URL: &str = "https://github.com/microsoft/onnxruntime/releases/download/v1.22.0/onnxruntime-win-x64-1.22.0.zip";
pub const ORT_WINDOWS_X64_ARCHIVE_BYTES: u64 = 72_368_545;
pub const ORT_WINDOWS_X64_ARCHIVE_SHA256: &str =
    "174c616efc0271194488642a72f1a514e01487da4dfe84c49296d66e40ebe0da";
pub const ORT_WINDOWS_X64_ENTRY: &str = "onnxruntime-win-x64-1.22.0/lib/onnxruntime.dll";
pub const ORT_WINDOWS_X64_LIB_BYTES: u64 = 12_418_080;
pub const ORT_WINDOWS_X64_LIB_SHA256: &str =
    "579b636403983254346a5c1d80bd28f1519cd1e284cd204f8d4ff41f8d711559";

pub const ORT_WINDOWS_ARM64_URL: &str = "https://github.com/microsoft/onnxruntime/releases/download/v1.22.0/onnxruntime-win-arm64-1.22.0.zip";
pub const ORT_WINDOWS_ARM64_ARCHIVE_BYTES: u64 = 73_055_483;
pub const ORT_WINDOWS_ARM64_ARCHIVE_SHA256: &str =
    "7008f7ff82f8e7de563a22f2b590e08e706a1289eba606b93de2b56edfb1e04b";
pub const ORT_WINDOWS_ARM64_ENTRY: &str = "onnxruntime-win-arm64-1.22.0/lib/onnxruntime.dll";
pub const ORT_WINDOWS_ARM64_LIB_BYTES: u64 = 12_679_728;
pub const ORT_WINDOWS_ARM64_LIB_SHA256: &str =
    "79281671a386ed1baab9dbdbb09fe55f99577011472e9526cf9d0b468bb6bcc7";

// Re-exported from the single source of truth in `maka_providers::builtin_local`.
pub const QWEN3_0_6B_Q4KM_ASSET_ID: &str = maka_providers::builtin_local::QWEN3_0_6B_MODEL_ID;
pub const QWEN3_0_6B_Q4KM_RELATIVE_PATH: &str =
    maka_providers::builtin_local::BUILTIN_LOCAL_MODELS[0].relative_path;
pub const QWEN3_1_7B_Q4KM_ASSET_ID: &str = maka_providers::builtin_local::QWEN3_1_7B_MODEL_ID;
pub const QWEN3_1_7B_Q4KM_RELATIVE_PATH: &str =
    maka_providers::builtin_local::BUILTIN_LOCAL_MODELS[1].relative_path;
pub const QWEN3_4B_Q4KM_ASSET_ID: &str = maka_providers::builtin_local::QWEN3_4B_MODEL_ID;
pub const QWEN3_4B_Q4KM_RELATIVE_PATH: &str =
    maka_providers::builtin_local::BUILTIN_LOCAL_MODELS[2].relative_path;

pub const STAGING_DIR_NAME: &str = ".staging";
pub const MAX_ASSET_ID_CHARS: usize = 64;
pub const MAX_RELATIVE_PATH_CHARS: usize = 256;
pub const MAX_VOICE_ASSET_BYTES: u64 = 4 * 1024 * 1024 * 1024; // 4 GiB hard ceiling
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const DEFAULT_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(1800);
const MAX_HTTP_REDIRECTS: usize = 5;
const STREAM_READ_BUFFER_BYTES: usize = 64 * 1024;

const ALLOWED_ASF_CATEGORY_A_LICENSES: &[&str] = &[
    "0BSD",
    "Apache-2.0",
    "Apache-2.0 WITH LLVM-exception",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "CC0-1.0",
    "ISC",
    "MIT",
    "MIT-0",
    "Unlicense",
    "Zlib",
];

const WINDOWS_RESERVED_DEVICE_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// High-level modality for unified local model asset management.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalModelModality {
    /// Automatic speech recognition models (Whisper, Qwen3-ASR).
    Asr,
    /// General-purpose & post-processing local language models (Qwen3 GGUF).
    Llm,
}

impl LocalModelModality {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Asr => "asr",
            Self::Llm => "llm",
        }
    }
}

/// Category of an on-demand local runtime or model asset.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceAssetKind {
    /// Neural voice activity detection weights (e.g. MIT Silero VAD v5).
    VadModel,
    /// Dynamically loaded ONNX Runtime shared library for the current platform.
    OnnxRuntime,
    /// Local speech recognition model weights (Whisper, Qwen3-ASR).
    AsrModel,
    /// Built-in local causal language model weights (Pure-Rust Candle GGUF).
    LlmModel,
}

impl VoiceAssetKind {
    /// Returns the high-level model modality for model weight assets, or `None` for shared runtimes/VAD.
    pub const fn modality(self) -> Option<LocalModelModality> {
        match self {
            Self::AsrModel => Some(LocalModelModality::Asr),
            Self::LlmModel => Some(LocalModelModality::Llm),
            Self::VadModel | Self::OnnxRuntime => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::VadModel => "vad_model",
            Self::OnnxRuntime => "onnx_runtime",
            Self::AsrModel => "asr_model",
            Self::LlmModel => "llm_model",
        }
    }
}

/// Target platform tag for platform-specific runtimes or native weights.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetPlatform {
    MacosArm64,
    MacosX64,
    LinuxX64,
    LinuxArm64,
    WindowsX64,
    WindowsArm64,
}

impl AssetPlatform {
    /// Detect the current build target platform, if supported for desktop local voice runtimes.
    pub fn current() -> Option<Self> {
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            Some(Self::MacosArm64)
        }
        #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
        {
            Some(Self::MacosX64)
        }
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        {
            Some(Self::LinuxX64)
        }
        #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
        {
            Some(Self::LinuxArm64)
        }
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        {
            Some(Self::WindowsX64)
        }
        #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
        {
            Some(Self::WindowsArm64)
        }
        #[cfg(not(any(
            all(target_os = "macos", target_arch = "aarch64"),
            all(target_os = "macos", target_arch = "x86_64"),
            all(target_os = "linux", target_arch = "x86_64"),
            all(target_os = "linux", target_arch = "aarch64"),
            all(target_os = "windows", target_arch = "x86_64"),
            all(target_os = "windows", target_arch = "aarch64"),
        )))]
        {
            None
        }
    }

    /// Resolve a supported platform from target OS and architecture identifiers.
    pub fn from_os_arch(os: &str, arch: &str) -> Option<Self> {
        match (os, arch) {
            ("macos", "aarch64") => Some(Self::MacosArm64),
            ("macos", "x86_64") => Some(Self::MacosX64),
            ("linux", "x86_64") => Some(Self::LinuxX64),
            ("linux", "aarch64") => Some(Self::LinuxArm64),
            ("windows", "x86_64") => Some(Self::WindowsX64),
            ("windows", "aarch64") => Some(Self::WindowsArm64),
            _ => None,
        }
    }

    /// Human-readable target label used in error messages.
    pub const fn label(self) -> &'static str {
        match self {
            Self::MacosArm64 => "macOS arm64 (Apple Silicon)",
            Self::MacosX64 => "macOS x64",
            Self::LinuxX64 => "Linux x64",
            Self::LinuxArm64 => "Linux arm64",
            Self::WindowsX64 => "Windows x64",
            Self::WindowsArm64 => "Windows arm64",
        }
    }

    /// Canonical dynamic library filename for ONNX Runtime on this platform.
    pub const fn onnxruntime_dylib_filename(self) -> &'static str {
        match self {
            Self::MacosArm64 | Self::MacosX64 => "libonnxruntime.dylib",
            Self::LinuxX64 | Self::LinuxArm64 => "libonnxruntime.so",
            Self::WindowsX64 | Self::WindowsArm64 => "onnxruntime.dll",
        }
    }
}

/// Canonical ONNX Runtime dynamic library filename for the host OS.
pub fn current_onnxruntime_dylib_filename() -> &'static str {
    AssetPlatform::current()
        .map(AssetPlatform::onnxruntime_dylib_filename)
        .unwrap_or("libonnxruntime.so")
}

/// Resolve Maka's default application data directory for unified local voice & LLM assets.
///
/// Delegates to the single source of truth in `maka_providers::builtin_local`.
pub fn default_voice_assets_dir() -> Option<PathBuf> {
    maka_providers::builtin_local::default_local_models_root_dir()
}

/// Archive container format for assets extracted from official upstream releases.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchiveFormat {
    TarGz,
    Zip,
}

/// Pinned single-file extraction descriptor for compressed release archives.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveExtractSpec {
    pub format: ArchiveFormat,
    /// Exact POSIX entry path inside the archive to extract.
    pub entry_path: String,
    /// Lowercase 64-char hex SHA-256 digest of the downloaded archive bytes.
    pub archive_sha256: String,
    /// Exact expected byte length of the downloaded archive.
    pub archive_expected_bytes: u64,
}

/// Declarative manifest entry for an on-demand voice model or runtime.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceAssetSpec {
    pub id: String,
    pub kind: VoiceAssetKind,
    pub display_name: String,
    pub version: String,
    /// SPDX license identifier; must be ASF Category A permissive.
    pub license: String,
    /// Relative POSIX path under the voice assets root directory.
    pub relative_path: String,
    /// Download URL (must be public `https://` by default; loopback `http://` only when explicitly permitted).
    pub download_url: String,
    /// Lowercase 64-char hex SHA-256 digest of the installed file bytes.
    pub sha256: String,
    /// Exact expected byte length of the installed asset file.
    pub expected_bytes: u64,
    /// Optional platform constraint (`None` means platform-independent weights).
    pub platform: Option<AssetPlatform>,
    /// Optional archive extraction step (when the download URL is a `.tgz` or `.zip` release).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive_extract: Option<ArchiveExtractSpec>,
}

impl VoiceAssetSpec {
    /// Validate manifest invariants fail-closed (defaulting to strict public HTTPS URLs).
    pub fn validate(&self) -> Result<(), AssetError> {
        self.validate_inner(false)
    }

    /// Validate manifest invariants while permitting loopback URLs (for local tests).
    pub fn validate_with_loopback_allowed(&self) -> Result<(), AssetError> {
        self.validate_inner(true)
    }

    fn validate_inner(&self, allow_loopback_http: bool) -> Result<(), AssetError> {
        validate_asset_id(&self.id)?;
        if self.display_name.trim().is_empty()
            || self.display_name.chars().count() > 128
            || self.display_name.chars().any(char::is_control)
        {
            return Err(AssetError::InvalidSpec(
                "display_name must be 1..=128 non-control characters".into(),
            ));
        }
        if self.version.trim().is_empty()
            || self.version.chars().count() > 64
            || self.version.chars().any(char::is_control)
        {
            return Err(AssetError::InvalidSpec(
                "version must be 1..=64 non-control characters".into(),
            ));
        }
        if !ALLOWED_ASF_CATEGORY_A_LICENSES.contains(&self.license.as_str()) {
            return Err(AssetError::DisallowedLicense {
                asset_id: self.id.clone(),
                license: self.license.clone(),
            });
        }
        validate_relative_asset_path(&self.relative_path)?;
        validate_sha256_hex(&self.sha256)?;
        if self.expected_bytes == 0 || self.expected_bytes > MAX_VOICE_ASSET_BYTES {
            return Err(AssetError::InvalidSpec(format!(
                "expected_bytes must be between 1 and {MAX_VOICE_ASSET_BYTES}"
            )));
        }
        validate_download_url(&self.download_url, allow_loopback_http)?;
        if let Some(archive) = &self.archive_extract {
            validate_relative_asset_path(&archive.entry_path)?;
            validate_sha256_hex(&archive.archive_sha256)?;
            if archive.archive_expected_bytes == 0
                || archive.archive_expected_bytes > MAX_VOICE_ASSET_BYTES
            {
                return Err(AssetError::InvalidSpec(format!(
                    "archive_expected_bytes must be between 1 and {MAX_VOICE_ASSET_BYTES}"
                )));
            }
        }
        Ok(())
    }

    /// Exact byte length expected from the download transport (archive size when compressed,
    /// otherwise the installed asset size).
    pub fn download_expected_bytes(&self) -> u64 {
        self.archive_extract
            .as_ref()
            .map(|archive| archive.archive_expected_bytes)
            .unwrap_or(self.expected_bytes)
    }

    /// Exact SHA-256 digest expected from the download transport.
    pub fn download_sha256(&self) -> &str {
        self.archive_extract
            .as_ref()
            .map(|archive| archive.archive_sha256.as_str())
            .unwrap_or(self.sha256.as_str())
    }

    /// Built-in pinned MIT Silero VAD v5.1.2 asset descriptor.
    pub fn silero_vad_v5() -> Self {
        Self {
            id: SILERO_VAD_V5_ASSET_ID.into(),
            kind: VoiceAssetKind::VadModel,
            display_name: "Silero VAD v5".into(),
            version: SILERO_VAD_V5_VERSION.into(),
            license: SILERO_VAD_V5_LICENSE.into(),
            relative_path: SILERO_VAD_V5_RELATIVE_PATH.into(),
            download_url: SILERO_VAD_V5_URL.into(),
            sha256: SILERO_VAD_V5_SHA256.into(),
            expected_bytes: SILERO_VAD_V5_BYTES,
            platform: None,
            archive_extract: None,
        }
    }

    /// Built-in pinned MIT OpenAI Whisper Base INT8 encoder descriptor.
    pub fn whisper_base_int8_encoder() -> Self {
        Self {
            id: WHISPER_BASE_INT8_ENCODER_ASSET_ID.into(),
            kind: VoiceAssetKind::AsrModel,
            display_name: "Whisper Base INT8 Encoder".into(),
            version: WHISPER_BASE_INT8_VERSION.into(),
            license: WHISPER_BASE_INT8_LICENSE.into(),
            relative_path: WHISPER_BASE_INT8_ENCODER_RELATIVE_PATH.into(),
            download_url: WHISPER_BASE_INT8_ENCODER_URL.into(),
            sha256: WHISPER_BASE_INT8_ENCODER_SHA256.into(),
            expected_bytes: WHISPER_BASE_INT8_ENCODER_BYTES,
            platform: None,
            archive_extract: None,
        }
    }

    /// Built-in pinned MIT OpenAI Whisper Base INT8 decoder descriptor.
    pub fn whisper_base_int8_decoder() -> Self {
        Self {
            id: WHISPER_BASE_INT8_DECODER_ASSET_ID.into(),
            kind: VoiceAssetKind::AsrModel,
            display_name: "Whisper Base INT8 Decoder".into(),
            version: WHISPER_BASE_INT8_VERSION.into(),
            license: WHISPER_BASE_INT8_LICENSE.into(),
            relative_path: WHISPER_BASE_INT8_DECODER_RELATIVE_PATH.into(),
            download_url: WHISPER_BASE_INT8_DECODER_URL.into(),
            sha256: WHISPER_BASE_INT8_DECODER_SHA256.into(),
            expected_bytes: WHISPER_BASE_INT8_DECODER_BYTES,
            platform: None,
            archive_extract: None,
        }
    }

    /// Built-in pinned MIT OpenAI Whisper Base token vocabulary descriptor.
    pub fn whisper_base_int8_tokens() -> Self {
        Self {
            id: WHISPER_BASE_INT8_TOKENS_ASSET_ID.into(),
            kind: VoiceAssetKind::AsrModel,
            display_name: "Whisper Base Tokens".into(),
            version: WHISPER_BASE_INT8_VERSION.into(),
            license: WHISPER_BASE_INT8_LICENSE.into(),
            relative_path: WHISPER_BASE_INT8_TOKENS_RELATIVE_PATH.into(),
            download_url: WHISPER_BASE_INT8_TOKENS_URL.into(),
            sha256: WHISPER_BASE_INT8_TOKENS_SHA256.into(),
            expected_bytes: WHISPER_BASE_INT8_TOKENS_BYTES,
            platform: None,
            archive_extract: None,
        }
    }

    /// Built-in pinned MIT OpenAI Whisper Small INT8 encoder descriptor.
    pub fn whisper_small_int8_encoder() -> Self {
        Self {
            id: WHISPER_SMALL_INT8_ENCODER_ASSET_ID.into(),
            kind: VoiceAssetKind::AsrModel,
            display_name: "Whisper Small INT8 Encoder".into(),
            version: WHISPER_SMALL_INT8_VERSION.into(),
            license: WHISPER_SMALL_INT8_LICENSE.into(),
            relative_path: WHISPER_SMALL_INT8_ENCODER_RELATIVE_PATH.into(),
            download_url: WHISPER_SMALL_INT8_ENCODER_URL.into(),
            sha256: WHISPER_SMALL_INT8_ENCODER_SHA256.into(),
            expected_bytes: WHISPER_SMALL_INT8_ENCODER_BYTES,
            platform: None,
            archive_extract: None,
        }
    }

    /// Built-in pinned MIT OpenAI Whisper Small INT8 decoder descriptor.
    pub fn whisper_small_int8_decoder() -> Self {
        Self {
            id: WHISPER_SMALL_INT8_DECODER_ASSET_ID.into(),
            kind: VoiceAssetKind::AsrModel,
            display_name: "Whisper Small INT8 Decoder".into(),
            version: WHISPER_SMALL_INT8_VERSION.into(),
            license: WHISPER_SMALL_INT8_LICENSE.into(),
            relative_path: WHISPER_SMALL_INT8_DECODER_RELATIVE_PATH.into(),
            download_url: WHISPER_SMALL_INT8_DECODER_URL.into(),
            sha256: WHISPER_SMALL_INT8_DECODER_SHA256.into(),
            expected_bytes: WHISPER_SMALL_INT8_DECODER_BYTES,
            platform: None,
            archive_extract: None,
        }
    }

    /// Built-in pinned MIT OpenAI Whisper Small token vocabulary descriptor.
    pub fn whisper_small_int8_tokens() -> Self {
        Self {
            id: WHISPER_SMALL_INT8_TOKENS_ASSET_ID.into(),
            kind: VoiceAssetKind::AsrModel,
            display_name: "Whisper Small Tokens".into(),
            version: WHISPER_SMALL_INT8_VERSION.into(),
            license: WHISPER_SMALL_INT8_LICENSE.into(),
            relative_path: WHISPER_SMALL_INT8_TOKENS_RELATIVE_PATH.into(),
            download_url: WHISPER_SMALL_INT8_TOKENS_URL.into(),
            sha256: WHISPER_SMALL_INT8_TOKENS_SHA256.into(),
            expected_bytes: WHISPER_SMALL_INT8_TOKENS_BYTES,
            platform: None,
            archive_extract: None,
        }
    }

    /// Built-in pinned official MIT Microsoft ONNX Runtime v1.22.0 descriptor for `platform`.
    pub fn onnx_runtime(platform: AssetPlatform) -> Self {
        let (url, format, entry, archive_bytes, archive_sha, lib_bytes, lib_sha, rel_name) =
            match platform {
                AssetPlatform::MacosArm64 => (
                    ORT_MACOS_ARM64_URL,
                    ArchiveFormat::TarGz,
                    ORT_MACOS_ARM64_ENTRY,
                    ORT_MACOS_ARM64_ARCHIVE_BYTES,
                    ORT_MACOS_ARM64_ARCHIVE_SHA256,
                    ORT_MACOS_ARM64_LIB_BYTES,
                    ORT_MACOS_ARM64_LIB_SHA256,
                    "runtime/onnxruntime-1.22.0/libonnxruntime.1.22.0.dylib",
                ),
                AssetPlatform::MacosX64 => (
                    ORT_MACOS_X64_URL,
                    ArchiveFormat::TarGz,
                    ORT_MACOS_X64_ENTRY,
                    ORT_MACOS_X64_ARCHIVE_BYTES,
                    ORT_MACOS_X64_ARCHIVE_SHA256,
                    ORT_MACOS_X64_LIB_BYTES,
                    ORT_MACOS_X64_LIB_SHA256,
                    "runtime/onnxruntime-1.22.0/libonnxruntime.1.22.0.dylib",
                ),
                AssetPlatform::LinuxX64 => (
                    ORT_LINUX_X64_URL,
                    ArchiveFormat::TarGz,
                    ORT_LINUX_X64_ENTRY,
                    ORT_LINUX_X64_ARCHIVE_BYTES,
                    ORT_LINUX_X64_ARCHIVE_SHA256,
                    ORT_LINUX_X64_LIB_BYTES,
                    ORT_LINUX_X64_LIB_SHA256,
                    "runtime/onnxruntime-1.22.0/libonnxruntime.so.1.22.0",
                ),
                AssetPlatform::LinuxArm64 => (
                    ORT_LINUX_ARM64_URL,
                    ArchiveFormat::TarGz,
                    ORT_LINUX_ARM64_ENTRY,
                    ORT_LINUX_ARM64_ARCHIVE_BYTES,
                    ORT_LINUX_ARM64_ARCHIVE_SHA256,
                    ORT_LINUX_ARM64_LIB_BYTES,
                    ORT_LINUX_ARM64_LIB_SHA256,
                    "runtime/onnxruntime-1.22.0/libonnxruntime.so.1.22.0",
                ),
                AssetPlatform::WindowsX64 => (
                    ORT_WINDOWS_X64_URL,
                    ArchiveFormat::Zip,
                    ORT_WINDOWS_X64_ENTRY,
                    ORT_WINDOWS_X64_ARCHIVE_BYTES,
                    ORT_WINDOWS_X64_ARCHIVE_SHA256,
                    ORT_WINDOWS_X64_LIB_BYTES,
                    ORT_WINDOWS_X64_LIB_SHA256,
                    "runtime/onnxruntime-1.22.0/onnxruntime.dll",
                ),
                AssetPlatform::WindowsArm64 => (
                    ORT_WINDOWS_ARM64_URL,
                    ArchiveFormat::Zip,
                    ORT_WINDOWS_ARM64_ENTRY,
                    ORT_WINDOWS_ARM64_ARCHIVE_BYTES,
                    ORT_WINDOWS_ARM64_ARCHIVE_SHA256,
                    ORT_WINDOWS_ARM64_LIB_BYTES,
                    ORT_WINDOWS_ARM64_LIB_SHA256,
                    "runtime/onnxruntime-1.22.0/onnxruntime.dll",
                ),
            };
        Self {
            id: ONNX_RUNTIME_ASSET_ID.into(),
            kind: VoiceAssetKind::OnnxRuntime,
            display_name: "ONNX Runtime".into(),
            version: ONNX_RUNTIME_VERSION.into(),
            license: ONNX_RUNTIME_LICENSE.into(),
            relative_path: rel_name.into(),
            download_url: url.into(),
            sha256: lib_sha.into(),
            expected_bytes: lib_bytes,
            platform: Some(platform),
            archive_extract: Some(ArchiveExtractSpec {
                format,
                entry_path: entry.into(),
                archive_sha256: archive_sha.into(),
                archive_expected_bytes: archive_bytes,
            }),
        }
    }

    /// Built-in pinned Apache-2.0 Qwen3-ASR 0.6B weights descriptor (cross-platform: Metal GPU / CPU).
    pub fn qwen3_asr_0_6b_weights() -> Self {
        Self {
            id: QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID.into(),
            kind: VoiceAssetKind::AsrModel,
            display_name: "Qwen3-ASR 0.6B Weights".into(),
            version: QWEN3_ASR_0_6B_VERSION.into(),
            license: QWEN3_ASR_0_6B_LICENSE.into(),
            relative_path: QWEN3_ASR_0_6B_WEIGHTS_RELATIVE_PATH.into(),
            download_url: QWEN3_ASR_0_6B_WEIGHTS_URL.into(),
            sha256: QWEN3_ASR_0_6B_WEIGHTS_SHA256.into(),
            expected_bytes: QWEN3_ASR_0_6B_WEIGHTS_BYTES,
            platform: None,
            archive_extract: None,
        }
    }

    /// Built-in pinned Apache-2.0 Qwen3-ASR 0.6B model config descriptor (cross-platform: Metal GPU / CPU).
    pub fn qwen3_asr_0_6b_config() -> Self {
        Self {
            id: QWEN3_ASR_0_6B_CONFIG_ASSET_ID.into(),
            kind: VoiceAssetKind::AsrModel,
            display_name: "Qwen3-ASR 0.6B Config".into(),
            version: QWEN3_ASR_0_6B_VERSION.into(),
            license: QWEN3_ASR_0_6B_LICENSE.into(),
            relative_path: QWEN3_ASR_0_6B_CONFIG_RELATIVE_PATH.into(),
            download_url: QWEN3_ASR_0_6B_CONFIG_URL.into(),
            sha256: QWEN3_ASR_0_6B_CONFIG_SHA256.into(),
            expected_bytes: QWEN3_ASR_0_6B_CONFIG_BYTES,
            platform: None,
            archive_extract: None,
        }
    }

    /// Built-in pinned Apache-2.0 Qwen3-ASR 0.6B vocabulary descriptor (cross-platform: Metal GPU / CPU).
    pub fn qwen3_asr_0_6b_vocab() -> Self {
        Self {
            id: QWEN3_ASR_0_6B_VOCAB_ASSET_ID.into(),
            kind: VoiceAssetKind::AsrModel,
            display_name: "Qwen3-ASR 0.6B Vocabulary".into(),
            version: QWEN3_ASR_0_6B_VERSION.into(),
            license: QWEN3_ASR_0_6B_LICENSE.into(),
            relative_path: QWEN3_ASR_0_6B_VOCAB_RELATIVE_PATH.into(),
            download_url: QWEN3_ASR_0_6B_VOCAB_URL.into(),
            sha256: QWEN3_ASR_0_6B_VOCAB_SHA256.into(),
            expected_bytes: QWEN3_ASR_0_6B_VOCAB_BYTES,
            platform: None,
            archive_extract: None,
        }
    }

    /// Built-in pinned Apache-2.0 Qwen3-ASR 0.6B BPE merges descriptor (cross-platform: Metal GPU / CPU).
    pub fn qwen3_asr_0_6b_merges() -> Self {
        Self {
            id: QWEN3_ASR_0_6B_MERGES_ASSET_ID.into(),
            kind: VoiceAssetKind::AsrModel,
            display_name: "Qwen3-ASR 0.6B BPE Merges".into(),
            version: QWEN3_ASR_0_6B_VERSION.into(),
            license: QWEN3_ASR_0_6B_LICENSE.into(),
            relative_path: QWEN3_ASR_0_6B_MERGES_RELATIVE_PATH.into(),
            download_url: QWEN3_ASR_0_6B_MERGES_URL.into(),
            sha256: QWEN3_ASR_0_6B_MERGES_SHA256.into(),
            expected_bytes: QWEN3_ASR_0_6B_MERGES_BYTES,
            platform: None,
            archive_extract: None,
        }
    }

    /// Built-in pinned Apache-2.0 Qwen3-ASR 1.7B weights shard 1 descriptor (cross-platform: Metal GPU / CPU).
    pub fn qwen3_asr_1_7b_weights_1() -> Self {
        Self {
            id: QWEN3_ASR_1_7B_WEIGHTS_1_ASSET_ID.into(),
            kind: VoiceAssetKind::AsrModel,
            display_name: "Qwen3-ASR 1.7B Weights (Part 1)".into(),
            version: QWEN3_ASR_1_7B_VERSION.into(),
            license: QWEN3_ASR_1_7B_LICENSE.into(),
            relative_path: QWEN3_ASR_1_7B_WEIGHTS_1_RELATIVE_PATH.into(),
            download_url: QWEN3_ASR_1_7B_WEIGHTS_1_URL.into(),
            sha256: QWEN3_ASR_1_7B_WEIGHTS_1_SHA256.into(),
            expected_bytes: QWEN3_ASR_1_7B_WEIGHTS_1_BYTES,
            platform: None,
            archive_extract: None,
        }
    }

    /// Built-in pinned Apache-2.0 Qwen3-ASR 1.7B weights shard 2 descriptor (cross-platform: Metal GPU / CPU).
    pub fn qwen3_asr_1_7b_weights_2() -> Self {
        Self {
            id: QWEN3_ASR_1_7B_WEIGHTS_2_ASSET_ID.into(),
            kind: VoiceAssetKind::AsrModel,
            display_name: "Qwen3-ASR 1.7B Weights (Part 2)".into(),
            version: QWEN3_ASR_1_7B_VERSION.into(),
            license: QWEN3_ASR_1_7B_LICENSE.into(),
            relative_path: QWEN3_ASR_1_7B_WEIGHTS_2_RELATIVE_PATH.into(),
            download_url: QWEN3_ASR_1_7B_WEIGHTS_2_URL.into(),
            sha256: QWEN3_ASR_1_7B_WEIGHTS_2_SHA256.into(),
            expected_bytes: QWEN3_ASR_1_7B_WEIGHTS_2_BYTES,
            platform: None,
            archive_extract: None,
        }
    }

    /// Built-in pinned Apache-2.0 Qwen3-ASR 1.7B model config descriptor (cross-platform: Metal GPU / CPU).
    pub fn qwen3_asr_1_7b_config() -> Self {
        Self {
            id: QWEN3_ASR_1_7B_CONFIG_ASSET_ID.into(),
            kind: VoiceAssetKind::AsrModel,
            display_name: "Qwen3-ASR 1.7B Config".into(),
            version: QWEN3_ASR_1_7B_VERSION.into(),
            license: QWEN3_ASR_1_7B_LICENSE.into(),
            relative_path: QWEN3_ASR_1_7B_CONFIG_RELATIVE_PATH.into(),
            download_url: QWEN3_ASR_1_7B_CONFIG_URL.into(),
            sha256: QWEN3_ASR_1_7B_CONFIG_SHA256.into(),
            expected_bytes: QWEN3_ASR_1_7B_CONFIG_BYTES,
            platform: None,
            archive_extract: None,
        }
    }

    /// Built-in pinned Apache-2.0 Qwen3-ASR 1.7B vocabulary descriptor (cross-platform: Metal GPU / CPU).
    pub fn qwen3_asr_1_7b_vocab() -> Self {
        Self {
            id: QWEN3_ASR_1_7B_VOCAB_ASSET_ID.into(),
            kind: VoiceAssetKind::AsrModel,
            display_name: "Qwen3-ASR 1.7B Vocabulary".into(),
            version: QWEN3_ASR_1_7B_VERSION.into(),
            license: QWEN3_ASR_1_7B_LICENSE.into(),
            relative_path: QWEN3_ASR_1_7B_VOCAB_RELATIVE_PATH.into(),
            download_url: QWEN3_ASR_1_7B_VOCAB_URL.into(),
            sha256: QWEN3_ASR_1_7B_VOCAB_SHA256.into(),
            expected_bytes: QWEN3_ASR_1_7B_VOCAB_BYTES,
            platform: None,
            archive_extract: None,
        }
    }

    /// Built-in pinned Apache-2.0 Qwen3-ASR 1.7B BPE merges descriptor (cross-platform: Metal GPU / CPU).
    pub fn qwen3_asr_1_7b_merges() -> Self {
        Self {
            id: QWEN3_ASR_1_7B_MERGES_ASSET_ID.into(),
            kind: VoiceAssetKind::AsrModel,
            display_name: "Qwen3-ASR 1.7B BPE Merges".into(),
            version: QWEN3_ASR_1_7B_VERSION.into(),
            license: QWEN3_ASR_1_7B_LICENSE.into(),
            relative_path: QWEN3_ASR_1_7B_MERGES_RELATIVE_PATH.into(),
            download_url: QWEN3_ASR_1_7B_MERGES_URL.into(),
            sha256: QWEN3_ASR_1_7B_MERGES_SHA256.into(),
            expected_bytes: QWEN3_ASR_1_7B_MERGES_BYTES,
            platform: None,
            archive_extract: None,
        }
    }

    /// Build a local LLM asset spec from the single source of truth in `maka_providers::builtin_local`.
    pub fn from_builtin_local_entry(
        entry: &maka_providers::builtin_local::BuiltinLocalModelEntry,
    ) -> Self {
        Self {
            id: entry.id.into(),
            kind: VoiceAssetKind::LlmModel,
            display_name: entry.display_name.into(),
            version: entry.version.into(),
            license: entry.license.into(),
            relative_path: entry.relative_path.into(),
            download_url: entry.download_url.into(),
            sha256: entry.sha256.into(),
            expected_bytes: entry.expected_bytes,
            platform: None,
            archive_extract: None,
        }
    }

    /// Built-in official MIT ONNX Runtime descriptor for the current build target, if supported.
    pub fn onnx_runtime_current_platform() -> Option<Self> {
        AssetPlatform::current().map(Self::onnx_runtime)
    }
}

/// Structured errors for the voice asset catalog and manager.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AssetError {
    InvalidSpec(String),
    DisallowedLicense {
        asset_id: String,
        license: String,
    },
    UnknownAsset(String),
    UnsupportedPlatform {
        asset_id: String,
        required: AssetPlatform,
    },
    UnsafePath(String),
    UntrustedUrl(String),
    AlreadyInProgress(String),
    Cancelled,
    SizeLimitExceeded {
        limit_bytes: u64,
        observed_bytes: u64,
    },
    SizeMismatch {
        expected_bytes: u64,
        actual_bytes: u64,
    },
    ChecksumMismatch {
        expected: String,
        actual: String,
    },
    DownloadFailed(String),
    Io(String),
}

impl AssetError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidSpec(_) => "voice_asset_invalid_spec",
            Self::DisallowedLicense { .. } => "voice_asset_disallowed_license",
            Self::UnknownAsset(_) => "voice_asset_unknown",
            Self::UnsupportedPlatform { .. } => "voice_asset_unsupported_platform",
            Self::UnsafePath(_) => "voice_asset_unsafe_path",
            Self::UntrustedUrl(_) => "voice_asset_untrusted_url",
            Self::AlreadyInProgress(_) => "voice_asset_in_progress",
            Self::Cancelled => "voice_asset_cancelled",
            Self::SizeLimitExceeded { .. } => "voice_asset_size_limit_exceeded",
            Self::SizeMismatch { .. } => "voice_asset_size_mismatch",
            Self::ChecksumMismatch { .. } => "voice_asset_checksum_mismatch",
            Self::DownloadFailed(_) => "voice_asset_download_failed",
            Self::Io(_) => "voice_asset_io_error",
        }
    }
}

impl fmt::Display for AssetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSpec(msg)
            | Self::UnsafePath(msg)
            | Self::UntrustedUrl(msg)
            | Self::DownloadFailed(msg)
            | Self::Io(msg) => write!(f, "{msg}"),
            Self::DisallowedLicense { asset_id, license } => write!(
                f,
                "Voice asset '{asset_id}' declares disallowed license '{license}'"
            ),
            Self::UnknownAsset(id) => write!(f, "Unknown voice asset '{id}'"),
            Self::UnsupportedPlatform { asset_id, required } => write!(
                f,
                "Voice asset '{asset_id}' is not supported on this platform (requires {})",
                required.label()
            ),
            Self::AlreadyInProgress(id) => {
                write!(f, "Voice asset '{id}' is already being installed")
            }
            Self::Cancelled => write!(f, "Voice asset download was cancelled"),
            Self::SizeLimitExceeded {
                limit_bytes,
                observed_bytes,
            } => write!(
                f,
                "Voice asset download exceeded size ceiling ({observed_bytes} > {limit_bytes} bytes)"
            ),
            Self::SizeMismatch {
                expected_bytes,
                actual_bytes,
            } => write!(
                f,
                "Voice asset size mismatch (expected {expected_bytes} bytes, got {actual_bytes} bytes)"
            ),
            Self::ChecksumMismatch { expected, actual } => write!(
                f,
                "Voice asset SHA-256 mismatch (expected {expected}, got {actual})"
            ),
        }
    }
}

impl std::error::Error for AssetError {}

/// Registry of validated on-demand voice assets.
#[derive(Clone, Debug, Default)]
pub struct VoiceAssetCatalog {
    specs: BTreeMap<String, VoiceAssetSpec>,
}

impl VoiceAssetCatalog {
    pub fn new() -> Self {
        Self::default()
    }

    /// Construct the default built-in catalog containing pinned MIT Silero VAD v5,
    /// MIT OpenAI Whisper Base & Small INT8 ONNX weights, Apache-2.0 Qwen3-ASR 0.6B weights
    /// (Apple Silicon Metal), and the platform MIT ONNX Runtime library.
    pub fn builtin() -> Self {
        let mut catalog = Self::new();
        for spec in [
            VoiceAssetSpec::silero_vad_v5(),
            VoiceAssetSpec::whisper_base_int8_encoder(),
            VoiceAssetSpec::whisper_base_int8_decoder(),
            VoiceAssetSpec::whisper_base_int8_tokens(),
            VoiceAssetSpec::whisper_small_int8_encoder(),
            VoiceAssetSpec::whisper_small_int8_decoder(),
            VoiceAssetSpec::whisper_small_int8_tokens(),
            VoiceAssetSpec::qwen3_asr_0_6b_config(),
            VoiceAssetSpec::qwen3_asr_0_6b_vocab(),
            VoiceAssetSpec::qwen3_asr_0_6b_merges(),
            VoiceAssetSpec::qwen3_asr_0_6b_weights(),
            VoiceAssetSpec::qwen3_asr_1_7b_config(),
            VoiceAssetSpec::qwen3_asr_1_7b_vocab(),
            VoiceAssetSpec::qwen3_asr_1_7b_merges(),
            VoiceAssetSpec::qwen3_asr_1_7b_weights_1(),
            VoiceAssetSpec::qwen3_asr_1_7b_weights_2(),
        ] {
            catalog
                .register(spec)
                .expect("built-in voice asset spec must be valid");
        }
        // Single source of truth: register every curated built-in local LLM from maka_providers.
        for entry in maka_providers::builtin_local::BUILTIN_LOCAL_MODELS {
            catalog
                .register(VoiceAssetSpec::from_builtin_local_entry(entry))
                .expect("built-in local LLM asset spec must be valid");
        }
        if let Some(ort_spec) = VoiceAssetSpec::onnx_runtime_current_platform() {
            catalog
                .register(ort_spec)
                .expect("built-in ONNX Runtime asset spec must be valid");
        }
        catalog
    }

    /// Construct a catalog from an explicit list of specs, enforcing strict public HTTPS URLs.
    pub fn from_specs(specs: impl IntoIterator<Item = VoiceAssetSpec>) -> Result<Self, AssetError> {
        let mut catalog = Self::new();
        for spec in specs {
            catalog.register(spec)?;
        }
        Ok(catalog)
    }

    /// Construct a catalog allowing loopback URLs (explicit opt-in for local tests).
    pub fn from_specs_allowing_loopback(
        specs: impl IntoIterator<Item = VoiceAssetSpec>,
    ) -> Result<Self, AssetError> {
        let mut catalog = Self::new();
        for spec in specs {
            catalog.register_allowing_loopback(spec)?;
        }
        Ok(catalog)
    }

    /// Register or replace a validated asset specification (public HTTPS URLs only).
    pub fn register(&mut self, spec: VoiceAssetSpec) -> Result<(), AssetError> {
        spec.validate()?;
        self.specs.insert(spec.id.clone(), spec);
        Ok(())
    }

    /// Register or replace a validated asset specification allowing loopback test URLs.
    pub fn register_allowing_loopback(&mut self, spec: VoiceAssetSpec) -> Result<(), AssetError> {
        spec.validate_with_loopback_allowed()?;
        self.specs.insert(spec.id.clone(), spec);
        Ok(())
    }

    pub fn get(&self, asset_id: &str) -> Option<&VoiceAssetSpec> {
        self.specs.get(asset_id)
    }

    pub fn list(&self) -> Vec<&VoiceAssetSpec> {
        self.specs.values().collect()
    }

    pub fn by_kind(&self, kind: VoiceAssetKind) -> Vec<&VoiceAssetSpec> {
        self.specs
            .values()
            .filter(|spec| spec.kind == kind)
            .collect()
    }

    pub fn by_modality(&self, modality: LocalModelModality) -> Vec<&VoiceAssetSpec> {
        self.specs
            .values()
            .filter(|spec| spec.kind.modality() == Some(modality))
            .collect()
    }

    pub fn for_current_platform(&self) -> Vec<&VoiceAssetSpec> {
        let current = AssetPlatform::current();
        self.specs
            .values()
            .filter(|spec| spec.platform.is_none() || spec.platform == current)
            .collect()
    }
}

/// Phase reported in `DownloadProgress` callbacks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadPhase {
    Downloading,
    Verifying,
    Completed,
}

/// Incremental download progress notification emitted during `install()`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadProgress {
    pub asset_id: String,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub phase: DownloadPhase,
}

pub type ProgressCallback = Arc<dyn Fn(DownloadProgress) + Send + Sync>;

/// Result returned when an asset finishes atomic installation and verification.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledAsset {
    pub asset_id: String,
    pub path: PathBuf,
    pub size_bytes: u64,
    pub sha256: String,
}

/// Result of `verify()` on an installed asset.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetVerification {
    pub asset_id: String,
    pub path: PathBuf,
    pub size_bytes: u64,
    pub sha256: String,
    pub valid: bool,
}

/// Current installation state reported by `status()`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum AssetInstallStatus {
    NotInstalled,
    Installed {
        path: PathBuf,
        size_bytes: u64,
        verified: bool,
    },
    Corrupted {
        path: PathBuf,
        reason: String,
    },
}

/// Summary returned when removing an installed asset.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemovedAsset {
    pub asset_id: String,
    pub existed: bool,
    pub freed_bytes: u64,
}

/// Per-asset disk usage entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledAssetUsage {
    pub asset_id: String,
    pub kind: VoiceAssetKind,
    pub path: PathBuf,
    pub size_bytes: u64,
}

/// Aggregate disk usage across installed assets and staging files.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceAssetsDiskUsage {
    pub root_dir: PathBuf,
    pub total_bytes: u64,
    pub installed_bytes: u64,
    pub staging_bytes: u64,
    pub assets: Vec<InstalledAssetUsage>,
}

/// Owned OS handle + staging temp guard + in-flight reservation.
///
/// Field drop order is intentional: close `file`, then `temp_guard` removes
/// the staging file, and only afterwards does `in_flight_guard` release the
/// reservation in `VoiceAssetManager::in_flight`.
struct StagingResources {
    file: File,
    temp_guard: StagingTempGuard,
    in_flight_guard: InFlightGuard,
}

/// Owned staging temp guard paired with its in-flight reservation after the file handle closes.
///
/// Field drop order ensures `temp_guard` unlinks the staging file BEFORE `in_flight_guard`
/// releases the reservation. Dropping while armed inside a Tokio runtime offloads cleanup to
/// `spawn_blocking` while keeping the reservation alive until deletion completes.
struct StagingLease {
    inner: Option<(StagingTempGuard, InFlightGuard)>,
}

impl StagingLease {
    fn new(temp_guard: StagingTempGuard, in_flight_guard: InFlightGuard) -> Self {
        Self {
            inner: Some((temp_guard, in_flight_guard)),
        }
    }

    fn into_parts(mut self) -> (StagingTempGuard, InFlightGuard) {
        self.inner
            .take()
            .expect("StagingLease parts can only be taken once")
    }

    /// Deterministically remove the uncommitted staging file on the blocking pool
    /// and release the in-flight reservation only after cleanup completes.
    async fn discard_async(mut self) {
        if let Some(parts) = self.inner.take() {
            let _ = tokio::task::spawn_blocking(move || {
                let (temp_guard, in_flight_guard) = parts;
                drop(temp_guard);
                drop(in_flight_guard);
            })
            .await;
        }
    }
}

impl Drop for StagingLease {
    fn drop(&mut self) {
        let Some((temp_guard, in_flight_guard)) = self.inner.take() else {
            return;
        };
        if !temp_guard.armed {
            drop(in_flight_guard);
            return;
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn_blocking(move || {
                drop(temp_guard);
                drop(in_flight_guard);
            });
        } else {
            drop(temp_guard);
            drop(in_flight_guard);
        }
    }
}

/// Streaming sink passed to `AssetSource` implementations.
///
/// Writes bytes into the staging tempfile while incrementally hashing SHA-256,
/// enforcing the byte ceiling, and reporting progress.
pub struct StagingWriter {
    asset_id: String,
    resources: Option<StagingResources>,
    hasher: Sha256,
    written_bytes: u64,
    max_bytes: u64,
    expected_bytes: u64,
    on_progress: Option<ProgressCallback>,
}

impl StagingWriter {
    fn new(
        asset_id: String,
        file: File,
        temp_guard: StagingTempGuard,
        in_flight_guard: InFlightGuard,
        expected_bytes: u64,
        on_progress: Option<ProgressCallback>,
    ) -> Self {
        Self {
            asset_id,
            resources: Some(StagingResources {
                file,
                temp_guard,
                in_flight_guard,
            }),
            hasher: Sha256::new(),
            written_bytes: 0,
            max_bytes: expected_bytes,
            expected_bytes,
            on_progress,
        }
    }

    /// Write a chunk into the staging file while enforcing the exact byte ceiling.
    pub fn write_chunk(&mut self, chunk: &[u8]) -> Result<(), AssetError> {
        if chunk.is_empty() {
            return Ok(());
        }
        let next_bytes = self.written_bytes.saturating_add(chunk.len() as u64);
        if next_bytes > self.max_bytes {
            return Err(AssetError::SizeLimitExceeded {
                limit_bytes: self.max_bytes,
                observed_bytes: next_bytes,
            });
        }
        let resources = self.resources.as_mut().ok_or_else(|| {
            AssetError::Io("Staging writer already finalized or discarded".into())
        })?;
        resources
            .file
            .write_all(chunk)
            .map_err(|err| AssetError::Io(format!("Failed writing staging file: {err}")))?;
        self.hasher.update(chunk);
        self.written_bytes = next_bytes;
        self.emit_progress(DownloadPhase::Downloading);
        Ok(())
    }

    pub fn written_bytes(&self) -> u64 {
        self.written_bytes
    }

    /// Close and unlink the staging file on the blocking pool before releasing the
    /// in-flight reservation so async executor threads never perform synchronous `unlink`.
    pub async fn discard_async(mut self) {
        if let Some(resources) = self.resources.take() {
            let _ = tokio::task::spawn_blocking(move || {
                drop(resources);
            })
            .await;
        }
    }

    fn emit_progress(&self, phase: DownloadPhase) {
        if let Some(cb) = &self.on_progress {
            cb(DownloadProgress {
                asset_id: self.asset_id.clone(),
                downloaded_bytes: self.written_bytes,
                total_bytes: self.expected_bytes,
                phase,
            });
        }
    }

    fn finish(mut self) -> Result<(u64, String, StagingLease), AssetError> {
        self.emit_progress(DownloadPhase::Verifying);
        let resources = self.resources.take().ok_or_else(|| {
            AssetError::Io("Staging writer already finalized or discarded".into())
        })?;
        let StagingResources {
            file,
            temp_guard,
            in_flight_guard,
        } = resources;
        if let Err(err) = file.sync_all() {
            drop(file);
            drop(temp_guard);
            drop(in_flight_guard);
            return Err(AssetError::Io(format!(
                "Failed syncing staging file: {err}"
            )));
        }
        drop(file);
        let digest = hex::encode(self.hasher.finalize_reset());
        Ok((
            self.written_bytes,
            digest,
            StagingLease::new(temp_guard, in_flight_guard),
        ))
    }
}

impl Drop for StagingWriter {
    fn drop(&mut self) {
        let Some(resources) = self.resources.take() else {
            return;
        };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn_blocking(move || {
                drop(resources);
            });
        } else {
            drop(resources);
        }
    }
}

/// Pluggable download transport for `VoiceAssetManager` (HTTP or offline local source).
pub trait AssetSource: Send + Sync {
    fn fetch<'a>(
        &'a self,
        spec: &'a VoiceAssetSpec,
        writer: StagingWriter,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, Result<StagingWriter, AssetError>>;
}

/// Production HTTP/HTTPS asset downloader honoring `maka_network::Policy`.
///
/// Enforces same-origin redirects by default (unless explicit trusted redirect
/// hostnames are configured), rejects HTTPS-to-HTTP downgrades, and blocks
/// loopback / private / link-local / unspecified / multicast IP targets.
#[derive(Clone)]
pub struct HttpAssetSource {
    network_policy: maka_network::Policy,
    allow_loopback_http: bool,
    allowed_redirect_hosts: Vec<String>,
    connect_timeout: Duration,
    request_timeout: Duration,
}

impl HttpAssetSource {
    pub fn new(network_policy: maka_network::Policy) -> Self {
        Self {
            network_policy,
            allow_loopback_http: false,
            allowed_redirect_hosts: Vec::new(),
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            request_timeout: DEFAULT_DOWNLOAD_TIMEOUT,
        }
    }

    /// Construct an HTTP source that also permits plaintext loopback URLs (for local tests).
    pub fn with_loopback_allowed(network_policy: maka_network::Policy) -> Self {
        Self {
            allow_loopback_http: true,
            ..Self::new(network_policy)
        }
    }

    /// Explicitly allow HTTPS redirects to a curated list of trusted hostnames
    /// (for example, CDN asset hosts like `objects.githubusercontent.com`).
    /// Redirect targets are still validated against HTTPS and public-IP rules.
    pub fn with_allowed_redirect_hosts(
        mut self,
        hosts: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.allowed_redirect_hosts = hosts
            .into_iter()
            .map(|h| h.into().trim().to_ascii_lowercase())
            .filter(|h| !h.is_empty())
            .collect();
        self
    }

    fn build_client(&self, initial_url: &Url) -> Result<reqwest::Client, AssetError> {
        let allow_loopback = self.allow_loopback_http;
        let initial_origin = UrlOrigin::from_url(initial_url);
        let initial_scheme = initial_url.scheme().to_owned();
        let allowed_hosts = self.allowed_redirect_hosts.clone();

        let redirect_policy = reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() >= MAX_HTTP_REDIRECTS {
                return attempt.error("Too many HTTP redirects while downloading voice asset");
            }
            if let Err(err) = validate_redirect_target(
                &initial_origin,
                &initial_scheme,
                attempt.url(),
                allow_loopback,
                &allowed_hosts,
            ) {
                return attempt.error(err.to_string());
            }
            attempt.follow()
        });

        // Only bypass proxy policy on explicit local loopback HTTP test transport.
        let use_loopback_test_client = self.allow_loopback_http
            && initial_url.scheme() == "http"
            && is_loopback_url(initial_url);

        let builder = if use_loopback_test_client {
            reqwest::Client::builder()
                .no_proxy()
                .retry(reqwest::retry::never())
                .connect_timeout(self.connect_timeout)
        } else {
            self.network_policy.client_builder()
        };

        builder
            .timeout(self.request_timeout)
            .redirect(redirect_policy)
            .build()
            .map_err(|err| AssetError::DownloadFailed(format!("HTTP client init failed: {err}")))
    }
}

impl AssetSource for HttpAssetSource {
    fn fetch<'a>(
        &'a self,
        spec: &'a VoiceAssetSpec,
        mut writer: StagingWriter,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, Result<StagingWriter, AssetError>> {
        Box::pin(async move {
            let url = validate_download_url(&spec.download_url, self.allow_loopback_http)?;
            let client = self.build_client(&url)?;

            let download_limit = spec.download_expected_bytes();
            let mut response = tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    writer.discard_async().await;
                    return Err(AssetError::Cancelled);
                }
                res = client.get(url).send() => match res {
                    Ok(resp) => resp,
                    Err(err) => {
                        writer.discard_async().await;
                        return Err(AssetError::DownloadFailed(format!(
                            "Voice asset HTTP request failed: {err}"
                        )));
                    }
                },
            };

            if !response.status().is_success() {
                let code = response.status().as_u16();
                writer.discard_async().await;
                return Err(AssetError::DownloadFailed(format!(
                    "Voice asset server returned HTTP {code}"
                )));
            }

            if let Some(content_len) = response.content_length()
                && content_len > download_limit
            {
                writer.discard_async().await;
                return Err(AssetError::SizeLimitExceeded {
                    limit_bytes: download_limit,
                    observed_bytes: content_len,
                });
            }

            loop {
                let next_chunk = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => {
                        writer.discard_async().await;
                        return Err(AssetError::Cancelled);
                    }
                    chunk = response.chunk() => match chunk {
                        Ok(bytes) => bytes,
                        Err(err) => {
                            writer.discard_async().await;
                            return Err(AssetError::DownloadFailed(format!(
                                "Voice asset stream error: {err}"
                            )));
                        }
                    },
                };
                let Some(bytes) = next_chunk else {
                    break;
                };
                if !bytes.is_empty() {
                    writer = tokio::task::spawn_blocking(move || {
                        writer.write_chunk(&bytes)?;
                        Ok::<_, AssetError>(writer)
                    })
                    .await
                    .map_err(|_| AssetError::Io("Asset staging write task panicked".into()))??;
                }
            }

            Ok(writer)
        })
    }
}

/// Offline filesystem-backed asset source (for unit tests and air-gapped mirrors).
#[derive(Clone, Debug)]
pub struct LocalFileAssetSource {
    mirror_root: PathBuf,
    chunk_bytes: usize,
}

impl LocalFileAssetSource {
    pub fn new(mirror_root: impl Into<PathBuf>) -> Self {
        Self {
            mirror_root: mirror_root.into(),
            chunk_bytes: STREAM_READ_BUFFER_BYTES,
        }
    }

    pub fn with_chunk_bytes(mut self, chunk_bytes: usize) -> Self {
        self.chunk_bytes = chunk_bytes.max(1);
        self
    }
}

impl AssetSource for LocalFileAssetSource {
    fn fetch<'a>(
        &'a self,
        spec: &'a VoiceAssetSpec,
        writer: StagingWriter,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, Result<StagingWriter, AssetError>> {
        Box::pin(async move {
            validate_relative_asset_path(&spec.relative_path)?;
            let mirror_root = self.mirror_root.clone();
            let rel_path = spec.relative_path.clone();
            let chunk_bytes = self.chunk_bytes;

            tokio::task::spawn_blocking(move || -> Result<StagingWriter, AssetError> {
                let canonical_mirror = fs::canonicalize(&mirror_root).map_err(|err| {
                    AssetError::DownloadFailed(format!("Mirror root unavailable: {err}"))
                })?;
                let source_path =
                    ensure_descendant_without_symlinks(&canonical_mirror, &rel_path, true)?;
                let mut file = open_regular_file_nofollow(&source_path).map_err(|err| {
                    AssetError::DownloadFailed(format!("Mirror asset unreadable: {err}"))
                })?;
                let mut writer = writer;
                let mut buf = vec![0u8; chunk_bytes];

                loop {
                    if cancel.is_cancelled() {
                        return Err(AssetError::Cancelled);
                    }
                    let read = file
                        .read(&mut buf)
                        .map_err(|err| AssetError::Io(format!("Mirror read failed: {err}")))?;
                    if read == 0 {
                        break;
                    }
                    writer.write_chunk(&buf[..read])?;
                }
                Ok(writer)
            })
            .await
            .map_err(|_| AssetError::Io("Mirror asset copy task panicked".into()))?
        })
    }
}

pub(crate) type SharedInFlightMap = Arc<Mutex<HashMap<String, Option<String>>>>;

pub(crate) fn new_shared_in_flight() -> SharedInFlightMap {
    Arc::new(Mutex::new(HashMap::new()))
}

/// Manages installation, SHA-256 verification, status lookup, removal, and disk accounting
/// of on-demand voice assets under a single root directory.
#[derive(Clone)]
pub struct VoiceAssetManager {
    root_dir: PathBuf,
    catalog: VoiceAssetCatalog,
    source: Arc<dyn AssetSource>,
    /// Tracks active asset operations and their pre-reserved `.staging/` filenames
    /// so `cleanup_staging()` never deletes an in-progress download.
    in_flight: SharedInFlightMap,
    #[cfg(test)]
    before_commit_publish_hook: Option<Arc<dyn Fn() + Send + Sync>>,
    #[cfg(test)]
    raw_verify_hash_count: Arc<std::sync::atomic::AtomicUsize>,
}

impl VoiceAssetManager {
    pub fn new(
        root_dir: impl Into<PathBuf>,
        catalog: VoiceAssetCatalog,
        source: Arc<dyn AssetSource>,
    ) -> Self {
        Self {
            root_dir: root_dir.into(),
            catalog,
            source,
            in_flight: new_shared_in_flight(),
            #[cfg(test)]
            before_commit_publish_hook: None,
            #[cfg(test)]
            raw_verify_hash_count: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_raw_verify_hash_counter(
        mut self,
        counter: Arc<std::sync::atomic::AtomicUsize>,
    ) -> Self {
        self.raw_verify_hash_count = counter;
        self
    }

    /// Share an existing in-flight reservation map across manager instances targeting
    /// the same voice-assets root so `cleanup_staging()` never deletes active downloads
    /// owned by another manager handle.
    pub(crate) fn with_shared_in_flight(mut self, in_flight: SharedInFlightMap) -> Self {
        self.in_flight = in_flight;
        self
    }

    #[cfg(test)]
    fn with_before_commit_publish_hook(mut self, hook: Arc<dyn Fn() + Send + Sync>) -> Self {
        self.before_commit_publish_hook = Some(hook);
        self
    }

    /// Construct a manager using the built-in catalog and production HTTP source.
    /// Permits HTTPS redirects to HuggingFace's public CDN hosts (`.hf.co`) while
    /// preserving strict HTTPS-only and public-IP SSRF boundaries on every hop.
    pub fn with_http(root_dir: impl Into<PathBuf>, network_policy: maka_network::Policy) -> Self {
        Self::new(
            root_dir,
            VoiceAssetCatalog::builtin(),
            Arc::new(
                HttpAssetSource::new(network_policy).with_allowed_redirect_hosts([
                    ".hf.co",
                    "release-assets.githubusercontent.com",
                    "objects.githubusercontent.com",
                ]),
            ),
        )
    }

    /// Construct a manager targeting local installed voice assets under `root_dir`
    /// using the built-in catalog and default network policy (for read/verify/inference paths).
    pub fn for_local_reads(root_dir: impl Into<PathBuf>) -> Self {
        Self::with_http(root_dir, maka_network::Policy::default())
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    pub fn catalog(&self) -> &VoiceAssetCatalog {
        &self.catalog
    }

    /// Resolve the safe target path for a cataloged asset without performing network I/O.
    pub fn resolve_asset_path(&self, asset_id: &str) -> Result<PathBuf, AssetError> {
        let spec = self.spec(asset_id)?;
        let canonical_root = self.ensure_root_dir()?;
        ensure_descendant_without_symlinks(&canonical_root, &spec.relative_path, false)
    }

    /// Return the installed path of an asset if present and non-symlink, or `None` if absent.
    pub fn installed_path(&self, asset_id: &str) -> Result<Option<PathBuf>, AssetError> {
        let spec = self.spec(asset_id)?;
        if !self.root_dir.exists() {
            return Ok(None);
        }
        let canonical_root = fs::canonicalize(&self.root_dir)
            .map_err(|err| AssetError::Io(format!("Failed resolving asset root: {err}")))?;
        let path = ensure_descendant_without_symlinks(&canonical_root, &spec.relative_path, false)?;
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() => Err(AssetError::UnsafePath(format!(
                "Refusing symlink at asset path for '{asset_id}'"
            ))),
            Ok(meta) if meta.is_file() => Ok(Some(path)),
            Ok(_) => Err(AssetError::UnsafePath(format!(
                "Asset path for '{asset_id}' is not a regular file"
            ))),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(AssetError::Io(format!("Failed inspecting asset: {err}"))),
        }
    }

    /// Download, verify SHA-256, and atomically install a cataloged asset.
    ///
    /// Guarantees zero leftover temporary files in `.staging/` on error, checksum
    /// mismatch, cancellation, or future drop, and runs all blocking filesystem I/O
    /// off Tokio worker threads.
    pub async fn install(
        &self,
        asset_id: &str,
        cancel: CancellationToken,
        on_progress: Option<ProgressCallback>,
    ) -> Result<InstalledAsset, AssetError> {
        let spec = self.spec(asset_id)?.clone();
        // Re-validate core manifest invariants (URL trust boundary is also enforced by AssetSource).
        spec.validate_with_loopback_allowed()?;
        if let Some(required) = spec.platform
            && AssetPlatform::current() != Some(required)
        {
            return Err(AssetError::UnsupportedPlatform {
                asset_id: spec.id.clone(),
                required,
            });
        }

        if cancel.is_cancelled() {
            return Err(AssetError::Cancelled);
        }

        // Pre-reserve the unique staging filename in `in_flight` BEFORE creating any file
        // on disk, and move ownership of `in_flight_guard` through every blocking stage all
        // the way past atomic rename so aborting the outer future can never release the
        // reservation before publication or cleanup finishes.
        let temp_name = format!("{}-{}.part", spec.id, Uuid::new_v4());
        let (in_flight_guard, cleanup_signal) =
            self.acquire_in_flight(&spec.id, Some(temp_name.clone()))?;

        let root_dir = self.root_dir.clone();
        let spec_id_for_stage = spec.id.clone();
        let rel_path_for_stage = spec.relative_path.clone();
        let download_expected_bytes = spec.download_expected_bytes();
        let download_expected_sha256 = spec.download_sha256().to_owned();
        let progress_for_stage = on_progress.clone();
        let cancel_for_stage = cancel.clone();

        let (canonical_root, writer) = tokio::task::spawn_blocking(move || {
            if cancel_for_stage.is_cancelled() {
                return Err(AssetError::Cancelled);
            }
            fs::create_dir_all(&root_dir).map_err(|err| {
                AssetError::Io(format!("Failed creating voice asset root: {err}"))
            })?;
            let canonical_root = fs::canonicalize(&root_dir).map_err(|err| {
                AssetError::Io(format!("Failed resolving voice asset root: {err}"))
            })?;
            let _ =
                ensure_descendant_without_symlinks(&canonical_root, &rel_path_for_stage, false)?;

            let staging_dir = canonical_root.join(STAGING_DIR_NAME);
            ensure_no_symlink_dir(&staging_dir)?;
            fs::create_dir_all(&staging_dir)
                .map_err(|err| AssetError::Io(format!("Failed creating staging dir: {err}")))?;

            let staging_path = staging_dir.join(temp_name);
            let temp_file = create_staging_file_exclusive(&staging_path)?;
            // Bind both cleanup and reservation ownership immediately inside the blocking task.
            let temp_guard = StagingTempGuard::new(staging_path);
            let writer = StagingWriter::new(
                spec_id_for_stage,
                temp_file,
                temp_guard,
                in_flight_guard,
                download_expected_bytes,
                progress_for_stage,
            );
            Ok::<_, AssetError>((canonical_root, writer))
        })
        .await
        .map_err(|_| AssetError::Io("Staging setup task panicked".into()))??;

        let writer = match self.source.fetch(&spec, writer, cancel.clone()).await {
            Ok(writer) => writer,
            Err(err) => {
                // Ensure any off-executor blocking staging cleanup & reservation release
                // triggered by dropping `writer` finishes before `install()` returns.
                cleanup_signal.wait().await;
                return Err(err);
            }
        };

        let (actual_bytes, actual_sha256, lease) =
            tokio::task::spawn_blocking(move || writer.finish())
                .await
                .map_err(|_| AssetError::Io("Staging finalize task panicked".into()))??;

        // Honor cancellation triggered during the Verifying callback or sync_all() before publishing.
        if cancel.is_cancelled() {
            lease.discard_async().await;
            return Err(AssetError::Cancelled);
        }

        if actual_bytes != download_expected_bytes {
            lease.discard_async().await;
            return Err(AssetError::SizeMismatch {
                expected_bytes: download_expected_bytes,
                actual_bytes,
            });
        }
        if actual_sha256 != download_expected_sha256 {
            lease.discard_async().await;
            return Err(AssetError::ChecksumMismatch {
                expected: download_expected_sha256,
                actual: actual_sha256,
            });
        }

        let spec_for_commit = spec.clone();
        let cancel_for_commit = cancel.clone();
        #[cfg(test)]
        let before_publish_hook = self.before_commit_publish_hook.clone();
        let (final_path, installed_bytes, installed_sha256) =
            tokio::task::spawn_blocking(move || -> Result<(PathBuf, u64, String), AssetError> {
                // Keep the reservation alive inside this blocking closure until after rename
                // (or after staging temp files are unlinked on error/cancellation).
                // Declare temp guards after _reservation so LIFO drop order always deletes
                // any uncommitted staging file BEFORE releasing the in_flight reservation.
                let (temp_guard, _reservation) = lease.into_parts();
                if cancel_for_commit.is_cancelled() {
                    return Err(AssetError::Cancelled);
                }
                // Re-verify target directory chain and prepare destination parent directory.
                let final_path = ensure_descendant_without_symlinks(
                    &canonical_root,
                    &spec_for_commit.relative_path,
                    false,
                )?;
                if let Some(parent) = final_path.parent() {
                    fs::create_dir_all(parent).map_err(|err| {
                        AssetError::Io(format!("Failed creating asset parent directory: {err}"))
                    })?;
                }

                let (mut publish_guard, final_size, final_sha) = if let Some(archive) =
                    &spec_for_commit.archive_extract
                {
                    let staging_dir = canonical_root.join(STAGING_DIR_NAME);
                    let extracted_path = staging_dir.join(format!(
                        "{}-{}.extracted",
                        spec_for_commit.id,
                        Uuid::new_v4()
                    ));
                    let extracted_guard = StagingTempGuard::new(extracted_path.clone());
                    let (extracted_bytes, extracted_sha) = extract_archive_entry_to_staging(
                        temp_guard.path(),
                        &extracted_path,
                        archive,
                        spec_for_commit.expected_bytes,
                        &cancel_for_commit,
                    )?;
                    if extracted_bytes != spec_for_commit.expected_bytes {
                        return Err(AssetError::SizeMismatch {
                            expected_bytes: spec_for_commit.expected_bytes,
                            actual_bytes: extracted_bytes,
                        });
                    }
                    if extracted_sha != spec_for_commit.sha256 {
                        return Err(AssetError::ChecksumMismatch {
                            expected: spec_for_commit.sha256.clone(),
                            actual: extracted_sha,
                        });
                    }
                    #[cfg(unix)]
                    if spec_for_commit.kind == VoiceAssetKind::OnnxRuntime {
                        use std::os::unix::fs::PermissionsExt;
                        let _ =
                            fs::set_permissions(&extracted_path, fs::Permissions::from_mode(0o755));
                    }
                    // Unlink the archive temp file inside this blocking task before publish.
                    drop(temp_guard);
                    (extracted_guard, extracted_bytes, extracted_sha)
                } else {
                    (temp_guard, actual_bytes, actual_sha256)
                };

                #[cfg(test)]
                if let Some(hook) = before_publish_hook {
                    hook();
                }
                // Re-check cancellation after directory/extraction work, immediately before publication.
                if cancel_for_commit.is_cancelled() {
                    return Err(AssetError::Cancelled);
                }
                atomic_replace_file(publish_guard.path(), &final_path)?;
                publish_guard.disarm();
                Ok((final_path, final_size, final_sha))
            })
            .await
            .map_err(|_| AssetError::Io("Staging commit task panicked".into()))??;

        if let Some(cb) = &on_progress {
            cb(DownloadProgress {
                asset_id: spec.id.clone(),
                downloaded_bytes: download_expected_bytes,
                total_bytes: download_expected_bytes,
                phase: DownloadPhase::Completed,
            });
        }

        Ok(InstalledAsset {
            asset_id: spec.id,
            path: final_path,
            size_bytes: installed_bytes,
            sha256: installed_sha256,
        })
    }

    fn read_derived_gguf_sidecar_sha256(
        &self,
        canonical_root: &Path,
        sha256_rel_path: &str,
    ) -> Result<Option<String>, AssetError> {
        let sha_path = ensure_descendant_without_symlinks(canonical_root, sha256_rel_path, false)?;
        match fs::symlink_metadata(&sha_path) {
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
                Err(AssetError::UnsafePath(
                    "Refusing non-regular derived Q8_0 GGUF checksum sidecar".into(),
                ))
            }
            Ok(_) => {
                let raw = fs::read_to_string(&sha_path).map_err(|err| {
                    AssetError::Io(format!(
                        "Failed reading derived Q8_0 GGUF checksum sidecar: {err}"
                    ))
                })?;
                Ok(Some(raw.trim().to_ascii_lowercase()))
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(AssetError::Io(format!(
                "Failed inspecting derived Q8_0 GGUF checksum sidecar: {err}"
            ))),
        }
    }

    /// Inspect a raw catalog file directly on disk (bypassing derived-GGUF virtualization)
    /// and verify exact size + SHA-256 while honoring cancellation between read chunks.
    pub(crate) fn verify_raw_asset_on_disk(
        &self,
        asset_id: &str,
        cancel: &CancellationToken,
    ) -> Result<Option<InstalledAsset>, AssetError> {
        if cancel.is_cancelled() {
            return Err(AssetError::Cancelled);
        }
        let spec = self.spec(asset_id)?;
        let Some(path) = self.installed_path(asset_id)? else {
            return Ok(None);
        };
        let meta = fs::symlink_metadata(&path)
            .map_err(|err| AssetError::Io(format!("Failed reading asset metadata: {err}")))?;
        if meta.len() != spec.expected_bytes {
            return Ok(None);
        }
        #[cfg(test)]
        self.raw_verify_hash_count
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let (size_bytes, sha256) = hash_file_streaming_cancellable(
            &path,
            spec.expected_bytes.saturating_add(1),
            Some(cancel),
        )?;
        if size_bytes == spec.expected_bytes && sha256 == spec.sha256 {
            Ok(Some(InstalledAsset {
                asset_id: spec.id.clone(),
                path,
                size_bytes,
                sha256,
            }))
        } else {
            Ok(None)
        }
    }

    /// Re-hash an installed asset on disk and check exact byte size and SHA-256 digest.
    pub fn verify(&self, asset_id: &str) -> Result<AssetVerification, AssetError> {
        let spec = self.spec(asset_id)?;
        if let Some(gguf_spec) = qwen3_derived_gguf_spec_for_weight_asset(asset_id) {
            if !self.root_dir.exists() {
                return Err(AssetError::Io(format!(
                    "Voice asset '{asset_id}' is not installed"
                )));
            }
            let canonical_root = fs::canonicalize(&self.root_dir)
                .map_err(|err| AssetError::Io(format!("Failed resolving asset root: {err}")))?;
            let gguf_path = ensure_descendant_without_symlinks(
                &canonical_root,
                gguf_spec.gguf_rel_path,
                false,
            )?;
            let meta = fs::symlink_metadata(&gguf_path).map_err(|err| {
                if err.kind() == std::io::ErrorKind::NotFound {
                    AssetError::Io(format!("Voice asset '{asset_id}' is not installed"))
                } else {
                    AssetError::Io(format!("Failed inspecting derived Q8_0 cache: {err}"))
                }
            })?;
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(AssetError::UnsafePath(format!(
                    "Refusing non-regular derived Q8_0 cache for '{asset_id}'"
                )));
            }
            let expected_source_sha = qwen3_expected_source_sha256(&self.catalog, gguf_spec)
                .unwrap_or_else(|| spec.sha256.clone());
            let header_ok = crate::dictation::qwen3_asr::validate_qwen3_q8_gguf_header(
                &gguf_path,
                Some(&expected_source_sha),
            )
            .is_ok();
            let (size_bytes, sha256) =
                hash_file_streaming(&gguf_path, meta.len().saturating_add(1))?;
            let sidecar_ok = match self
                .read_derived_gguf_sidecar_sha256(&canonical_root, gguf_spec.gguf_sha256_rel_path)?
            {
                Some(expected) => expected.len() == 64 && expected == sha256,
                None => false,
            };
            return Ok(AssetVerification {
                asset_id: spec.id.clone(),
                path: gguf_path,
                size_bytes,
                sha256,
                valid: header_ok && sidecar_ok,
            });
        }
        let path = self
            .installed_path(asset_id)?
            .ok_or_else(|| AssetError::Io(format!("Voice asset '{asset_id}' is not installed")))?;
        let (size_bytes, sha256) =
            hash_file_streaming(&path, spec.expected_bytes.saturating_add(1))?;
        let valid = size_bytes == spec.expected_bytes && sha256 == spec.sha256;
        Ok(AssetVerification {
            asset_id: spec.id.clone(),
            path,
            size_bytes,
            sha256,
            valid,
        })
    }

    /// Inspect installation and integrity status of a cataloged asset.
    ///
    /// When `verify_checksum` is `true`, performs full streaming SHA-256 verification.
    pub fn status(
        &self,
        asset_id: &str,
        verify_checksum: bool,
    ) -> Result<AssetInstallStatus, AssetError> {
        let spec = self.spec(asset_id)?;
        // For Qwen3-ASR weights, the locally derived Q8_0 GGUF is the single Installed
        // source of truth. Raw `model.safetensors` is strictly an install intermediate
        // and must never be reported as Installed on its own.
        if let Some(gguf_spec) = qwen3_derived_gguf_spec_for_weight_asset(asset_id) {
            if !self.root_dir.exists() {
                return Ok(AssetInstallStatus::NotInstalled);
            }
            let canonical_root = fs::canonicalize(&self.root_dir)
                .map_err(|err| AssetError::Io(format!("Failed resolving asset root: {err}")))?;
            let gguf_path = ensure_descendant_without_symlinks(
                &canonical_root,
                gguf_spec.gguf_rel_path,
                false,
            )?;
            let meta = match fs::symlink_metadata(&gguf_path) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    return Err(AssetError::UnsafePath(format!(
                        "Refusing symlink at derived Q8_0 cache for '{asset_id}'"
                    )));
                }
                Ok(meta) if meta.is_file() => meta,
                Ok(_) => {
                    return Err(AssetError::UnsafePath(format!(
                        "Derived Q8_0 cache path for '{asset_id}' is not a regular file"
                    )));
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    return Ok(AssetInstallStatus::NotInstalled);
                }
                Err(err) => {
                    return Err(AssetError::Io(format!(
                        "Failed inspecting derived Q8_0 cache: {err}"
                    )));
                }
            };
            let expected_source_sha = qwen3_expected_source_sha256(&self.catalog, gguf_spec)
                .unwrap_or_else(|| spec.sha256.clone());
            if let Err(reason) = crate::dictation::qwen3_asr::validate_qwen3_q8_gguf_header(
                &gguf_path,
                Some(&expected_source_sha),
            ) {
                return Ok(AssetInstallStatus::Corrupted {
                    path: gguf_path,
                    reason,
                });
            }
            // Only attribute derived GGUF bytes to the primary weight shard so multi-shard
            // bundle size summaries never double-count the single quantized file on disk.
            let is_primary_shard = gguf_spec.weight_asset_ids.first() == Some(&asset_id);
            if !verify_checksum {
                return Ok(AssetInstallStatus::Installed {
                    path: gguf_path,
                    size_bytes: if is_primary_shard { meta.len() } else { 0 },
                    verified: false,
                });
            }
            let Some(expected_sha256) = self.read_derived_gguf_sidecar_sha256(
                &canonical_root,
                gguf_spec.gguf_sha256_rel_path,
            )?
            else {
                return Ok(AssetInstallStatus::Corrupted {
                    path: gguf_path,
                    reason: "Derived Q8_0 GGUF checksum sidecar is missing".into(),
                });
            };
            if expected_sha256.len() != 64 {
                return Ok(AssetInstallStatus::Corrupted {
                    path: gguf_path,
                    reason: "Derived Q8_0 GGUF checksum sidecar is invalid".into(),
                });
            }
            let (size_bytes, actual_sha256) =
                hash_file_streaming(&gguf_path, meta.len().saturating_add(1))?;
            if expected_sha256 != actual_sha256 {
                return Ok(AssetInstallStatus::Corrupted {
                    path: gguf_path,
                    reason: format!(
                        "Derived Q8_0 GGUF SHA-256 mismatch: expected {expected_sha256}, found {actual_sha256}"
                    ),
                });
            }
            return Ok(AssetInstallStatus::Installed {
                path: gguf_path,
                size_bytes: if is_primary_shard { size_bytes } else { 0 },
                verified: true,
            });
        }
        let Some(path) = self.installed_path(asset_id)? else {
            return Ok(AssetInstallStatus::NotInstalled);
        };
        let meta = fs::symlink_metadata(&path)
            .map_err(|err| AssetError::Io(format!("Failed reading asset metadata: {err}")))?;
        let size_bytes = meta.len();
        if size_bytes != spec.expected_bytes {
            return Ok(AssetInstallStatus::Corrupted {
                path,
                reason: format!(
                    "Size mismatch: expected {} bytes, found {} bytes",
                    spec.expected_bytes, size_bytes
                ),
            });
        }
        if !verify_checksum {
            return Ok(AssetInstallStatus::Installed {
                path,
                size_bytes,
                verified: false,
            });
        }
        let verification = self.verify(asset_id)?;
        if verification.valid {
            Ok(AssetInstallStatus::Installed {
                path: verification.path,
                size_bytes: verification.size_bytes,
                verified: true,
            })
        } else {
            Ok(AssetInstallStatus::Corrupted {
                path: verification.path,
                reason: format!(
                    "SHA-256 mismatch: expected {}, found {}",
                    spec.sha256, verification.sha256
                ),
            })
        }
    }

    /// Remove an installed asset and prune empty intermediate subdirectories under `root_dir`.
    pub fn remove(&self, asset_id: &str) -> Result<RemovedAsset, AssetError> {
        let spec = self.spec(asset_id)?;
        let _in_flight_guard = self.acquire_in_flight(&spec.id, None)?;
        if !self.root_dir.exists() {
            return Ok(RemovedAsset {
                asset_id: spec.id.clone(),
                existed: false,
                freed_bytes: 0,
            });
        }
        let canonical_root = fs::canonicalize(&self.root_dir)
            .map_err(|err| AssetError::Io(format!("Failed resolving asset root: {err}")))?;
        let path = ensure_descendant_without_symlinks(&canonical_root, &spec.relative_path, false)?;
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(RemovedAsset {
                    asset_id: spec.id.clone(),
                    existed: false,
                    freed_bytes: 0,
                });
            }
            Err(err) => {
                return Err(AssetError::Io(format!(
                    "Failed inspecting asset before removal: {err}"
                )));
            }
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(AssetError::UnsafePath(format!(
                "Refusing to remove non-regular file for '{asset_id}'"
            )));
        }
        let freed_bytes = meta.len();
        fs::remove_file(&path)
            .map_err(|err| AssetError::Io(format!("Failed deleting asset file: {err}")))?;
        prune_empty_parents(&path, &canonical_root);
        Ok(RemovedAsset {
            asset_id: spec.id.clone(),
            existed: true,
            freed_bytes,
        })
    }

    /// Prune empty intermediate directories between `file_path` and `root_dir`.
    pub(crate) fn prune_empty_parents_under_root(&self, file_path: &Path) {
        let Ok(canonical_root) = fs::canonicalize(&self.root_dir) else {
            return;
        };
        if let Ok(rel) = file_path.strip_prefix(&self.root_dir) {
            prune_empty_parents(&canonical_root.join(rel), &canonical_root);
        } else {
            prune_empty_parents(file_path, &canonical_root);
        }
    }

    /// Clean up orphaned files inside `.staging/`, strictly skipping files belonging to
    /// currently in-flight downloads, and return reclaimed bytes.
    pub fn cleanup_staging(&self) -> Result<u64, AssetError> {
        if !self.root_dir.exists() {
            return Ok(0);
        }
        let canonical_root = fs::canonicalize(&self.root_dir)
            .map_err(|err| AssetError::Io(format!("Failed resolving asset root: {err}")))?;
        let staging_dir = canonical_root.join(STAGING_DIR_NAME);
        if !staging_dir.exists() {
            return Ok(0);
        }
        ensure_no_symlink_dir(&staging_dir)?;

        let entries: Vec<PathBuf> = fs::read_dir(&staging_dir)
            .map_err(|err| AssetError::Io(format!("Failed listing staging dir: {err}")))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|err| AssetError::Io(format!("Failed reading staging entry: {err}")))?
            .into_iter()
            .map(|e| e.path())
            .collect();

        let mut reclaimed = 0u64;
        for path in entries {
            let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            // Check live ownership AFTER listing so installs that started after read_dir()
            // (and pre-registered their unique filename before creation) are never deleted.
            let is_active = {
                let guard = self
                    .in_flight
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                guard
                    .values()
                    .flatten()
                    .any(|active_name| active_name == file_name)
            };
            if is_active {
                continue;
            }
            let meta = match fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                Err(err) => {
                    return Err(AssetError::Io(format!("Failed stat staging entry: {err}")));
                }
            };
            if meta.is_file() && !meta.file_type().is_symlink() && fs::remove_file(&path).is_ok() {
                reclaimed = reclaimed.saturating_add(meta.len());
            }
        }
        Ok(reclaimed)
    }

    /// Report disk usage across all installed catalog assets and staging files.
    /// Fails closed if `.staging/` has been replaced by a symlink or non-directory.
    pub fn disk_usage(&self) -> Result<VoiceAssetsDiskUsage, AssetError> {
        let mut assets = Vec::new();
        let mut installed_bytes = 0u64;
        for spec in self.catalog.list() {
            if let Some(path) = self.installed_path(&spec.id)? {
                let size_bytes = fs::symlink_metadata(&path).map(|m| m.len()).unwrap_or(0);
                installed_bytes = installed_bytes.saturating_add(size_bytes);
                assets.push(InstalledAssetUsage {
                    asset_id: spec.id.clone(),
                    kind: spec.kind,
                    path,
                    size_bytes,
                });
            }
        }
        let mut staging_bytes = if self.root_dir.exists() {
            let staging_dir = self.root_dir.join(STAGING_DIR_NAME);
            ensure_no_symlink_dir(&staging_dir)?;
            if staging_dir.exists() {
                sum_regular_files_non_recursive(&staging_dir)
            } else {
                0
            }
        } else {
            0
        };
        if self.root_dir.exists()
            && let Ok(canonical_root) = fs::canonicalize(&self.root_dir)
        {
            for gguf_spec in QWEN3_DERIVED_GGUF_SPECS {
                let Ok(gguf_path) = ensure_descendant_without_symlinks(
                    &canonical_root,
                    gguf_spec.gguf_rel_path,
                    false,
                ) else {
                    continue;
                };
                if let Ok(meta) = fs::symlink_metadata(&gguf_path)
                    && !meta.file_type().is_symlink()
                    && meta.is_file()
                {
                    installed_bytes = installed_bytes.saturating_add(meta.len());
                }
                if let Ok(sha_path) = ensure_descendant_without_symlinks(
                    &canonical_root,
                    gguf_spec.gguf_sha256_rel_path,
                    false,
                ) && let Ok(meta) = fs::symlink_metadata(&sha_path)
                    && !meta.file_type().is_symlink()
                    && meta.is_file()
                {
                    installed_bytes = installed_bytes.saturating_add(meta.len());
                }
                if let Some(parent) = gguf_path.parent()
                    && let Ok(entries) = fs::read_dir(parent)
                {
                    let gguf_file_name = gguf_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("qwen3-asr-q8_0.gguf");
                    let gguf_tmp_prefix = format!(".{gguf_file_name}.tmp.");
                    let sha_tmp_prefix = format!(".{gguf_file_name}.sha256.tmp.");
                    for entry in entries.flatten() {
                        if let Some(name) = entry.file_name().to_str()
                            && (name.starts_with(&gguf_tmp_prefix)
                                || name.starts_with(&sha_tmp_prefix))
                            && let Ok(meta) = fs::symlink_metadata(entry.path())
                            && !meta.file_type().is_symlink()
                            && meta.is_file()
                        {
                            staging_bytes = staging_bytes.saturating_add(meta.len());
                        }
                    }
                }
            }
        }
        Ok(VoiceAssetsDiskUsage {
            root_dir: self.root_dir.clone(),
            total_bytes: installed_bytes.saturating_add(staging_bytes),
            installed_bytes,
            staging_bytes,
            assets,
        })
    }

    fn spec(&self, asset_id: &str) -> Result<&VoiceAssetSpec, AssetError> {
        validate_asset_id(asset_id)?;
        self.catalog
            .get(asset_id)
            .ok_or_else(|| AssetError::UnknownAsset(asset_id.to_owned()))
    }

    fn ensure_root_dir(&self) -> Result<PathBuf, AssetError> {
        fs::create_dir_all(&self.root_dir)
            .map_err(|err| AssetError::Io(format!("Failed creating voice asset root: {err}")))?;
        fs::canonicalize(&self.root_dir)
            .map_err(|err| AssetError::Io(format!("Failed resolving voice asset root: {err}")))
    }

    fn acquire_in_flight(
        &self,
        asset_id: &str,
        staging_file_name: Option<String>,
    ) -> Result<(InFlightGuard, CleanupSignal), AssetError> {
        let mut guard = self
            .in_flight
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.contains_key(asset_id) {
            return Err(AssetError::AlreadyInProgress(asset_id.to_owned()));
        }
        guard.insert(asset_id.to_owned(), staging_file_name);
        let signal = CleanupSignal::new();
        Ok((
            InFlightGuard {
                asset_id: asset_id.to_owned(),
                in_flight: Arc::clone(&self.in_flight),
                released: signal.clone(),
            },
            signal,
        ))
    }
}

#[derive(Clone)]
struct CleanupSignal {
    tx: Arc<tokio::sync::watch::Sender<bool>>,
}

impl CleanupSignal {
    fn new() -> Self {
        let (tx, _rx) = tokio::sync::watch::channel(false);
        Self { tx: Arc::new(tx) }
    }

    fn mark_done(&self) {
        let _ = self.tx.send_replace(true);
    }

    async fn wait(&self) {
        let mut rx = self.tx.subscribe();
        let _ = rx.wait_for(|&done| done).await;
    }
}

struct InFlightGuard {
    asset_id: String,
    in_flight: Arc<Mutex<HashMap<String, Option<String>>>>,
    released: CleanupSignal,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let mut guard = self
            .in_flight
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.remove(&self.asset_id);
        drop(guard);
        self.released.mark_done();
    }
}

struct StagingTempGuard {
    path: PathBuf,
    armed: bool,
}

impl StagingTempGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for StagingTempGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn extract_archive_entry_to_staging(
    archive_path: &Path,
    output_path: &Path,
    archive: &ArchiveExtractSpec,
    max_bytes: u64,
    cancel: &CancellationToken,
) -> Result<(u64, String), AssetError> {
    let target = archive.entry_path.trim_start_matches("./");
    match archive.format {
        ArchiveFormat::TarGz => {
            let archive_file = open_regular_file_nofollow(archive_path)?;
            let gz = flate2::read::GzDecoder::new(archive_file);
            let mut tar = tar::Archive::new(gz);
            let entries = tar.entries().map_err(|err| {
                AssetError::Io(format!("Failed reading tar.gz voice asset archive: {err}"))
            })?;
            for entry in entries {
                if cancel.is_cancelled() {
                    return Err(AssetError::Cancelled);
                }
                let mut entry = entry.map_err(|err| {
                    AssetError::Io(format!("Failed reading tar entry in voice asset: {err}"))
                })?;
                let raw_path = entry
                    .path()
                    .map_err(|err| AssetError::Io(format!("Invalid tar entry path: {err}")))?;
                let normalized = raw_path.to_string_lossy().replace('\\', "/");
                let normalized = normalized.trim_start_matches("./");
                if normalized != target {
                    continue;
                }
                if !entry.header().entry_type().is_file() {
                    return Err(AssetError::UnsafePath(format!(
                        "Archive entry '{target}' is not a regular file"
                    )));
                }
                return copy_reader_to_staging(&mut entry, output_path, max_bytes, cancel);
            }
            Err(AssetError::Io(format!(
                "Archive entry '{target}' not found in tar.gz voice asset"
            )))
        }
        ArchiveFormat::Zip => {
            let archive_file = open_regular_file_nofollow(archive_path)?;
            let mut zip = zip::ZipArchive::new(archive_file).map_err(|err| {
                AssetError::Io(format!("Failed opening zip voice asset archive: {err}"))
            })?;
            let mut entry = zip.by_name(target).map_err(|err| {
                AssetError::Io(format!(
                    "Archive entry '{target}' not found in zip voice asset: {err}"
                ))
            })?;
            if !entry.is_file() {
                return Err(AssetError::UnsafePath(format!(
                    "Archive entry '{target}' is not a regular file"
                )));
            }
            copy_reader_to_staging(&mut entry, output_path, max_bytes, cancel)
        }
    }
}

fn copy_reader_to_staging<R: Read>(
    reader: &mut R,
    output_path: &Path,
    max_bytes: u64,
    cancel: &CancellationToken,
) -> Result<(u64, String), AssetError> {
    let mut out = create_staging_file_exclusive(output_path)?;
    let mut hasher = Sha256::new();
    let mut total = 0u64;
    let mut buf = vec![0u8; STREAM_READ_BUFFER_BYTES];
    loop {
        if cancel.is_cancelled() {
            return Err(AssetError::Cancelled);
        }
        let n = reader
            .read(&mut buf)
            .map_err(|err| AssetError::Io(format!("Failed reading archived voice asset: {err}")))?;
        if n == 0 {
            break;
        }
        let next = total.saturating_add(n as u64);
        if next > max_bytes {
            return Err(AssetError::SizeLimitExceeded {
                limit_bytes: max_bytes,
                observed_bytes: next,
            });
        }
        out.write_all(&buf[..n]).map_err(|err| {
            AssetError::Io(format!("Failed writing extracted voice asset: {err}"))
        })?;
        hasher.update(&buf[..n]);
        total = next;
    }
    out.sync_all()
        .map_err(|err| AssetError::Io(format!("Failed syncing extracted voice asset: {err}")))?;
    Ok((total, hex::encode(hasher.finalize())))
}

/// Validate a voice asset identifier against injection and traversal characters.
pub fn validate_asset_id(asset_id: &str) -> Result<(), AssetError> {
    if asset_id.is_empty() || asset_id.len() > MAX_ASSET_ID_CHARS {
        return Err(AssetError::InvalidSpec(format!(
            "asset_id must be 1..={MAX_ASSET_ID_CHARS} ASCII characters"
        )));
    }
    if asset_id.starts_with('.') || asset_id.contains("..") {
        return Err(AssetError::UnsafePath(format!(
            "asset_id '{asset_id}' contains disallowed path sequence"
        )));
    }
    if !asset_id
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(AssetError::InvalidSpec(format!(
            "asset_id '{asset_id}' may only contain lowercase ASCII letters, digits, '.', '_', or '-'"
        )));
    }
    Ok(())
}

/// Validate that a relative POSIX path cannot traverse outside the voice asset root
/// and is safe across macOS, Linux, and Windows filesystems.
pub fn validate_relative_asset_path(relative_path: &str) -> Result<(), AssetError> {
    if relative_path.is_empty() || relative_path.len() > MAX_RELATIVE_PATH_CHARS {
        return Err(AssetError::UnsafePath(format!(
            "relative_path must be 1..={MAX_RELATIVE_PATH_CHARS} bytes"
        )));
    }
    if relative_path.contains('\0')
        || relative_path.chars().any(char::is_control)
        || relative_path.contains('\\')
        || relative_path.contains(':')
        || relative_path.starts_with('/')
        || relative_path.ends_with('/')
        || relative_path.contains("//")
    {
        return Err(AssetError::UnsafePath(
            "relative_path contains forbidden path characters or empty segments".into(),
        ));
    }
    let path = Path::new(relative_path);
    if path.is_absolute() {
        return Err(AssetError::UnsafePath(
            "relative_path must be relative".into(),
        ));
    }
    let segments: Vec<&str> = relative_path.split('/').collect();
    if segments.first().copied() == Some(STAGING_DIR_NAME) {
        return Err(AssetError::UnsafePath(
            "relative_path may not target internal staging directory".into(),
        ));
    }
    for segment in &segments {
        if segment.is_empty() || *segment == "." || *segment == ".." {
            return Err(AssetError::UnsafePath(
                "relative_path contains disallowed path segment".into(),
            ));
        }
        if segment.ends_with(' ') || segment.ends_with('.') {
            return Err(AssetError::UnsafePath(
                "relative_path segment must not end with space or dot".into(),
            ));
        }
        let stem = segment.split('.').next().unwrap_or(segment);
        let upper = stem.to_ascii_uppercase();
        if WINDOWS_RESERVED_DEVICE_NAMES.contains(&upper.as_str()) {
            return Err(AssetError::UnsafePath(format!(
                "relative_path segment '{segment}' uses a Windows reserved device name"
            )));
        }
    }
    let mut normal_count = 0usize;
    for comp in path.components() {
        match comp {
            Component::Normal(seg) if !seg.is_empty() => {
                normal_count += 1;
            }
            _ => {
                return Err(AssetError::UnsafePath(
                    "relative_path contains disallowed path component".into(),
                ));
            }
        }
    }
    if normal_count != segments.len() {
        return Err(AssetError::UnsafePath(
            "relative_path normalization mismatch".into(),
        ));
    }
    Ok(())
}

/// Validate a 64-character lowercase hexadecimal SHA-256 digest.
pub fn validate_sha256_hex(digest: &str) -> Result<(), AssetError> {
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(AssetError::InvalidSpec(
            "sha256 must be a 64-character lowercase hexadecimal digest".into(),
        ));
    }
    Ok(())
}

fn is_disallowed_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    let is_cgnat = octets[0] == 100 && (64..=127).contains(&octets[1]);
    let is_benchmark = octets[0] == 198 && (octets[1] == 18 || octets[1] == 19);
    ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_multicast()
        || ip.is_broadcast()
        || ip.is_documentation()
        || is_cgnat
        || is_benchmark
}

fn is_disallowed_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return is_disallowed_ipv4(mapped);
    }
    let seg0 = ip.segments()[0];
    let is_ula = (seg0 & 0xfe00) == 0xfc00;
    let is_link_local = (seg0 & 0xffc0) == 0xfe80;
    ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() || is_ula || is_link_local
}

fn is_non_public_or_loopback_host(url: &Url) -> bool {
    if is_loopback_url(url) {
        return true;
    }
    let Some(host) = url.host_str() else {
        return true;
    };
    let normalized = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if normalized.is_empty() || normalized == "localhost" || normalized.ends_with(".localhost") {
        return true;
    }
    if let Ok(ip) = normalized.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => is_disallowed_ipv4(v4),
            IpAddr::V6(v6) => is_disallowed_ipv6(v6),
        };
    }
    false
}

fn validate_download_url(raw: &str, allow_loopback_http: bool) -> Result<Url, AssetError> {
    let url = Url::parse(raw)
        .map_err(|_| AssetError::UntrustedUrl("Invalid voice asset download URL".into()))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(AssetError::UntrustedUrl(
            "Voice asset download URL must not embed credentials".into(),
        ));
    }
    let is_loopback = is_loopback_url(&url);
    match url.scheme() {
        "https" => {
            if is_non_public_or_loopback_host(&url) && !(allow_loopback_http && is_loopback) {
                return Err(AssetError::UntrustedUrl(
                    "Voice asset downloads forbid loopback, private, link-local, or reserved hosts"
                        .into(),
                ));
            }
            Ok(url)
        }
        "http" if allow_loopback_http && is_loopback => Ok(url),
        _ => Err(AssetError::UntrustedUrl(
            "Voice asset downloads require public HTTPS (or authorized loopback HTTP in tests)"
                .into(),
        )),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct UrlOrigin {
    scheme: String,
    host: String,
    port: Option<u16>,
}

impl UrlOrigin {
    fn from_url(url: &Url) -> Self {
        Self {
            scheme: url.scheme().to_ascii_lowercase(),
            host: url
                .host_str()
                .unwrap_or_default()
                .trim_end_matches('.')
                .to_ascii_lowercase(),
            port: url.port_or_known_default(),
        }
    }
}

fn validate_redirect_target(
    initial_origin: &UrlOrigin,
    initial_scheme: &str,
    target: &Url,
    allow_loopback_http: bool,
    allowed_redirect_hosts: &[String],
) -> Result<(), AssetError> {
    // Never permit HTTPS -> HTTP downgrade even when loopback HTTP is enabled for tests.
    if initial_scheme == "https" && target.scheme() != "https" {
        return Err(AssetError::UntrustedUrl(
            "Refusing HTTPS-to-HTTP downgrade redirect for voice asset".into(),
        ));
    }

    // Re-validate full URL trust boundary (including private/loopback IP blocking).
    let allow_loopback_for_hop = allow_loopback_http && initial_scheme == "http";
    validate_download_url(target.as_str(), allow_loopback_for_hop)?;

    // Same-origin redirects are allowed once trust checks pass.
    if UrlOrigin::from_url(target) == *initial_origin {
        return Ok(());
    }

    // Cross-origin redirects require an explicit trusted HTTPS host allowlist
    // and must target the default HTTPS port (443).
    let is_default_https_port = target.port().is_none() || target.port() == Some(443);
    if target.scheme() == "https"
        && is_default_https_port
        && !is_non_public_or_loopback_host(target)
        && let Some(host) = target.host_str()
    {
        let normalized = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
        if allowed_redirect_hosts.iter().any(|allowed| {
            if let Some(suffix) = allowed.strip_prefix('.') {
                !suffix.is_empty()
                    && normalized.len() > suffix.len() + 1
                    && normalized.ends_with(allowed)
            } else {
                allowed == &normalized
            }
        }) {
            return Ok(());
        }
    }

    Err(AssetError::UntrustedUrl(
        "Cross-origin redirect denied for voice asset download".into(),
    ))
}

fn ensure_no_symlink_dir(path: &Path) -> Result<(), AssetError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(AssetError::UnsafePath(format!(
            "Refusing symlink directory at {}",
            path.display()
        ))),
        Ok(meta) if !meta.is_dir() => Err(AssetError::UnsafePath(format!(
            "Expected directory at {}",
            path.display()
        ))),
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(AssetError::Io(format!(
            "Failed inspecting directory: {err}"
        ))),
    }
}

fn ensure_descendant_without_symlinks(
    canonical_root: &Path,
    relative_path: &str,
    must_exist: bool,
) -> Result<PathBuf, AssetError> {
    validate_relative_asset_path(relative_path)?;
    let mut cursor = canonical_root.to_path_buf();
    for segment in relative_path.split('/') {
        cursor.push(segment);
        match fs::symlink_metadata(&cursor) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(AssetError::UnsafePath(format!(
                        "Refusing symlink along asset path '{}'",
                        relative_path
                    )));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                if must_exist {
                    return Err(AssetError::DownloadFailed(format!(
                        "Source asset '{}' does not exist",
                        relative_path
                    )));
                }
            }
            Err(err) => {
                return Err(AssetError::Io(format!(
                    "Failed inspecting asset path component: {err}"
                )));
            }
        }
    }
    if !cursor.starts_with(canonical_root) {
        return Err(AssetError::UnsafePath(
            "Resolved asset path escapes root directory".into(),
        ));
    }
    Ok(cursor)
}

fn create_staging_file_exclusive(path: &Path) -> Result<File, AssetError> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    options
        .open(path)
        .map_err(|err| AssetError::Io(format!("Failed creating staging file: {err}")))
}

fn open_regular_file_nofollow(path: &Path) -> Result<File, AssetError> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options
        .open(path)
        .map_err(|err| AssetError::Io(format!("Failed opening asset file: {err}")))?;
    let meta = file
        .metadata()
        .map_err(|err| AssetError::Io(format!("Failed inspecting open asset file: {err}")))?;
    if !meta.is_file() {
        return Err(AssetError::UnsafePath(
            "Asset target is not a regular file".into(),
        ));
    }
    Ok(file)
}

fn atomic_replace_file(staging_path: &Path, final_path: &Path) -> Result<(), AssetError> {
    // Rust's std::fs::rename already requests replacement on both Unix and Windows
    // (MoveFileExW with MOVEFILE_REPLACE_EXISTING). On failure, leave the existing
    // destination file untouched and surface the original I/O error directly.
    fs::rename(staging_path, final_path)
        .map_err(|err| AssetError::Io(format!("Failed moving staged asset into place: {err}")))
}

fn hash_file_streaming(path: &Path, max_bytes: u64) -> Result<(u64, String), AssetError> {
    hash_file_streaming_cancellable(path, max_bytes, None)
}

fn hash_file_streaming_cancellable(
    path: &Path,
    max_bytes: u64,
    cancel: Option<&CancellationToken>,
) -> Result<(u64, String), AssetError> {
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(AssetError::Cancelled);
    }
    let mut file = open_regular_file_nofollow(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; STREAM_READ_BUFFER_BYTES];
    let mut total = 0u64;
    loop {
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return Err(AssetError::Cancelled);
        }
        let read = file
            .read(&mut buf)
            .map_err(|err| AssetError::Io(format!("Failed reading asset: {err}")))?;
        if read == 0 {
            break;
        }
        total = total.saturating_add(read as u64);
        if total > max_bytes {
            return Err(AssetError::SizeLimitExceeded {
                limit_bytes: max_bytes,
                observed_bytes: total,
            });
        }
        hasher.update(&buf[..read]);
    }
    Ok((total, hex::encode(hasher.finalize())))
}

fn prune_empty_parents(file_path: &Path, root: &Path) {
    let mut current = file_path.parent();
    while let Some(dir) = current {
        if dir == root || !dir.starts_with(root) {
            break;
        }
        if fs::remove_dir(dir).is_err() {
            break;
        }
        current = dir.parent();
    }
}

fn sum_regular_files_non_recursive(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        if let Ok(meta) = fs::symlink_metadata(entry.path())
            && meta.is_file()
            && !meta.file_type().is_symlink()
        {
            total = total.saturating_add(meta.len());
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tempfile::TempDir;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn sha256_hex(bytes: &[u8]) -> String {
        hex::encode(Sha256::digest(bytes))
    }

    fn test_spec(id: &str, rel_path: &str, url: String, payload: &[u8]) -> VoiceAssetSpec {
        VoiceAssetSpec {
            id: id.into(),
            kind: VoiceAssetKind::VadModel,
            display_name: "Test Voice Model".into(),
            version: "1.0.0".into(),
            license: "MIT".into(),
            relative_path: rel_path.into(),
            download_url: url,
            sha256: sha256_hex(payload),
            expected_bytes: payload.len() as u64,
            platform: None,
            archive_extract: None,
        }
    }

    #[test]
    fn builtin_catalog_and_spec_validation_enforce_license_path_and_ssrf_boundaries() {
        let catalog = VoiceAssetCatalog::builtin();
        let silero = catalog
            .get(SILERO_VAD_V5_ASSET_ID)
            .expect("silero-vad-v5 must exist");
        assert_eq!(silero.license, "MIT");
        assert_eq!(silero.expected_bytes, SILERO_VAD_V5_BYTES);
        assert_eq!(silero.sha256, SILERO_VAD_V5_SHA256);

        // GPL / AGPL / non-Category-A licenses are rejected fail-closed.
        let mut gpl_spec = silero.clone();
        gpl_spec.id = "tinyasr-gpl".into();
        gpl_spec.license = "GPL-3.0-or-later".into();
        assert!(matches!(
            gpl_spec.validate().unwrap_err(),
            AssetError::DisallowedLicense { .. }
        ));

        // Path traversal, duplicate/trailing slashes, Windows reserved names, trailing dot/space.
        for bad_path in [
            "../escape.onnx",
            "vad/../../escape.onnx",
            "/etc/passwd",
            "vad\\model.onnx",
            ".staging/hijack.onnx",
            "C:/model.onnx",
            "vad//model.onnx",
            "vad/model.onnx/",
            "vad/CON.onnx",
            "vad/nul",
            "vad/com1.bin",
            "vad/lpt9.onnx",
            "vad/model. ",
            "vad/model.",
            "",
        ] {
            assert!(
                validate_relative_asset_path(bad_path).is_err(),
                "path '{bad_path}' must be rejected"
            );
        }

        // Unsafe asset IDs are rejected.
        for bad_id in ["", "../evil", ".hidden", "UpperCase", "has/slash"] {
            assert!(
                validate_asset_id(bad_id).is_err(),
                "asset_id '{bad_id}' must be rejected"
            );
        }

        // Default validate() rejects loopback, private, link-local, unspecified, and multicast URLs.
        for bad_url in [
            "http://example.com/model.onnx",
            "http://127.0.0.1:8080/model.onnx",
            "https://127.0.0.1/model.onnx",
            "https://[::1]/model.onnx",
            "https://localhost/model.onnx",
            "https://sub.localhost/model.onnx",
            "https://169.254.169.254/latest/meta-data/",
            "https://10.0.0.1/model.onnx",
            "https://172.16.0.1/model.onnx",
            "https://192.168.1.10/model.onnx",
            "https://0.0.0.0/model.onnx",
            "https://224.0.0.1/model.onnx",
            "https://[::ffff:127.0.0.1]/model.onnx",
            "https://user:pass@example.com/model.onnx",
        ] {
            assert!(
                validate_download_url(bad_url, false).is_err(),
                "default policy must reject '{bad_url}'"
            );
        }

        let mut loopback_spec = silero.clone();
        loopback_spec.download_url = "http://127.0.0.1:8080/model.onnx".into();
        assert!(loopback_spec.validate().is_err());
        assert!(loopback_spec.validate_with_loopback_allowed().is_ok());

        // Public HTTPS passes default validation; private non-loopback fails even with loopback enabled.
        assert!(validate_download_url("https://example.com/model.onnx", false).is_ok());
        assert!(validate_download_url("http://127.0.0.1:8080/model.onnx", true).is_ok());
        assert!(validate_download_url("https://169.254.169.254/model.onnx", true).is_err());
        assert!(validate_download_url("https://10.0.0.1/model.onnx", true).is_err());
    }

    #[test]
    fn redirect_trust_boundary_blocks_cross_origin_downgrade_and_ssrf_targets() {
        let initial = Url::parse("https://models.example.com/v1/silero_vad.onnx").unwrap();
        let origin = UrlOrigin::from_url(&initial);

        // Same-origin HTTPS redirect is allowed.
        let same_origin = Url::parse("https://models.example.com/v2/silero_vad.onnx").unwrap();
        assert!(validate_redirect_target(&origin, "https", &same_origin, false, &[]).is_ok());

        // Cross-origin redirect is rejected unless host is explicitly allowlisted.
        let cross_origin = Url::parse("https://cdn.other.example/silero_vad.onnx").unwrap();
        assert!(validate_redirect_target(&origin, "https", &cross_origin, false, &[]).is_err());
        assert!(
            validate_redirect_target(
                &origin,
                "https",
                &cross_origin,
                false,
                &["cdn.other.example".into()],
            )
            .is_ok()
        );

        // HTTPS -> HTTP downgrade is always rejected, even on same host or with allow_loopback.
        let downgrade = Url::parse("http://models.example.com/v2/silero_vad.onnx").unwrap();
        assert!(validate_redirect_target(&origin, "https", &downgrade, true, &[]).is_err());

        // Redirects to loopback / metadata / private IPs are always rejected.
        for ssrf_target in [
            "https://127.0.0.1/secret",
            "http://127.0.0.1:8080/secret",
            "https://[::1]/secret",
            "https://169.254.169.254/latest/meta-data/",
            "https://10.0.0.5/internal",
            "https://192.168.1.1/admin",
        ] {
            let target = Url::parse(ssrf_target).unwrap();
            assert!(
                validate_redirect_target(&origin, "https", &target, true, &["127.0.0.1".into()])
                    .is_err(),
                "redirect to '{ssrf_target}' must be blocked"
            );
        }
    }

    #[tokio::test]
    async fn http_redirect_enforcement_over_real_loopback_blocks_cross_origin_and_excess_hops() {
        let payload = b"same-origin-redirect-asset-payload!".repeat(16);

        // Server A serves:
        // 1) /same -> 302 to /final (same origin -> succeeds)
        // 2) /cross -> 302 to Server B (different port = different origin -> rejected)
        // 3) /loop -> 302 to /loop (exceeds MAX_HTTP_REDIRECTS -> rejected)
        // 4) /ssrf -> 302 to https://169.254.169.254/x -> rejected
        let listener_a = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_a = listener_a.local_addr().unwrap();
        let listener_b = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_b = listener_b.local_addr().unwrap();

        let body_a = payload.clone();
        let server_a = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener_a.accept().await else {
                    break;
                };
                let body = body_a.clone();
                tokio::spawn(async move {
                    let mut req_buf = [0u8; 2048];
                    let n = socket.read(&mut req_buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&req_buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let resp = match path {
                        "/same" => format!(
                            "HTTP/1.1 302 Found\r\nLocation: http://{addr_a}/final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        ),
                        "/final" => {
                            let hdr = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            );
                            let _ = socket.write_all(hdr.as_bytes()).await;
                            let _ = socket.write_all(&body).await;
                            return;
                        }
                        "/cross" => format!(
                            "HTTP/1.1 302 Found\r\nLocation: http://{addr_b}/evil\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        ),
                        "/loop" => format!(
                            "HTTP/1.1 302 Found\r\nLocation: http://{addr_a}/loop\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        ),
                        "/ssrf" => "HTTP/1.1 302 Found\r\nLocation: https://169.254.169.254/meta\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),
                        _ => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),
                    };
                    let _ = socket.write_all(resp.as_bytes()).await;
                });
            }
        });

        let root = TempDir::new().unwrap();
        let specs = [
            test_spec(
                "same-origin",
                "vad/same/model.onnx",
                format!("http://{addr_a}/same"),
                &payload,
            ),
            test_spec(
                "cross-origin",
                "vad/cross/model.onnx",
                format!("http://{addr_a}/cross"),
                &payload,
            ),
            test_spec(
                "redirect-loop",
                "vad/loop/model.onnx",
                format!("http://{addr_a}/loop"),
                &payload,
            ),
            test_spec(
                "redirect-ssrf",
                "vad/ssrf/model.onnx",
                format!("http://{addr_a}/ssrf"),
                &payload,
            ),
        ];
        let manager = VoiceAssetManager::new(
            root.path(),
            VoiceAssetCatalog::from_specs_allowing_loopback(specs).unwrap(),
            Arc::new(HttpAssetSource::with_loopback_allowed(
                maka_network::Policy::default(),
            )),
        );

        // Same-origin redirect succeeds and verifies SHA-256.
        let installed = manager
            .install("same-origin", CancellationToken::new(), None)
            .await
            .unwrap();
        assert_eq!(installed.size_bytes, payload.len() as u64);

        // Cross-origin redirect to Server B is blocked without ever touching Server B.
        let err_cross = manager
            .install("cross-origin", CancellationToken::new(), None)
            .await
            .unwrap_err();
        assert!(matches!(err_cross, AssetError::DownloadFailed(_)));
        assert_eq!(manager.installed_path("cross-origin").unwrap(), None);

        // Excess redirect hops are blocked.
        let err_loop = manager
            .install("redirect-loop", CancellationToken::new(), None)
            .await
            .unwrap_err();
        assert!(matches!(err_loop, AssetError::DownloadFailed(_)));

        // Redirect to link-local metadata IP is blocked.
        let err_ssrf = manager
            .install("redirect-ssrf", CancellationToken::new(), None)
            .await
            .unwrap_err();
        assert!(matches!(err_ssrf, AssetError::DownloadFailed(_)));
        assert_eq!(manager.disk_usage().unwrap().staging_bytes, 0);

        server_a.abort();
        drop(listener_b);
    }

    #[tokio::test]
    async fn atomic_install_verify_disk_usage_and_remove_via_local_mirror() {
        let root = TempDir::new().unwrap();
        let mirror = TempDir::new().unwrap();
        let payload = b"synthetic-silero-vad-weights-payload-0123456789abcdef".repeat(64);
        let rel = "vad/silero-vad-v5/silero_vad.onnx";
        let mirror_file = mirror.path().join(rel);
        fs::create_dir_all(mirror_file.parent().unwrap()).unwrap();
        fs::write(&mirror_file, &payload).unwrap();

        let spec = test_spec(
            "test-vad",
            rel,
            "https://example.invalid/silero_vad.onnx".into(),
            &payload,
        );
        let catalog = VoiceAssetCatalog::from_specs([spec.clone()]).unwrap();
        let source = Arc::new(LocalFileAssetSource::new(mirror.path()).with_chunk_bytes(256));
        let manager = VoiceAssetManager::new(root.path(), catalog, source);

        assert_eq!(
            manager.status("test-vad", false).unwrap(),
            AssetInstallStatus::NotInstalled
        );
        assert_eq!(manager.disk_usage().unwrap().total_bytes, 0);

        let progress_events = Arc::new(Mutex::new(Vec::<DownloadProgress>::new()));
        let progress_capture = Arc::clone(&progress_events);
        let installed = manager
            .install(
                "test-vad",
                CancellationToken::new(),
                Some(Arc::new(move |p| {
                    progress_capture.lock().unwrap().push(p);
                })),
            )
            .await
            .unwrap();

        assert_eq!(installed.size_bytes, payload.len() as u64);
        assert_eq!(installed.sha256, spec.sha256);
        assert!(installed.path.exists());

        // Staging dir must have zero leftover temporary files.
        let usage = manager.disk_usage().unwrap();
        assert_eq!(usage.installed_bytes, payload.len() as u64);
        assert_eq!(usage.staging_bytes, 0);
        assert_eq!(usage.assets.len(), 1);

        let events = progress_events.lock().unwrap();
        assert!(events.iter().any(|p| p.phase == DownloadPhase::Downloading));
        assert!(events.iter().any(|p| p.phase == DownloadPhase::Verifying));
        assert_eq!(events.last().unwrap().phase, DownloadPhase::Completed);
        drop(events);

        // Full SHA-256 verification succeeds.
        assert!(manager.verify("test-vad").unwrap().valid);
        assert!(matches!(
            manager.status("test-vad", true).unwrap(),
            AssetInstallStatus::Installed { verified: true, .. }
        ));

        // Corrupting the file on disk is detected immediately by status/verify.
        let mut tampered = payload.clone();
        tampered[0] ^= 0xFF;
        fs::write(&installed.path, &tampered).unwrap();
        assert!(!manager.verify("test-vad").unwrap().valid);
        assert!(matches!(
            manager.status("test-vad", true).unwrap(),
            AssetInstallStatus::Corrupted { .. }
        ));

        // Removing deletes the file, prunes empty directories, and reclaims bytes.
        let removed = manager.remove("test-vad").unwrap();
        assert!(removed.existed);
        assert_eq!(removed.freed_bytes, payload.len() as u64);
        assert_eq!(
            manager.status("test-vad", false).unwrap(),
            AssetInstallStatus::NotInstalled
        );
        assert!(!root.path().join("vad").exists());
    }

    #[tokio::test]
    async fn checksum_mismatch_and_cancellation_leave_zero_staging_or_target_artifacts() {
        let root = TempDir::new().unwrap();
        let mirror = TempDir::new().unwrap();
        let real_bytes = vec![0x42u8; 4096];
        let rel = "vad/test/model.onnx";
        let mirror_file = mirror.path().join(rel);
        fs::create_dir_all(mirror_file.parent().unwrap()).unwrap();
        fs::write(&mirror_file, &real_bytes).unwrap();

        // 1. Wrong SHA-256 must fail closed and leave no target or staging file.
        let mut bad_spec = test_spec(
            "bad-sha",
            rel,
            "https://example.invalid/model.onnx".into(),
            &real_bytes,
        );
        bad_spec.sha256 = "0".repeat(64);

        let manager = VoiceAssetManager::new(
            root.path(),
            VoiceAssetCatalog::from_specs([bad_spec]).unwrap(),
            Arc::new(LocalFileAssetSource::new(mirror.path()).with_chunk_bytes(512)),
        );
        let err = manager
            .install("bad-sha", CancellationToken::new(), None)
            .await
            .unwrap_err();
        assert!(matches!(err, AssetError::ChecksumMismatch { .. }));
        assert_eq!(manager.installed_path("bad-sha").unwrap(), None);
        assert_eq!(manager.disk_usage().unwrap().staging_bytes, 0);

        // 2. Cancellation mid-download must leave zero staging or target files.
        let good_spec = test_spec(
            "cancel-mid",
            rel,
            "https://example.invalid/model.onnx".into(),
            &real_bytes,
        );
        let cancel = CancellationToken::new();
        let cancel_trigger = cancel.clone();
        let chunks_seen = Arc::new(AtomicUsize::new(0));
        let chunks_clone = Arc::clone(&chunks_seen);
        let manager2 = VoiceAssetManager::new(
            root.path(),
            VoiceAssetCatalog::from_specs([good_spec]).unwrap(),
            Arc::new(LocalFileAssetSource::new(mirror.path()).with_chunk_bytes(256)),
        );
        let err = manager2
            .install(
                "cancel-mid",
                cancel,
                Some(Arc::new(move |_| {
                    if chunks_clone.fetch_add(1, Ordering::SeqCst) == 1 {
                        cancel_trigger.cancel();
                    }
                })),
            )
            .await
            .unwrap_err();
        assert_eq!(err, AssetError::Cancelled);
        assert_eq!(manager2.installed_path("cancel-mid").unwrap(), None);
        assert_eq!(manager2.disk_usage().unwrap().staging_bytes, 0);
    }

    #[tokio::test]
    async fn http_loopback_source_downloads_atomically_and_rejects_oversized_response() {
        let payload = b"loopback-http-voice-asset-bytes!".repeat(32);
        let oversized = vec![0x99u8; payload.len() + 128];

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let good_body = payload.clone();
        let big_body = oversized.clone();
        let server = tokio::spawn(async move {
            for idx in 0..2 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut req_buf = vec![0u8; 2048];
                let _ = socket.read(&mut req_buf).await.unwrap();
                let body = if idx == 0 { &good_body } else { &big_body };
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                socket.write_all(header.as_bytes()).await.unwrap();
                socket.write_all(body).await.unwrap();
            }
        });

        let root = TempDir::new().unwrap();
        let url = format!("http://{addr}/silero_vad.onnx");
        let spec = test_spec("http-vad", "vad/http/model.onnx", url, &payload);
        let manager = VoiceAssetManager::new(
            root.path(),
            VoiceAssetCatalog::from_specs_allowing_loopback([spec]).unwrap(),
            Arc::new(HttpAssetSource::with_loopback_allowed(
                maka_network::Policy::default(),
            )),
        );

        let installed = manager
            .install("http-vad", CancellationToken::new(), None)
            .await
            .unwrap();
        assert_eq!(installed.size_bytes, payload.len() as u64);
        assert!(manager.verify("http-vad").unwrap().valid);

        // Second request serves oversized payload -> rejected immediately, existing valid asset preserved!
        let err = manager
            .install("http-vad", CancellationToken::new(), None)
            .await
            .unwrap_err();
        assert!(matches!(err, AssetError::SizeLimitExceeded { .. }));
        assert!(manager.verify("http-vad").unwrap().valid);
        assert_eq!(manager.disk_usage().unwrap().staging_bytes, 0);

        server.await.unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn symlink_escape_inside_asset_root_and_staging_dir_are_rejected_fail_closed() {
        let root = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let outside_file = outside.path().join("secret.bin");
        fs::write(&outside_file, b"secret").unwrap();

        let vad_dir = root.path().join("vad");
        fs::create_dir_all(&vad_dir).unwrap();
        std::os::unix::fs::symlink(outside.path(), vad_dir.join("escape")).unwrap();

        let spec = test_spec(
            "sym-test",
            "vad/escape/secret.bin",
            "https://example.invalid/secret.bin".into(),
            b"secret",
        );
        let manager = VoiceAssetManager::new(
            root.path(),
            VoiceAssetCatalog::from_specs([spec]).unwrap(),
            Arc::new(LocalFileAssetSource::new(outside.path())),
        );
        assert!(matches!(
            manager.installed_path("sym-test").unwrap_err(),
            AssetError::UnsafePath(_)
        ));
        assert!(matches!(
            manager.remove("sym-test").unwrap_err(),
            AssetError::UnsafePath(_)
        ));

        // Symlinked .staging directory must fail closed in disk_usage() instead of returning 0.
        let root2 = TempDir::new().unwrap();
        std::os::unix::fs::symlink(outside.path(), root2.path().join(STAGING_DIR_NAME)).unwrap();
        let manager2 = VoiceAssetManager::new(
            root2.path(),
            VoiceAssetCatalog::new(),
            Arc::new(LocalFileAssetSource::new(outside.path())),
        );
        assert!(matches!(
            manager2.disk_usage().unwrap_err(),
            AssetError::UnsafePath(_)
        ));
    }

    #[tokio::test]
    async fn cancel_during_verifying_preserves_existing_file_and_never_emits_completed() {
        let root = TempDir::new().unwrap();
        let mirror = TempDir::new().unwrap();
        let rel = "vad/verify-cancel/model.onnx";
        fs::create_dir_all(mirror.path().join("vad/verify-cancel")).unwrap();

        let v1_bytes = b"installed-version-1-valid-bytes!".repeat(16);
        let v2_bytes = b"replacement-version-2-new-bytes!".repeat(16);

        // 1. Install valid v1 first.
        fs::write(mirror.path().join(rel), &v1_bytes).unwrap();
        let spec_v1 = test_spec(
            "verify-cancel",
            rel,
            "https://example.invalid/v1.onnx".into(),
            &v1_bytes,
        );
        let mgr_v1 = VoiceAssetManager::new(
            root.path(),
            VoiceAssetCatalog::from_specs([spec_v1]).unwrap(),
            Arc::new(LocalFileAssetSource::new(mirror.path())),
        );
        let installed_v1 = mgr_v1
            .install("verify-cancel", CancellationToken::new(), None)
            .await
            .unwrap();
        assert_eq!(fs::read(&installed_v1.path).unwrap(), v1_bytes);

        // 2. Attempt to upgrade to valid v2, but cancel inside the Verifying callback.
        fs::write(mirror.path().join(rel), &v2_bytes).unwrap();
        let spec_v2 = test_spec(
            "verify-cancel",
            rel,
            "https://example.invalid/v2.onnx".into(),
            &v2_bytes,
        );
        let mgr_v2 = VoiceAssetManager::new(
            root.path(),
            VoiceAssetCatalog::from_specs([spec_v2]).unwrap(),
            Arc::new(LocalFileAssetSource::new(mirror.path())),
        );

        let cancel = CancellationToken::new();
        let cancel_on_verify = cancel.clone();
        let phases = Arc::new(Mutex::new(Vec::<DownloadPhase>::new()));
        let phases_cb = Arc::clone(&phases);

        let err = mgr_v2
            .install(
                "verify-cancel",
                cancel,
                Some(Arc::new(move |progress| {
                    phases_cb.lock().unwrap().push(progress.phase);
                    if progress.phase == DownloadPhase::Verifying {
                        cancel_on_verify.cancel();
                    }
                })),
            )
            .await
            .unwrap_err();

        assert_eq!(err, AssetError::Cancelled);
        let seen_phases = phases.lock().unwrap();
        assert!(seen_phases.contains(&DownloadPhase::Verifying));
        assert!(
            !seen_phases.contains(&DownloadPhase::Completed),
            "cancelled install must never emit Completed"
        );
        drop(seen_phases);

        // Previous v1 file must remain completely intact and staging must be empty.
        assert_eq!(fs::read(&installed_v1.path).unwrap(), v1_bytes);
        assert!(mgr_v1.verify("verify-cancel").unwrap().valid);
        assert_eq!(mgr_v2.disk_usage().unwrap().staging_bytes, 0);
    }

    #[tokio::test]
    async fn dropping_install_future_leaves_zero_orphan_staging_files() {
        struct HangingAfterWriteSource {
            started: Arc<tokio::sync::Notify>,
        }

        impl AssetSource for HangingAfterWriteSource {
            fn fetch<'a>(
                &'a self,
                _spec: &'a VoiceAssetSpec,
                mut writer: StagingWriter,
                _cancel: CancellationToken,
            ) -> BoxFuture<'a, Result<StagingWriter, AssetError>> {
                Box::pin(async move {
                    writer.write_chunk(b"partial-bytes")?;
                    self.started.notify_one();
                    futures_util::future::pending::<()>().await;
                    Ok(writer)
                })
            }
        }

        let root = TempDir::new().unwrap();
        let payload = vec![0x11u8; 512];
        let spec = test_spec(
            "drop-test",
            "vad/drop/model.onnx",
            "https://example.invalid/drop.onnx".into(),
            &payload,
        );
        let started = Arc::new(tokio::sync::Notify::new());
        let manager = Arc::new(VoiceAssetManager::new(
            root.path(),
            VoiceAssetCatalog::from_specs([spec]).unwrap(),
            Arc::new(HangingAfterWriteSource {
                started: Arc::clone(&started),
            }),
        ));

        let mgr_task = Arc::clone(&manager);
        let handle = tokio::spawn(async move {
            let _ = mgr_task
                .install("drop-test", CancellationToken::new(), None)
                .await;
        });
        started.notified().await;
        handle.abort();
        let _ = handle.await;

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            if manager.disk_usage().unwrap().staging_bytes == 0 {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "off-executor blocking staging cleanup did not finish in time"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(manager.disk_usage().unwrap().staging_bytes, 0);
        assert_eq!(manager.installed_path("drop-test").unwrap(), None);
    }

    #[tokio::test]
    async fn archive_extraction_supports_tgz_and_zip_and_rejects_mismatched_digests() {
        // Confirm all 6 platform ONNX Runtime v1.22.0 specs validate cleanly under ASF Category A.
        for platform in [
            AssetPlatform::MacosArm64,
            AssetPlatform::MacosX64,
            AssetPlatform::LinuxX64,
            AssetPlatform::LinuxArm64,
            AssetPlatform::WindowsX64,
            AssetPlatform::WindowsArm64,
        ] {
            let spec = VoiceAssetSpec::onnx_runtime(platform);
            assert_eq!(spec.id, ONNX_RUNTIME_ASSET_ID);
            assert_eq!(spec.license, "MIT");
            assert!(spec.archive_extract.is_some());
            spec.validate()
                .expect("built-in ONNX Runtime v1.22.0 spec must be valid");
        }

        // GitHub Release CDN redirects are allowed for https://github.com specs; spoofed hosts denied.
        let gh_origin = UrlOrigin::from_url(&Url::parse(ORT_MACOS_ARM64_URL).unwrap());
        let allowed_cdn = vec![
            ".hf.co".to_owned(),
            "release-assets.githubusercontent.com".to_owned(),
            "objects.githubusercontent.com".to_owned(),
        ];
        assert!(
            validate_redirect_target(
                &gh_origin,
                "https",
                &Url::parse(
                    "https://release-assets.githubusercontent.com/github-production-release-asset/foo"
                )
                .unwrap(),
                false,
                &allowed_cdn,
            )
            .is_ok()
        );
        assert!(
            validate_redirect_target(
                &gh_origin,
                "https",
                &Url::parse("https://release-assets.githubusercontent.com.evil.com/foo").unwrap(),
                false,
                &allowed_cdn,
            )
            .is_err()
        );

        let root = TempDir::new().unwrap();
        let mirror = TempDir::new().unwrap();
        let lib_bytes = b"synthetic-extracted-onnxruntime-library-bytes".repeat(16);
        let lib_sha = sha256_hex(&lib_bytes);

        // 1. Build a real .tgz archive containing the target entry.
        let tgz_entry = "onnxruntime-test/lib/libonnxruntime.dylib";
        let mut gz_encoder =
            flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        {
            let mut tar_builder = tar::Builder::new(&mut gz_encoder);
            let mut header = tar::Header::new_gnu();
            header.set_size(lib_bytes.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            tar_builder
                .append_data(&mut header, tgz_entry, &lib_bytes[..])
                .unwrap();
            tar_builder.finish().unwrap();
        }
        let tgz_bytes = gz_encoder.finish().unwrap();
        let tgz_rel = "runtime/test-ort.dylib";
        fs::create_dir_all(mirror.path().join("runtime")).unwrap();
        fs::write(mirror.path().join(tgz_rel), &tgz_bytes).unwrap();

        // 2. Build a real .zip archive containing the target entry.
        let zip_entry = "onnxruntime-win/lib/onnxruntime.dll";
        let mut zip_buf = std::io::Cursor::new(Vec::new());
        {
            let mut zip_writer = zip::ZipWriter::new(&mut zip_buf);
            zip_writer
                .start_file(zip_entry, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip_writer.write_all(&lib_bytes).unwrap();
            zip_writer.finish().unwrap();
        }
        let zip_bytes = zip_buf.into_inner();
        let zip_rel = "runtime/test-ort.dll";
        fs::write(mirror.path().join(zip_rel), &zip_bytes).unwrap();

        let tgz_spec = VoiceAssetSpec {
            id: "test-ort-tgz".into(),
            kind: VoiceAssetKind::OnnxRuntime,
            display_name: "Test ORT TGZ".into(),
            version: "1.22.0".into(),
            license: "MIT".into(),
            relative_path: tgz_rel.into(),
            download_url: "https://example.invalid/ort.tgz".into(),
            sha256: lib_sha.clone(),
            expected_bytes: lib_bytes.len() as u64,
            platform: None,
            archive_extract: Some(ArchiveExtractSpec {
                format: ArchiveFormat::TarGz,
                entry_path: tgz_entry.into(),
                archive_sha256: sha256_hex(&tgz_bytes),
                archive_expected_bytes: tgz_bytes.len() as u64,
            }),
        };
        let zip_spec = VoiceAssetSpec {
            id: "test-ort-zip".into(),
            kind: VoiceAssetKind::OnnxRuntime,
            display_name: "Test ORT ZIP".into(),
            version: "1.22.0".into(),
            license: "MIT".into(),
            relative_path: zip_rel.into(),
            download_url: "https://example.invalid/ort.zip".into(),
            sha256: lib_sha.clone(),
            expected_bytes: lib_bytes.len() as u64,
            platform: None,
            archive_extract: Some(ArchiveExtractSpec {
                format: ArchiveFormat::Zip,
                entry_path: zip_entry.into(),
                archive_sha256: sha256_hex(&zip_bytes),
                archive_expected_bytes: zip_bytes.len() as u64,
            }),
        };
        let bad_lib_sha_spec = VoiceAssetSpec {
            id: "test-ort-bad-sha".into(),
            sha256: "0".repeat(64),
            ..tgz_spec.clone()
        };

        let catalog =
            VoiceAssetCatalog::from_specs([tgz_spec, zip_spec, bad_lib_sha_spec]).unwrap();
        let manager = VoiceAssetManager::new(
            root.path(),
            catalog,
            Arc::new(LocalFileAssetSource::new(mirror.path())),
        );

        let installed_tgz = manager
            .install("test-ort-tgz", CancellationToken::new(), None)
            .await
            .unwrap();
        assert_eq!(installed_tgz.size_bytes, lib_bytes.len() as u64);
        assert_eq!(installed_tgz.sha256, lib_sha);
        assert_eq!(fs::read(&installed_tgz.path).unwrap(), lib_bytes);
        assert!(manager.verify("test-ort-tgz").unwrap().valid);

        let installed_zip = manager
            .install("test-ort-zip", CancellationToken::new(), None)
            .await
            .unwrap();
        assert_eq!(installed_zip.size_bytes, lib_bytes.len() as u64);
        assert_eq!(installed_zip.sha256, lib_sha);
        assert_eq!(fs::read(&installed_zip.path).unwrap(), lib_bytes);
        assert!(manager.verify("test-ort-zip").unwrap().valid);

        let err = manager
            .install("test-ort-bad-sha", CancellationToken::new(), None)
            .await
            .unwrap_err();
        assert!(matches!(err, AssetError::ChecksumMismatch { .. }));
        assert_eq!(manager.disk_usage().unwrap().staging_bytes, 0);
    }

    #[test]
    fn windows_arm64_platform_recognition_and_ort_spec_are_valid() {
        assert_eq!(
            AssetPlatform::from_os_arch("windows", "aarch64"),
            Some(AssetPlatform::WindowsArm64)
        );
        assert_eq!(
            AssetPlatform::from_os_arch("windows", "x86_64"),
            Some(AssetPlatform::WindowsX64)
        );
        assert_eq!(
            AssetPlatform::from_os_arch("macos", "aarch64"),
            Some(AssetPlatform::MacosArm64)
        );
        assert_eq!(
            AssetPlatform::from_os_arch("macos", "x86_64"),
            Some(AssetPlatform::MacosX64)
        );
        assert_eq!(
            AssetPlatform::from_os_arch("linux", "x86_64"),
            Some(AssetPlatform::LinuxX64)
        );
        assert_eq!(
            AssetPlatform::from_os_arch("linux", "aarch64"),
            Some(AssetPlatform::LinuxArm64)
        );
        assert_eq!(AssetPlatform::from_os_arch("windows", "x86"), None);
        assert_eq!(AssetPlatform::from_os_arch("freebsd", "aarch64"), None);
        assert_eq!(
            AssetPlatform::current(),
            AssetPlatform::from_os_arch(std::env::consts::OS, std::env::consts::ARCH)
        );

        assert_eq!(AssetPlatform::WindowsArm64.label(), "Windows arm64");
        assert_eq!(
            AssetPlatform::WindowsArm64.onnxruntime_dylib_filename(),
            "onnxruntime.dll"
        );

        let serialized = serde_json::to_string(&AssetPlatform::WindowsArm64).unwrap();
        assert_eq!(serialized, r#""windows_arm64""#);
        let deserialized: AssetPlatform = serde_json::from_str(&serialized).unwrap();
        assert_eq!(deserialized, AssetPlatform::WindowsArm64);

        let spec = VoiceAssetSpec::onnx_runtime(AssetPlatform::WindowsArm64);
        spec.validate()
            .expect("Windows ARM64 ONNX Runtime v1.22.0 spec must be valid");
        assert_eq!(spec.id, ONNX_RUNTIME_ASSET_ID);
        assert_eq!(spec.kind, VoiceAssetKind::OnnxRuntime);
        assert_eq!(spec.version, ONNX_RUNTIME_VERSION);
        assert_eq!(spec.license, ONNX_RUNTIME_LICENSE);
        assert_eq!(spec.platform, Some(AssetPlatform::WindowsArm64));
        assert_eq!(
            spec.relative_path,
            "runtime/onnxruntime-1.22.0/onnxruntime.dll"
        );
        assert_eq!(spec.download_url, ORT_WINDOWS_ARM64_URL);
        assert_eq!(spec.sha256, ORT_WINDOWS_ARM64_LIB_SHA256);
        assert_eq!(spec.expected_bytes, ORT_WINDOWS_ARM64_LIB_BYTES);

        let extract = spec
            .archive_extract
            .as_ref()
            .expect("Windows ARM64 ONNX Runtime must use ZIP extraction");
        assert_eq!(extract.format, ArchiveFormat::Zip);
        assert_eq!(extract.entry_path, ORT_WINDOWS_ARM64_ENTRY);
        assert_eq!(extract.archive_sha256, ORT_WINDOWS_ARM64_ARCHIVE_SHA256);
        assert_eq!(
            extract.archive_expected_bytes,
            ORT_WINDOWS_ARM64_ARCHIVE_BYTES
        );

        assert_ne!(
            ORT_WINDOWS_ARM64_ARCHIVE_SHA256,
            ORT_WINDOWS_X64_ARCHIVE_SHA256
        );
        assert_ne!(ORT_WINDOWS_ARM64_LIB_SHA256, ORT_WINDOWS_X64_LIB_SHA256);
    }

    #[tokio::test]
    async fn windows_arm64_ort_zip_extraction_verification_and_platform_gate() {
        let root = TempDir::new().unwrap();
        let mirror = TempDir::new().unwrap();

        let dll_bytes = b"synthetic-windows-arm64-onnxruntime-dll-payload".repeat(16);
        let dll_sha = sha256_hex(&dll_bytes);

        let mut zip_buf = std::io::Cursor::new(Vec::new());
        {
            let mut zip_writer = zip::ZipWriter::new(&mut zip_buf);
            zip_writer
                .start_file(
                    ORT_WINDOWS_ARM64_ENTRY,
                    zip::write::SimpleFileOptions::default(),
                )
                .unwrap();
            zip_writer.write_all(&dll_bytes).unwrap();
            zip_writer.finish().unwrap();
        }
        let zip_bytes = zip_buf.into_inner();
        let zip_sha = sha256_hex(&zip_bytes);

        let builtin = VoiceAssetSpec::onnx_runtime(AssetPlatform::WindowsArm64);
        let mirror_path = mirror.path().join(&builtin.relative_path);
        fs::create_dir_all(mirror_path.parent().unwrap()).unwrap();
        fs::write(&mirror_path, &zip_bytes).unwrap();

        let extract_spec = VoiceAssetSpec {
            id: "test-ort-win-arm64".into(),
            relative_path: builtin.relative_path.clone(),
            sha256: dll_sha.clone(),
            expected_bytes: dll_bytes.len() as u64,
            platform: None,
            archive_extract: Some(ArchiveExtractSpec {
                format: ArchiveFormat::Zip,
                entry_path: ORT_WINDOWS_ARM64_ENTRY.into(),
                archive_sha256: zip_sha.clone(),
                archive_expected_bytes: zip_bytes.len() as u64,
            }),
            ..builtin.clone()
        };
        let bad_archive_sha_spec = VoiceAssetSpec {
            id: "test-ort-win-arm64-bad-archive-sha".into(),
            archive_extract: Some(ArchiveExtractSpec {
                format: ArchiveFormat::Zip,
                entry_path: ORT_WINDOWS_ARM64_ENTRY.into(),
                archive_sha256: "f".repeat(64),
                archive_expected_bytes: zip_bytes.len() as u64,
            }),
            ..extract_spec.clone()
        };
        let bad_dll_sha_spec = VoiceAssetSpec {
            id: "test-ort-win-arm64-bad-dll-sha".into(),
            sha256: "0".repeat(64),
            ..extract_spec.clone()
        };

        let catalog = VoiceAssetCatalog::from_specs([
            builtin.clone(),
            extract_spec,
            bad_archive_sha_spec,
            bad_dll_sha_spec,
        ])
        .unwrap();
        let manager = VoiceAssetManager::new(
            root.path(),
            catalog,
            Arc::new(LocalFileAssetSource::new(mirror.path())),
        );

        let installed = manager
            .install("test-ort-win-arm64", CancellationToken::new(), None)
            .await
            .unwrap();
        assert_eq!(installed.size_bytes, dll_bytes.len() as u64);
        assert_eq!(installed.sha256, dll_sha);
        assert_eq!(
            installed.path,
            manager.resolve_asset_path("test-ort-win-arm64").unwrap()
        );
        assert!(
            installed
                .path
                .ends_with("runtime/onnxruntime-1.22.0/onnxruntime.dll")
        );
        assert_eq!(fs::read(&installed.path).unwrap(), dll_bytes);
        assert!(manager.verify("test-ort-win-arm64").unwrap().valid);

        let bad_archive_err = manager
            .install(
                "test-ort-win-arm64-bad-archive-sha",
                CancellationToken::new(),
                None,
            )
            .await
            .unwrap_err();
        assert!(matches!(
            bad_archive_err,
            AssetError::ChecksumMismatch { .. }
        ));

        let bad_dll_err = manager
            .install(
                "test-ort-win-arm64-bad-dll-sha",
                CancellationToken::new(),
                None,
            )
            .await
            .unwrap_err();
        assert!(matches!(bad_dll_err, AssetError::ChecksumMismatch { .. }));
        assert_eq!(manager.disk_usage().unwrap().staging_bytes, 0);

        #[cfg(not(all(target_os = "windows", target_arch = "aarch64")))]
        {
            let platform_err = manager
                .install(ONNX_RUNTIME_ASSET_ID, CancellationToken::new(), None)
                .await
                .unwrap_err();
            assert_eq!(
                platform_err,
                AssetError::UnsupportedPlatform {
                    asset_id: ONNX_RUNTIME_ASSET_ID.into(),
                    required: AssetPlatform::WindowsArm64,
                }
            );
            assert!(platform_err.to_string().contains("Windows arm64"));
        }
    }

    #[tokio::test]
    async fn cleanup_signal_handles_pre_notified_and_concurrent_mark_done_without_hanging() {
        // 1. mark_done() called before wait() must resolve immediately.
        let pre = CleanupSignal::new();
        pre.mark_done();
        tokio::time::timeout(Duration::from_secs(2), pre.wait())
            .await
            .expect("pre-notified CleanupSignal::wait must not hang");

        // 2. Concurrent mark_done() racing with wait() must never lose wakeup.
        for _ in 0..200 {
            let signal = CleanupSignal::new();
            let notifier = signal.clone();
            let handle = tokio::spawn(async move {
                tokio::task::yield_now().await;
                notifier.mark_done();
            });
            tokio::time::timeout(Duration::from_secs(2), signal.wait())
                .await
                .expect("concurrent CleanupSignal::wait must not lose wakeup");
            handle.await.unwrap();
        }
    }

    #[tokio::test]
    async fn aborted_install_during_commit_retains_reservation_and_never_undoes_remove() {
        use std::sync::Barrier;

        let root = TempDir::new().unwrap();
        let mirror = TempDir::new().unwrap();
        let rel = "vad/commit-abort/model.onnx";
        fs::create_dir_all(mirror.path().join("vad/commit-abort")).unwrap();

        let payload = b"commit-phase-abort-regression-payload!".repeat(16);
        fs::write(mirror.path().join(rel), &payload).unwrap();
        let spec = test_spec(
            "commit-abort",
            rel,
            "https://example.invalid/commit-abort.onnx".into(),
            &payload,
        );

        let enter_commit = Arc::new(Barrier::new(2));
        let release_commit = Arc::new(Barrier::new(2));
        let enter_hook = Arc::clone(&enter_commit);
        let release_hook = Arc::clone(&release_commit);

        let manager = Arc::new(
            VoiceAssetManager::new(
                root.path(),
                VoiceAssetCatalog::from_specs([spec.clone()]).unwrap(),
                Arc::new(LocalFileAssetSource::new(mirror.path())),
            )
            .with_before_commit_publish_hook(Arc::new(move || {
                enter_hook.wait();
                release_hook.wait();
            })),
        );

        let m1 = Arc::clone(&manager);
        let install_handle = tokio::spawn(async move {
            m1.install("commit-abort", CancellationToken::new(), None)
                .await
        });

        // Wait until install() has entered the blocking commit task (after directory prep, before rename).
        let enter_wait = Arc::clone(&enter_commit);
        tokio::task::spawn_blocking(move || enter_wait.wait())
            .await
            .unwrap();

        // Abort the outer install future while the blocking commit is still running!
        install_handle.abort();
        let _ = install_handle.await;

        // Reservation MUST still be held by the blocking commit task, so remove() MUST be rejected.
        let early_rm = manager.remove("commit-abort").unwrap_err();
        assert_eq!(
            early_rm,
            AssetError::AlreadyInProgress("commit-abort".into())
        );

        // Release the detached blocking commit so it finishes publication and drops its reservation.
        let release_wait = Arc::clone(&release_commit);
        tokio::task::spawn_blocking(move || release_wait.wait())
            .await
            .unwrap();

        // Once remove() is accepted after the commit finishes, the old install can never undo it.
        let removed = loop {
            match manager.remove("commit-abort") {
                Ok(removed) => break removed,
                Err(AssetError::AlreadyInProgress(_)) => {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                Err(other) => panic!("unexpected remove error: {other:?}"),
            }
        };
        assert!(removed.existed);
        assert_eq!(removed.freed_bytes, payload.len() as u64);
        assert_eq!(manager.installed_path("commit-abort").unwrap(), None);
        assert_eq!(manager.disk_usage().unwrap().staging_bytes, 0);

        // Also verify cancellation triggered after directory prep (right before rename) preserves
        // the previously installed file and leaves zero staging residue.
        let v1_bytes = b"existing-v1-before-post-dir-cancel!".repeat(16);
        fs::write(mirror.path().join(rel), &v1_bytes).unwrap();
        let spec_v1 = test_spec(
            "commit-abort",
            rel,
            "https://example.invalid/v1.onnx".into(),
            &v1_bytes,
        );
        let mgr_v1 = VoiceAssetManager::new(
            root.path(),
            VoiceAssetCatalog::from_specs([spec_v1]).unwrap(),
            Arc::new(LocalFileAssetSource::new(mirror.path())),
        );
        let installed_v1 = mgr_v1
            .install("commit-abort", CancellationToken::new(), None)
            .await
            .unwrap();

        fs::write(mirror.path().join(rel), &payload).unwrap();
        let cancel_pre_publish = CancellationToken::new();
        let cancel_trigger = cancel_pre_publish.clone();
        let mgr_v2 = VoiceAssetManager::new(
            root.path(),
            VoiceAssetCatalog::from_specs([spec]).unwrap(),
            Arc::new(LocalFileAssetSource::new(mirror.path())),
        )
        .with_before_commit_publish_hook(Arc::new(move || {
            cancel_trigger.cancel();
        }));
        let err = mgr_v2
            .install("commit-abort", cancel_pre_publish, None)
            .await
            .unwrap_err();
        assert_eq!(err, AssetError::Cancelled);
        assert_eq!(fs::read(&installed_v1.path).unwrap(), v1_bytes);
        assert!(mgr_v1.verify("commit-abort").unwrap().valid);
        assert_eq!(mgr_v2.disk_usage().unwrap().staging_bytes, 0);
    }

    #[tokio::test]
    async fn cleanup_staging_preserves_active_install_and_concurrent_install_rejected() {
        struct SlowSource {
            bytes: Vec<u8>,
            started: Arc<tokio::sync::Notify>,
            release: Arc<tokio::sync::Notify>,
        }

        impl AssetSource for SlowSource {
            fn fetch<'a>(
                &'a self,
                _spec: &'a VoiceAssetSpec,
                mut writer: StagingWriter,
                cancel: CancellationToken,
            ) -> BoxFuture<'a, Result<StagingWriter, AssetError>> {
                Box::pin(async move {
                    // Write half before pausing so the active .part file has non-zero bytes on disk.
                    let mid = self.bytes.len() / 2;
                    writer.write_chunk(&self.bytes[..mid])?;
                    self.started.notify_one();
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => return Err(AssetError::Cancelled),
                        _ = self.release.notified() => {}
                    }
                    writer.write_chunk(&self.bytes[mid..])?;
                    Ok(writer)
                })
            }
        }

        let root = TempDir::new().unwrap();
        let payload = vec![0x77u8; 1024];
        let spec = test_spec(
            "concurrent-vad",
            "vad/concurrent/model.onnx",
            "https://example.invalid/model.onnx".into(),
            &payload,
        );
        let started = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let manager = Arc::new(VoiceAssetManager::new(
            root.path(),
            VoiceAssetCatalog::from_specs([spec]).unwrap(),
            Arc::new(SlowSource {
                bytes: payload.clone(),
                started: Arc::clone(&started),
                release: Arc::clone(&release),
            }),
        ));

        let m1 = Arc::clone(&manager);
        let first = tokio::spawn(async move {
            m1.install("concurrent-vad", CancellationToken::new(), None)
                .await
        });
        started.notified().await;

        // Duplicate concurrent install of same asset_id is rejected.
        let dup_err = manager
            .install("concurrent-vad", CancellationToken::new(), None)
            .await
            .unwrap_err();
        assert_eq!(
            dup_err,
            AssetError::AlreadyInProgress("concurrent-vad".into())
        );

        // Place an orphaned .part file alongside the active download's .part file.
        let orphan = root.path().join(STAGING_DIR_NAME).join("stale.part");
        fs::write(&orphan, vec![0u8; 512]).unwrap();

        // cleanup_staging() MUST reclaim ONLY the orphan (512 B) and preserve the active .part file!
        let reclaimed = manager.cleanup_staging().unwrap();
        assert_eq!(reclaimed, 512);
        assert!(!orphan.exists());

        // Releasing the active install must succeed and pass full SHA-256 verification.
        release.notify_one();
        let installed = first.await.unwrap().unwrap();
        assert_eq!(installed.size_bytes, 1024);
        assert!(manager.verify("concurrent-vad").unwrap().valid);
        assert_eq!(manager.disk_usage().unwrap().staging_bytes, 0);

        // Short/truncated mirror payload fails with SizeMismatch and leaves no target file.
        let root2 = TempDir::new().unwrap();
        let mirror2 = TempDir::new().unwrap();
        let rel = "vad/short/model.onnx";
        fs::create_dir_all(mirror2.path().join("vad/short")).unwrap();
        fs::write(mirror2.path().join(rel), b"too-short").unwrap();
        let short_spec = test_spec(
            "short-vad",
            rel,
            "https://example.invalid/short.onnx".into(),
            &payload,
        );
        let manager2 = VoiceAssetManager::new(
            root2.path(),
            VoiceAssetCatalog::from_specs([short_spec]).unwrap(),
            Arc::new(LocalFileAssetSource::new(mirror2.path())),
        );
        let err = manager2
            .install("short-vad", CancellationToken::new(), None)
            .await
            .unwrap_err();
        assert_eq!(
            err,
            AssetError::SizeMismatch {
                expected_bytes: 1024,
                actual_bytes: 9,
            }
        );
        assert_eq!(manager2.installed_path("short-vad").unwrap(), None);
        assert_eq!(manager2.disk_usage().unwrap().staging_bytes, 0);
    }

    #[test]
    fn builtin_catalog_registers_verified_mit_whisper_base_assets_and_safe_subdomain_redirects() {
        let catalog = VoiceAssetCatalog::builtin();
        for (id, expected_bytes, expected_sha) in [
            (
                WHISPER_BASE_INT8_ENCODER_ASSET_ID,
                WHISPER_BASE_INT8_ENCODER_BYTES,
                WHISPER_BASE_INT8_ENCODER_SHA256,
            ),
            (
                WHISPER_BASE_INT8_DECODER_ASSET_ID,
                WHISPER_BASE_INT8_DECODER_BYTES,
                WHISPER_BASE_INT8_DECODER_SHA256,
            ),
            (
                WHISPER_BASE_INT8_TOKENS_ASSET_ID,
                WHISPER_BASE_INT8_TOKENS_BYTES,
                WHISPER_BASE_INT8_TOKENS_SHA256,
            ),
            (
                WHISPER_SMALL_INT8_ENCODER_ASSET_ID,
                WHISPER_SMALL_INT8_ENCODER_BYTES,
                WHISPER_SMALL_INT8_ENCODER_SHA256,
            ),
            (
                WHISPER_SMALL_INT8_DECODER_ASSET_ID,
                WHISPER_SMALL_INT8_DECODER_BYTES,
                WHISPER_SMALL_INT8_DECODER_SHA256,
            ),
            (
                WHISPER_SMALL_INT8_TOKENS_ASSET_ID,
                WHISPER_SMALL_INT8_TOKENS_BYTES,
                WHISPER_SMALL_INT8_TOKENS_SHA256,
            ),
        ] {
            let spec = catalog.get(id).expect("whisper asset registered");
            assert_eq!(spec.license, "MIT");
            assert_eq!(spec.platform, None);
            assert_eq!(spec.expected_bytes, expected_bytes);
            assert_eq!(spec.sha256, expected_sha);
            assert_eq!(spec.sha256.len(), 64);
            assert!(spec.validate().is_ok());
        }

        let origin_url = Url::parse("https://huggingface.co/repo/resolve/main/file.onnx").unwrap();
        let origin = UrlOrigin::from_url(&origin_url);
        let allowed = vec![".hf.co".to_owned()];

        // Legitimate HuggingFace CDN subdomain passes
        assert!(
            validate_redirect_target(
                &origin,
                "https",
                &Url::parse("https://us.aws.cdn.hf.co/xet-bridge-us/blob").unwrap(),
                false,
                &allowed,
            )
            .is_ok()
        );

        // Bare apex or lookalike spoofed suffix is denied
        assert!(
            validate_redirect_target(
                &origin,
                "https",
                &Url::parse("https://hf.co/blob").unwrap(),
                false,
                &allowed,
            )
            .is_err()
        );
        assert!(
            validate_redirect_target(
                &origin,
                "https",
                &Url::parse("https://evil-hf.co/blob").unwrap(),
                false,
                &allowed,
            )
            .is_err()
        );
        // Bare dot-prefixed, suffix-prefix spoofing, double trailing dot, non-443 port, and downgrade are denied
        for denied_url in [
            "https://.hf.co/blob",
            "https://hf.co.evil.com/blob",
            "https://us.aws.cdn.hf.co../blob",
            "https://us.aws.cdn.hf.co:8443/blob",
            "http://us.aws.cdn.hf.co/blob",
            "https://evil.com/blob",
        ] {
            if let Ok(parsed) = Url::parse(denied_url) {
                assert!(
                    validate_redirect_target(&origin, "https", &parsed, false, &allowed).is_err(),
                    "redirect target {denied_url} must be denied"
                );
            }
        }

        // Explicit default port 443 and single trailing dot on allowed CDN subdomain pass
        assert!(
            validate_redirect_target(
                &origin,
                "https",
                &Url::parse("https://us.aws.cdn.hf.co:443/xet-bridge-us/blob").unwrap(),
                false,
                &allowed,
            )
            .is_ok()
        );
        assert!(
            validate_redirect_target(
                &origin,
                "https",
                &Url::parse("https://us.aws.cdn.hf.co./xet-bridge-us/blob").unwrap(),
                false,
                &allowed,
            )
            .is_ok()
        );

        // Multi-hop redirect chain: huggingface.co -> cdn.hf.co (ok) -> evil.com (denied)
        let hop1 = Url::parse("https://cdn-lfs-us-1.hf.co/repos/blob").unwrap();
        assert!(validate_redirect_target(&origin, "https", &hop1, false, &allowed).is_ok());
        let hop2 = Url::parse("https://evil.com/steal").unwrap();
        assert!(validate_redirect_target(&origin, "https", &hop2, false, &allowed).is_err());
    }

    #[tokio::test]
    async fn install_rejects_unsupported_platform_without_network_request() {
        struct PanicIfCalledSource;

        impl AssetSource for PanicIfCalledSource {
            fn fetch<'a>(
                &'a self,
                _spec: &'a VoiceAssetSpec,
                _writer: StagingWriter,
                _cancel: CancellationToken,
            ) -> BoxFuture<'a, Result<StagingWriter, AssetError>> {
                panic!("AssetSource::fetch must not be called for an unsupported platform");
            }
        }

        let unsupported_platform = match AssetPlatform::current() {
            Some(AssetPlatform::MacosArm64) => AssetPlatform::WindowsX64,
            _ => AssetPlatform::MacosArm64,
        };
        let payload = b"platform-gated-payload";
        let mut spec = test_spec(
            "platform-only-model",
            "asr/platform-only.bin",
            "https://example.com/platform-only.bin".into(),
            payload,
        );
        spec.platform = Some(unsupported_platform);
        let catalog = VoiceAssetCatalog::from_specs_allowing_loopback([spec]).unwrap();
        let root = tempfile::tempdir().unwrap();
        let manager = VoiceAssetManager::new(
            root.path().to_path_buf(),
            catalog,
            Arc::new(PanicIfCalledSource),
        );

        let err = manager
            .install("platform-only-model", CancellationToken::new(), None)
            .await
            .unwrap_err();
        assert_eq!(
            err,
            AssetError::UnsupportedPlatform {
                asset_id: "platform-only-model".into(),
                required: unsupported_platform,
            }
        );
        assert_eq!(err.code(), "voice_asset_unsupported_platform");
        assert!(err.to_string().contains("not supported on this platform"));
    }

    #[test]
    fn disk_usage_includes_qwen3_derived_gguf_and_stale_tmp_files() {
        let root = tempfile::tempdir().unwrap();
        let gguf_path = root.path().join(QWEN3_ASR_0_6B_Q8_GGUF_RELATIVE_PATH);
        let parent = gguf_path.parent().unwrap();
        fs::create_dir_all(parent).unwrap();
        fs::write(&gguf_path, vec![0u8; 4096]).unwrap();
        let stale_tmp = parent.join(".qwen3-asr-0.6b-q8_0.gguf.tmp.deadbeef");
        let stale_sha_tmp = parent.join(".qwen3-asr-0.6b-q8_0.gguf.sha256.tmp.cafebabe");
        fs::write(&stale_tmp, vec![1u8; 512]).unwrap();
        fs::write(&stale_sha_tmp, vec![2u8; 64]).unwrap();

        let catalog = VoiceAssetCatalog::builtin();
        let manager = VoiceAssetManager::with_http(
            root.path().to_path_buf(),
            maka_network::Policy::default(),
        );
        let _ = catalog;
        let usage = manager.disk_usage().unwrap();
        assert_eq!(usage.installed_bytes, 4096);
        assert_eq!(usage.staging_bytes, 576);
        assert_eq!(usage.total_bytes, 4672);

        let reclaimed = crate::dictation::qwen3_asr::cleanup_stale_qwen3_gguf_temps(&gguf_path);
        assert_eq!(reclaimed, 576);
        assert!(!stale_tmp.exists());
        assert!(!stale_sha_tmp.exists());
    }

    #[test]
    fn multimodal_catalog_registers_verified_apache2_qwen3_llm_models_and_tracks_modality_usage() {
        let catalog = VoiceAssetCatalog::builtin();
        let llm_specs = catalog.by_modality(LocalModelModality::Llm);
        assert_eq!(
            llm_specs.len(),
            maka_providers::builtin_local::BUILTIN_LOCAL_MODELS.len()
        );
        let ids: Vec<&str> = llm_specs.iter().map(|s| s.id.as_str()).collect();
        assert!(ids.contains(&QWEN3_0_6B_Q4KM_ASSET_ID));
        assert!(ids.contains(&QWEN3_1_7B_Q4KM_ASSET_ID));
        assert!(ids.contains(&QWEN3_4B_Q4KM_ASSET_ID));
        for entry in maka_providers::builtin_local::BUILTIN_LOCAL_MODELS {
            let spec = catalog
                .get(entry.id)
                .unwrap_or_else(|| panic!("missing built-in LLM '{}' in catalog", entry.id));
            assert_eq!(spec.display_name, entry.display_name);
            assert_eq!(spec.license, entry.license);
            assert_eq!(spec.relative_path, entry.relative_path);
            assert_eq!(spec.download_url, entry.download_url);
            assert_eq!(spec.sha256, entry.sha256);
            assert_eq!(spec.expected_bytes, entry.expected_bytes);
        }

        for spec in &llm_specs {
            spec.validate()
                .expect("curated LLM spec must pass validation");
            assert_eq!(spec.license, "Apache-2.0");
            assert_eq!(spec.kind, VoiceAssetKind::LlmModel);
            assert_eq!(spec.kind.modality(), Some(LocalModelModality::Llm));
            assert!(spec.download_url.starts_with("https://huggingface.co/"));
        }

        assert_eq!(
            VoiceAssetKind::AsrModel.modality(),
            Some(LocalModelModality::Asr)
        );
        assert_eq!(VoiceAssetKind::VadModel.modality(), None);
        assert!(!catalog.by_modality(LocalModelModality::Asr).is_empty());

        // Verify disk usage tracks both LLM and ASR assets together
        let root = TempDir::new().unwrap();
        let llm_path = root.path().join(QWEN3_0_6B_Q4KM_RELATIVE_PATH);
        fs::create_dir_all(llm_path.parent().unwrap()).unwrap();
        fs::write(&llm_path, vec![7u8; 2048]).unwrap();

        let asr_path = root.path().join(WHISPER_BASE_INT8_TOKENS_RELATIVE_PATH);
        fs::create_dir_all(asr_path.parent().unwrap()).unwrap();
        fs::write(&asr_path, vec![3u8; 512]).unwrap();

        let manager = VoiceAssetManager::with_http(
            root.path().to_path_buf(),
            maka_network::Policy::default(),
        );
        let usage = manager.disk_usage().unwrap();
        assert_eq!(usage.installed_bytes, 2560);
        assert_eq!(usage.assets.len(), 2);
    }

    #[test]
    fn builtin_catalog_pins_qwen3_asr_1_7b_manifest_with_valid_sha256_and_bounds() {
        let catalog = VoiceAssetCatalog::builtin();
        let expected_ids = [
            (
                QWEN3_ASR_1_7B_CONFIG_ASSET_ID,
                QWEN3_ASR_1_7B_CONFIG_BYTES,
                QWEN3_ASR_1_7B_CONFIG_SHA256,
            ),
            (
                QWEN3_ASR_1_7B_VOCAB_ASSET_ID,
                QWEN3_ASR_1_7B_VOCAB_BYTES,
                QWEN3_ASR_1_7B_VOCAB_SHA256,
            ),
            (
                QWEN3_ASR_1_7B_MERGES_ASSET_ID,
                QWEN3_ASR_1_7B_MERGES_BYTES,
                QWEN3_ASR_1_7B_MERGES_SHA256,
            ),
            (
                QWEN3_ASR_1_7B_WEIGHTS_1_ASSET_ID,
                QWEN3_ASR_1_7B_WEIGHTS_1_BYTES,
                QWEN3_ASR_1_7B_WEIGHTS_1_SHA256,
            ),
            (
                QWEN3_ASR_1_7B_WEIGHTS_2_ASSET_ID,
                QWEN3_ASR_1_7B_WEIGHTS_2_BYTES,
                QWEN3_ASR_1_7B_WEIGHTS_2_SHA256,
            ),
        ];
        for (id, bytes, sha) in expected_ids {
            let spec = catalog.get(id).expect("1.7B asset must be registered");
            assert_eq!(spec.kind, VoiceAssetKind::AsrModel);
            assert_eq!(spec.license, "Apache-2.0");
            assert_eq!(spec.expected_bytes, bytes);
            assert!(spec.expected_bytes <= MAX_VOICE_ASSET_BYTES);
            assert_eq!(spec.sha256, sha);
            assert_eq!(spec.sha256.len(), 64);
            assert!(spec.download_url.starts_with(
                "https://huggingface.co/Qwen/Qwen3-ASR-1.7B/resolve/7278e1e70fe206f11671096ffdd38061171dd6e5/"
            ));
            assert!(spec.platform.is_none());
        }

        // Single-shard combined digest preserves raw SHA-256 for 0.6B backwards compatibility;
        // multi-shard combined digest is a deterministic 64-char SHA-256 hex digest.
        assert_eq!(
            qwen3_combined_source_sha256(&[QWEN3_ASR_0_6B_WEIGHTS_SHA256]),
            QWEN3_ASR_0_6B_WEIGHTS_SHA256
        );
        let combined_1_7b = qwen3_combined_source_sha256(&[
            QWEN3_ASR_1_7B_WEIGHTS_1_SHA256,
            QWEN3_ASR_1_7B_WEIGHTS_2_SHA256,
        ]);
        assert_eq!(combined_1_7b.len(), 64);
        assert_ne!(combined_1_7b, QWEN3_ASR_1_7B_WEIGHTS_1_SHA256);
    }
}
