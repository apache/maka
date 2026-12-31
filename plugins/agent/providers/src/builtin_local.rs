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

//! Built-in on-device open-weight local model provider (Pure-Rust Candle).
//!
//! No API keys or external servers are required: models run completely in-process
//! on Apple Silicon Metal GPU (with automatic CPU fallback on all platforms) and
//! plug directly into Maka's unified `ModelExecutor` / `agent.sample` pipeline.

use futures_util::future::BoxFuture;
use maka_agent_facts::configuration::{
    ModelCapabilities, ModelInfo, ModelModalities, ModelModality,
};
use maka_agent_facts::execution::ThinkingLevel;
use maka_agent_ports::model::{Credentials, ProviderKind, RequestCompression};
use maka_agent_ports::provider::{
    Connection, Context, Definition, Descriptor, Discovery, Error, Model, Policy, Provider,
    Resolve, Verification,
    authentication::{Authenticate, Credential},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

pub const ID: &str = "maka.builtin-local";
pub const NAME: &str = "builtin-local";
pub const CONNECTION_ID: &str = "builtin-local";
pub const CONNECTION_SLUG: &str = "builtin-local";
pub const CONNECTION_NAME: &str = "Built-in Local";
pub const ADAPTER: &str = "builtin-local";
/// Sentinel loopback URI used only to satisfy canonical endpoint invariants.
/// `BuiltinLocalAdapter` executes 100% in-process and never performs network I/O.
pub const BASE_URL: &str = "http://127.0.0.1/maka-builtin-local";

/// Single source of truth for curated Apache-2.0 built-in local GGUF models.
///
/// Shared across `maka-providers`, `maka-model`, and `maka-settings-native` so
/// model IDs, relative paths, pinned HuggingFace URLs, SHA-256 checksums, byte
/// sizes, and GGUF context windows (`40960`) cannot drift across crates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuiltinLocalModelEntry {
    pub id: &'static str,
    pub display_name: &'static str,
    pub description: &'static str,
    pub tier: &'static str,
    pub version: &'static str,
    pub license: &'static str,
    pub relative_path: &'static str,
    pub download_url: &'static str,
    pub sha256: &'static str,
    pub expected_bytes: u64,
    pub context_window: u64,
    pub max_output_tokens: u64,
}

pub const QWEN3_0_6B_MODEL_ID: &str = "qwen3-0.6b-q4km";
pub const QWEN3_1_7B_MODEL_ID: &str = "qwen3-1.7b-q4km";
pub const QWEN3_4B_MODEL_ID: &str = "qwen3-4b-q4km";

/// Reasoning / thinking levels supported by curated Qwen3 built-in local models.
///
/// `ThinkingLevel::Off` remains the default for sub-second low-latency chat and
/// dictation polishing; selecting `Low`, `Medium`, or `High` enables Qwen3's
/// native `<think>...</think>` reasoning scratchpad with a bounded token budget.
pub const SUPPORTED_THINKING_LEVELS: &[ThinkingLevel] = &[
    ThinkingLevel::Off,
    ThinkingLevel::Low,
    ThinkingLevel::Medium,
    ThinkingLevel::High,
];
pub const DEFAULT_THINKING_LEVEL: ThinkingLevel = ThinkingLevel::Off;

/// Canonical effort identifier serialized under `provider_options.builtinLocal.thinkingLevel`.
pub const fn thinking_level_wire_str(level: ThinkingLevel) -> &'static str {
    match level {
        ThinkingLevel::Off => "none",
        ThinkingLevel::Minimal => "minimal",
        ThinkingLevel::Low => "low",
        ThinkingLevel::Medium => "medium",
        ThinkingLevel::High => "high",
        ThinkingLevel::Xhigh => "xhigh",
        ThinkingLevel::Max => "max",
        ThinkingLevel::Ultra => "ultra",
    }
}

/// Soft upper bound on generated Qwen3 `<think>...</think>` reasoning tokens
/// for each enabled thinking level. The local runtime further clamps this cap
/// against each request's `max_new_tokens` so short completions still reserve
/// headroom for closing and emitting the visible final answer.
pub const fn max_thinking_tokens_for_level(level: ThinkingLevel) -> Option<u64> {
    match level {
        ThinkingLevel::Low => Some(256),
        ThinkingLevel::Medium => Some(1_024),
        ThinkingLevel::High => Some(2_048),
        _ => None,
    }
}

