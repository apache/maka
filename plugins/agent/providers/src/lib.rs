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

//! Compiled model providers with explicit definitions for native service owners.
pub mod api;
pub mod builtin_local;
pub mod catalog;
pub mod codex;
pub mod compression;
mod facts;
pub mod image_generation;
mod metadata;
mod usage;
pub use facts::AudioTranscriptionProtocol;

pub fn realtime_protocols(
    provider: &maka_agent_facts::provider::Identity,
) -> Vec<maka_agent_facts::duplex::RealtimeProtocol> {
    if provider.package_id != api::ID {
        return Vec::new();
    }
    facts::provider_facts(&provider.name)
        .ok()
        .filter(|p| !p.retired)
        .map(|p| p.realtime.clone())
        .unwrap_or_default()
}

pub fn supports_realtime(
    provider: &maka_agent_facts::provider::Identity,
    protocol: maka_agent_facts::duplex::RealtimeProtocol,
) -> bool {
    realtime_protocols(provider).contains(&protocol)
}

pub use metadata::{model_metadata, model_request};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DictationProviderInfo {
    pub protocol: AudioTranscriptionProtocol,
    pub default_model: Option<&'static str>,
    pub api_key_required: bool,
}

/// Returns explicit audio transcription capability facts compiled into the provider catalog.
pub fn dictation_provider_info(provider_name: &str) -> Option<DictationProviderInfo> {
    let provider = facts::provider_facts(provider_name).ok()?;
    if provider.retired || provider.auth_kind == facts::AuthKind::OauthToken {
        return None;
    }
    let audio = provider.audio_transcription.as_ref()?;
    Some(DictationProviderInfo {
        protocol: audio.protocol,
        default_model: audio.default_model.as_deref(),
        api_key_required: provider.auth_kind == facts::AuthKind::ApiKey,
    })
}

/// Compiled native provider policy. Persisted identities cannot name arbitrary
/// code or change the provider scope accepted by a native application.
pub fn definition(
    identity: &maka_agent_facts::provider::Identity,
    snapshot: std::sync::Arc<catalog::Snapshot>,
) -> Result<maka_agent_ports::provider::Definition, String> {
    use maka_plugin_core::scope::Scope;
    if identity.scope != Scope::Profile || identity.package_id != identity.entry_id {
        return Err("provider is unavailable".into());
    }
    match identity.package_id.as_str() {
        api::ID => api::ApiProviders::definition(&identity.name, snapshot),
        codex::ID if identity.name == "chatgpt" => codex::Codex::new(snapshot)
            .definition()
            .map_err(|e| e.to_string()),
        builtin_local::ID if identity.name == builtin_local::NAME => {
            builtin_local::BuiltinLocal::definition().map_err(|e| e.to_string())
        }
        _ => Err("provider is unavailable".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_audio_transcription_facts_cover_only_verified_providers() {
        let catalog = facts::all().expect("compiled provider facts");
        let eligible: Vec<&str> = catalog
            .keys()
            .filter_map(|id| dictation_provider_info(id).map(|_| id.as_str()))
            .collect();
        assert_eq!(
            eligible,
            vec![
                "alibaba",
                "alibaba-cn",
                "deepgram",
                "deepinfra",
                "deepseek",
                "groq",
                "localai",
                "mistral",
                "openai",
                "openai-compatible",
                "siliconflow",
                "stepfun",
                "togetherai",
                "volcengine-speech",
            ]
        );
        assert_eq!(
            dictation_provider_info("deepgram"),
            Some(DictationProviderInfo {
                protocol: AudioTranscriptionProtocol::DeepgramListenV1,
                default_model: Some("nova-3"),
                api_key_required: true,
            })
        );
        assert_eq!(
            dictation_provider_info("alibaba-cn"),
            Some(DictationProviderInfo {
                protocol: AudioTranscriptionProtocol::DashscopeAsr,
                default_model: Some("qwen3-asr-flash"),
                api_key_required: true,
            })
        );
        assert_eq!(
            dictation_provider_info("alibaba"),
            Some(DictationProviderInfo {
                protocol: AudioTranscriptionProtocol::DashscopeAsr,
                default_model: Some("qwen3-asr-flash"),
                api_key_required: true,
            })
        );
        assert_eq!(
            dictation_provider_info("volcengine-speech"),
            Some(DictationProviderInfo {
                protocol: AudioTranscriptionProtocol::VolcengineAsrFlash,
                default_model: Some("volc.bigasr.auc_turbo"),
                api_key_required: true,
            })
        );
        assert_eq!(
            dictation_provider_info("stepfun"),
            Some(DictationProviderInfo {
                protocol: AudioTranscriptionProtocol::OpenaiAudioTranscriptions,
                default_model: Some("step-asr"),
                api_key_required: true,
            })
        );

        assert_eq!(
            dictation_provider_info("deepseek"),
            Some(DictationProviderInfo {
                protocol: AudioTranscriptionProtocol::DeepseekToolsAsr,
                default_model: None,
                api_key_required: true,
            })
        );
        assert_eq!(
            dictation_provider_info("openai"),
            Some(DictationProviderInfo {
                protocol: AudioTranscriptionProtocol::OpenaiAudioTranscriptions,
                default_model: Some("gpt-4o-mini-transcribe"),
                api_key_required: true,
            })
        );
        assert_eq!(
            dictation_provider_info("openai-compatible"),
            Some(DictationProviderInfo {
                protocol: AudioTranscriptionProtocol::OpenaiAudioTranscriptions,
                default_model: None,
                api_key_required: true,
            })
        );
        assert_eq!(
            dictation_provider_info("localai"),
            Some(DictationProviderInfo {
                protocol: AudioTranscriptionProtocol::OpenaiAudioTranscriptions,
                default_model: None,
                api_key_required: false,
            })
        );

        for non_asr in [
            "tencent-coding-plan",
            "volcengine-coding-plan",
            "volcengine-agent-plan",
            "alibaba-coding-plan",
            "alibaba-coding-plan-cn",
            "openrouter",
            "cerebras",
            "moonshot",
            "moonshot-global",
            "xai",
            "xai-oauth",
            "anthropic",
            "anthropic-compatible",
            "google",
            "ollama",
            "lm-studio",
            "magpie",
            "claude-subscription",
            "github-copilot",
            "openai-codex",
            "zhipu",
        ] {
            assert_eq!(
                dictation_provider_info(non_asr),
                None,
                "{non_asr} must not be marked audio-transcription eligible"
            );
        }
    }
}