pub const BUILTIN_LOCAL_MODELS: &[BuiltinLocalModelEntry] = &[
    BuiltinLocalModelEntry {
        id: QWEN3_0_6B_MODEL_ID,
        display_name: "Qwen3 0.6B (Fast)",
        description: "Ultra-fast local Q4_K_M model ideal for offline dictation polishing and lightweight tasks.",
        tier: "fast",
        version: "qwen3-0.6b-q4km-50968a44",
        license: "Apache-2.0",
        relative_path: "llm/qwen3-0.6b-q4km/Qwen3-0.6B-Q4_K_M.gguf",
        download_url: "https://huggingface.co/unsloth/Qwen3-0.6B-GGUF/resolve/50968a4468ef4233ed78cd7c3de230dd1d61a56b/Qwen3-0.6B-Q4_K_M.gguf",
        sha256: "ac2d97712095a558e31573f62f466a3f9d93990898b0ec79d7c974c1780d524a",
        expected_bytes: 396_705_472,
        context_window: 40_960,
        max_output_tokens: 4_096,
    },
    BuiltinLocalModelEntry {
        id: QWEN3_1_7B_MODEL_ID,
        display_name: "Qwen3 1.7B (Balanced)",
        description: "Balanced local Q4_K_M model for higher-quality offline polishing and general chat.",
        tier: "balanced",
        version: "qwen3-1.7b-q4km-d7f544ee",
        license: "Apache-2.0",
        relative_path: "llm/qwen3-1.7b-q4km/Qwen3-1.7B-Q4_K_M.gguf",
        download_url: "https://huggingface.co/unsloth/Qwen3-1.7B-GGUF/resolve/d7f544eead698dbd1f15126ef60b45a1e1933222/Qwen3-1.7B-Q4_K_M.gguf",
        sha256: "b139949c5bd74937ad8ed8c8cf3d9ffb1e99c866c823204dc42c0d91fa181897",
        expected_bytes: 1_107_409_472,
        context_window: 40_960,
        max_output_tokens: 4_096,
    },
    BuiltinLocalModelEntry {
        id: QWEN3_4B_MODEL_ID,
        display_name: "Qwen3 4B (Quality)",
        description: "High-accuracy local Q4_K_M model for offline Q&A, private summarization, and complex dictation polishing.",
        tier: "quality",
        version: "qwen3-4b-q4km-22c9fc8a",
        license: "Apache-2.0",
        relative_path: "llm/qwen3-4b-q4km/Qwen3-4B-Q4_K_M.gguf",
        download_url: "https://huggingface.co/unsloth/Qwen3-4B-GGUF/resolve/22c9fc8a8c7700b76a1789366280a6a5a1ad1120/Qwen3-4B-Q4_K_M.gguf",
        sha256: "f6f851777709861056efcdad3af01da38b31223a3ba26e61a4f8bf3a2195813a",
        expected_bytes: 2_497_281_312,
        context_window: 40_960,
        max_output_tokens: 4_096,
    },
];

pub fn builtin_local_model_entry(model_id: &str) -> Option<&'static BuiltinLocalModelEntry> {
    BUILTIN_LOCAL_MODELS
        .iter()
        .find(|entry| entry.id == model_id)
}

/// Relative GGUF weight path inside the unified local asset root for a built-in LLM ID.
pub fn relative_gguf_path_for_model(model_id: &str) -> Option<&'static str> {
    builtin_local_model_entry(model_id).map(|entry| entry.relative_path)
}

/// Returns whether a built-in local LLM tier can reliably complete on-device
/// dictation polishing within the local latency budget for the current hardware
/// acceleration backend.
///
/// On GPU-accelerated devices (e.g., Apple Silicon Metal), all tiers finish well
/// under the 12s dictation polish deadline (0.6B ~0.3s, 1.7B ~0.6s, 4B ~1.2-2.0s).
/// On CPU-only devices, only the `fast` tier (0.6B) stays comfortably inside the
/// 12s budget with custom dictionary prompts; larger tiers remain available for
/// regular chats and offline Q&A.
pub fn is_recommended_for_dictation_polish(tier: &str, gpu_accelerated: bool) -> bool {
    if gpu_accelerated {
        matches!(tier, "fast" | "balanced" | "quality")
    } else {
        tier == "fast"
    }
}

/// Canonical root directory for Maka's unified local voice & LLM assets.
///
/// Honors `MAKA_VOICE_ASSETS_DIR` when explicitly set; otherwise resolves under
/// the OS standard application data directory (`~/Library/Application Support/Maka/voice-assets`,
/// `$XDG_DATA_HOME/maka/voice-assets`, or `%LOCALAPPDATA%\Maka\voice-assets`).
pub fn default_local_models_root_dir() -> Option<PathBuf> {
    if let Some(override_dir) = std::env::var_os("MAKA_VOICE_ASSETS_DIR")
        && !override_dir.is_empty()
    {
        return Some(PathBuf::from(override_dir));
    }

    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME").map(|home| {
            PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("Maka")
                .join("voice-assets")
        })
    }

    #[cfg(target_os = "windows")]
    {
        std::env::var_os("LOCALAPPDATA")
            .or_else(|| std::env::var_os("APPDATA"))
            .map(|dir| PathBuf::from(dir).join("Maka").join("voice-assets"))
    }

    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME")
            && !xdg.is_empty()
        {
            return Some(PathBuf::from(xdg).join("maka").join("voice-assets"));
        }
        std::env::var_os("HOME").map(|home| {
            PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("maka")
                .join("voice-assets")
        })
    }
}

pub fn builtin_local_model_info(entry: &BuiltinLocalModelEntry) -> ModelInfo {
    ModelInfo {
        id: entry.id.to_owned(),
        display_name: Some(entry.display_name.to_owned()),
        description: Some(entry.description.to_owned()),
        context_window: Some(entry.context_window),
        input_limit: Some(entry.context_window.saturating_sub(entry.max_output_tokens)),
        max_output_tokens: Some(entry.max_output_tokens),
        supports_reasoning_summary: Some(true),
        capabilities: Some(ModelCapabilities {
            chat: Some(true),
            vision: Some(false),
            reasoning: Some(true),
            function_calling: Some(false),
            parallel_tool_calls: Some(false),
            web_search: Some(false),
            native_compaction: Some(false),
            image_generation: Some(false),
        }),
        modalities: Some(ModelModalities {
            input: vec![ModelModality::Text],
            output: vec![ModelModality::Text],
        }),
        thinking_levels: Some(SUPPORTED_THINKING_LEVELS.to_vec()),
        default_thinking_level: Some(DEFAULT_THINKING_LEVEL),
        ..ModelInfo::default()
    }
}

pub struct BuiltinLocal;

impl BuiltinLocal {
    pub fn definition() -> Result<Definition, Error> {
        let descriptor = Descriptor {
            label: CONNECTION_NAME.into(),
            custom_endpoint: false,
            configuration_schema: configuration_schema().clone(),
            configuration_defaults: json!({}),
            authentication: Vec::new(),
            anonymous: true,
            discovery: false,
            usage_authentication: None,
        };
        let policy = Arc::new(Policy::new(descriptor)?);
        Ok(Definition::new(policy, Arc::new(Self)))
    }
}

fn configuration_schema() -> &'static Value {
    static SCHEMA: OnceLock<Value> = OnceLock::new();
    SCHEMA.get_or_init(|| {
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "baseUrl": {
                    "type": "string"
                }
            }
        })
    })
}

impl Provider for BuiltinLocal {
    fn validate_configuration(&self, configuration: &Value) -> Result<(), Error> {
        let Some(obj) = configuration.as_object() else {
            return Err(Error::InvalidConfiguration);
        };
        if let Some(base_url) = obj.get("baseUrl").and_then(Value::as_str)
            && !base_url.trim().is_empty()
        {
            maka_agent_facts::configuration::validation::normalize_base_url(base_url)
                .map_err(|_| Error::InvalidConfiguration)?;
        }
        Ok(())
    }

    fn resolve(&self, request: Resolve) -> BoxFuture<'_, Result<Model, Error>> {
        Box::pin(async move {
            let mut info = builtin_local_model_entry(&request.model.id)
                .map(builtin_local_model_info)
                .unwrap_or_else(|| request.model.clone());
            if info.display_name.is_none() {
                info.display_name = request.model.display_name.clone();
            }
            let base_url = request
                .connection
                .configuration
                .get("baseUrl")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .unwrap_or(BASE_URL)
                .to_owned();
            let thinking_levels = request
                .overrides
                .as_ref()
                .and_then(|o| o.thinking_levels.clone())
                .map(|levels| {
                    levels
                        .into_iter()
                        .filter(|level| SUPPORTED_THINKING_LEVELS.contains(level))
                        .collect::<Vec<_>>()
                })
                .filter(|levels| !levels.is_empty())
                .unwrap_or_else(|| SUPPORTED_THINKING_LEVELS.to_vec());
            let default_thinking_level = request
                .overrides
                .as_ref()
                .and_then(|o| o.default_thinking_level)
                .or_else(|| {
                    info.default_thinking_level
                        .filter(|level| thinking_levels.contains(level))
                })
                .unwrap_or_else(|| {
                    thinking_levels
                        .first()
                        .copied()
                        .unwrap_or(DEFAULT_THINKING_LEVEL)
                });
            let effective_level = request.thinking_level.unwrap_or(default_thinking_level);
            if !thinking_levels.contains(&effective_level) {
                return Err(Error::UnsupportedThinkingLevel);
            }
            let disable_thinking = effective_level == ThinkingLevel::Off;
            let mut builtin_options = serde_json::Map::new();
            builtin_options.insert("disableThinking".into(), json!(disable_thinking));
            builtin_options.insert(
                "thinkingLevel".into(),
                json!(thinking_level_wire_str(effective_level)),
            );
            if let Some(budget) = max_thinking_tokens_for_level(effective_level) {
                builtin_options.insert("maxThinkingTokens".into(), json!(budget));
            }
            let mut provider_options = serde_json::Map::new();
            provider_options.insert("builtinLocal".into(), Value::Object(builtin_options));

            let main_output_limit = request
                .overrides
                .as_ref()
                .and_then(|o| o.max_output_tokens)
                .map(|limit| {
                    info.max_output_tokens
                        .map_or(limit, |capacity| limit.min(capacity))
                })
                .or(info.max_output_tokens);
            let model = Model {
                adapter: ADAPTER.into(),
                protocol: ProviderKind::BuiltinLocal,
                base_url,
                info,
                thinking_levels,
                provider_options: Value::Object(provider_options),
                main_output_limit,
                request_compression: RequestCompression::None,
                media_transport:
                    maka_agent_facts::configuration::MediaTransportCapabilities::default(),
                ephemeral_effort: false,
            };
            model.validate()?;
            Ok(model)
        })
    }

    fn authorize(
        &self,
        _connection: Connection,
        _credential: Option<Credential>,
        _session_id: String,
    ) -> BoxFuture<'_, Result<Credentials, Error>> {
        Box::pin(async { Ok(Credentials::RequestHeaders(BTreeMap::new())) })
    }

    fn authenticate(
        &self,
        _request: Authenticate,
        _context: Context,
    ) -> BoxFuture<'_, Result<Credential, Error>> {
        Box::pin(async {
            Err(Error::Rejected(
                "Built-in local models do not require authentication".into(),
            ))
        })
    }

    fn refresh(
        &self,
        _connection: Connection,
        credential: Credential,
        _context: Context,
    ) -> BoxFuture<'_, Result<Credential, Error>> {
        Box::pin(async { Ok(credential) })
    }

    fn discover(
        &self,
        _request: Discovery,
        _context: Context,
    ) -> BoxFuture<'_, Result<Vec<ModelInfo>, Error>> {
        Box::pin(async {
            Ok(BUILTIN_LOCAL_MODELS
                .iter()
                .map(builtin_local_model_info)
                .collect())
        })
    }

    fn verify(&self, request: Verification, _context: Context) -> BoxFuture<'_, Result<(), Error>> {
        Box::pin(async move {
            self.resolve(Resolve {
                service_tier: None,
                connection: request.connection,
                model: request.model,
                overrides: request.overrides,
                thinking_level: None,
            })
            .await
            .map(|_| ())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dictation_polish_recommendation_constrains_cpu_to_fast_tier_while_gpu_allows_all_tiers() {
        assert!(is_recommended_for_dictation_polish("fast", true));
        assert!(is_recommended_for_dictation_polish("balanced", true));
        assert!(is_recommended_for_dictation_polish("quality", true));
        assert!(!is_recommended_for_dictation_polish("unknown", true));

        assert!(is_recommended_for_dictation_polish("fast", false));
        assert!(!is_recommended_for_dictation_polish("balanced", false));
        assert!(!is_recommended_for_dictation_polish("quality", false));
        assert!(!is_recommended_for_dictation_polish("unknown", false));
    }

    #[test]
    fn model_info_advertises_qwen3_thinking_levels_with_off_default() {
        for entry in BUILTIN_LOCAL_MODELS {
            let info = builtin_local_model_info(entry);
            assert_eq!(info.supports_reasoning_summary, Some(true));
            assert_eq!(
                info.capabilities.as_ref().and_then(|c| c.reasoning),
                Some(true)
            );
            assert_eq!(
                info.thinking_levels.as_deref(),
                Some(SUPPORTED_THINKING_LEVELS)
            );
            assert_eq!(info.default_thinking_level, Some(ThinkingLevel::Off));
        }
    }

    #[tokio::test]
    async fn resolve_wires_thinking_level_and_keeps_off_default_and_explicit_override() {
        let provider = BuiltinLocal;
        let conn = Connection {
            id: CONNECTION_ID.into(),
            revision: 1,
            configuration: json!({}),
        };
        let model_info = builtin_local_model_info(&BUILTIN_LOCAL_MODELS[0]);

        // Default (no thinking_level requested) stays Off for low latency.
        let default_resolved = provider
            .resolve(Resolve {
                service_tier: None,
                connection: conn.clone(),
                model: model_info.clone(),
                overrides: None,
                thinking_level: None,
            })
            .await
            .expect("default resolve");
        assert_eq!(default_resolved.thinking_levels, SUPPORTED_THINKING_LEVELS);
        assert_eq!(
            default_resolved.provider_options["builtinLocal"]["disableThinking"],
            json!(true)
        );
        assert_eq!(
            default_resolved.provider_options["builtinLocal"]["thinkingLevel"],
            json!("none")
        );
        assert!(
            default_resolved.provider_options["builtinLocal"]
                .get("maxThinkingTokens")
                .is_none()
        );

        // Explicit Medium enables thinking with bounded reasoning budget.
        let medium_resolved = provider
            .resolve(Resolve {
                service_tier: None,
                connection: conn.clone(),
                model: model_info.clone(),
                overrides: None,
                thinking_level: Some(ThinkingLevel::Medium),
            })
            .await
            .expect("medium resolve");
        assert_eq!(
            medium_resolved.provider_options["builtinLocal"]["disableThinking"],
            json!(false)
        );
        assert_eq!(
            medium_resolved.provider_options["builtinLocal"]["thinkingLevel"],
            json!("medium")
        );
        assert_eq!(
            medium_resolved.provider_options["builtinLocal"]["maxThinkingTokens"],
            json!(1_024)
        );

        // Explicit Off (e.g. dictation polish SampleThinking::Least) overrides a connection default of High.
        let override_high = maka_agent_facts::configuration::ModelOverride {
            default_thinking_level: Some(ThinkingLevel::High),
            ..Default::default()
        };
        let inherited_high = provider
            .resolve(Resolve {
                service_tier: None,
                connection: conn.clone(),
                model: model_info.clone(),
                overrides: Some(override_high.clone()),
                thinking_level: None,
            })
            .await
            .expect("inherited high resolve");
        assert_eq!(
            inherited_high.provider_options["builtinLocal"]["disableThinking"],
            json!(false)
        );
        assert_eq!(
            inherited_high.provider_options["builtinLocal"]["thinkingLevel"],
            json!("high")
        );
        assert_eq!(
            inherited_high.provider_options["builtinLocal"]["maxThinkingTokens"],
            json!(2_048)
        );

        let forced_off = provider
            .resolve(Resolve {
                service_tier: None,
                connection: conn.clone(),
                model: model_info.clone(),
                overrides: Some(override_high),
                thinking_level: Some(ThinkingLevel::Off),
            })
            .await
            .expect("forced off resolve");
        assert_eq!(
            forced_off.provider_options["builtinLocal"]["disableThinking"],
            json!(true)
        );
        assert_eq!(
            forced_off.provider_options["builtinLocal"]["thinkingLevel"],
            json!("none")
        );

        // Unsupported thinking level is explicitly rejected.
        let unsupported = provider
            .resolve(Resolve {
                service_tier: None,
                connection: conn,
                model: model_info,
                overrides: None,
                thinking_level: Some(ThinkingLevel::Xhigh),
            })
            .await;
        assert!(matches!(unsupported, Err(Error::UnsupportedThinkingLevel)));
    }
}
