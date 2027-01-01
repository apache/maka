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

use std::path::Path;
use std::sync::{Arc, Mutex};

use nsh_core::{
    Size,
    element::Instance,
    platform::{Environment, Idiom, Os},
    prelude::px,
};
use serde_json::{Value, json};

#[derive(Default)]
struct DictationHostState {
    storage_prefix: Option<String>,
    revision: u64,
    include_loopback_choice: bool,
    include_openai_choice: bool,
    created_openai_choice: bool,
    include_proprietary_choices: bool,
    fail_connections_query: bool,
    created_connection_credential_configured: bool,
    allow_loopback: bool,
    target_connection_id: String,
    target_protocol: String,
    target_model: Option<String>,
    language: Option<String>,
    prompt: Option<String>,
    target_is_local: bool,
    target_local_model_id: Option<String>,
    qwen3_acceleration: Option<String>,
    ort_not_installed: bool,
    polish_enabled: bool,
    polish_connection_id: Option<String>,
    polish_model_id: Option<String>,
    polish_dictionary_terms: Vec<String>,
    polish_target_connection_name: Option<String>,
    polish_target_is_loopback: bool,
    polish_target_unavailable: bool,
    models_query_fail: bool,
    query_log: Vec<String>,
    seen_expected_revisions: Vec<Option<u64>>,
}

#[nsh_core::element::class]
struct DictationTestHost {
    state: Arc<Mutex<DictationHostState>>,
}

#[nsh_core::element::class]
impl DictationTestHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }

    #[getter]
    pub fn root_id(&self) -> String {
        "local".into()
    }

    pub fn refresh_directory(&self) {}

    pub fn notify_network_change(&self) {}

    pub fn list_roots(&self) -> Vec<maka_workbench::bindings::RootInfo> {
        vec![]
    }

    pub fn pending_settings(&self) -> Vec<Value> {
        vec![]
    }

    pub fn dictation_storage_prefix(&self) -> String {
        self.state
            .lock()
            .unwrap()
            .storage_prefix
            .clone()
            .unwrap_or_else(|| "test-dictation:".into())
    }

    pub fn dictation_microphones(&self) -> Vec<Value> {
        vec![json!({ "id": "built-in-mic", "name": "MacBook Pro Microphone" })]
    }

    pub fn legacy_dictation_key(&self) -> bool {
        false
    }

    pub fn query(&self, endpoint: String, method: String, input: Value) -> Result<Value, String> {
        {
            let mut state = self.state.lock().unwrap();
            state.query_log.push(format!("{endpoint}.{method}"));
        }
        if endpoint == "settings" && method == "models" {
            let state = self.state.lock().unwrap();
            if state.models_query_fail {
                return Err("models catalog unavailable".into());
            }
            let default_model = if state.polish_target_unavailable {
                json!({ "kind": "none" })
            } else if state.polish_target_is_loopback {
                json!({
                    "kind": "ready",
                    "choice": {
                        "selection": { "connectionId": "conn-local", "modelId": "qwen3:8b" },
                        "connectionName": state.polish_target_connection_name.as_deref().unwrap_or("Ollama Local"),
                        "label": "Qwen3 8B",
                        "providerId": "openai-compatible"
                    }
                })
            } else if state.polish_target_connection_name.as_deref() == Some("OpenAI") {
                json!({
                    "kind": "ready",
                    "choice": {
                        "selection": { "connectionId": "conn-openai", "modelId": "gpt-4o-mini" },
                        "connectionName": "OpenAI",
                        "label": "GPT-4o mini",
                        "providerId": "openai"
                    }
                })
            } else {
                json!({
                    "kind": "ready",
                    "choice": {
                        "selection": { "connectionId": "conn-ds", "modelId": "deepseek-chat" },
                        "connectionName": "Official DeepSeek",
                        "label": "DeepSeek Chat",
                        "providerId": "deepseek"
                    }
                })
            };
            return Ok(json!({
                "kind": "page",
                "revision": 7,
                "defaultModel": default_model,
                "choices": [
                    {
                        "selection": { "connectionId": "conn-ds", "modelId": "deepseek-chat" },
                        "connectionName": "Official DeepSeek",
                        "label": "DeepSeek Chat",
                        "providerId": "deepseek"
                    },
                    {
                        "selection": { "connectionId": "conn-openai", "modelId": "gpt-4o-mini" },
                        "connectionName": "OpenAI",
                        "label": "GPT-4o mini",
                        "providerId": "openai"
                    }
                ],
                "next": null
            }));
        }
        if endpoint == "settings" && method == "connections" {
            let state = self.state.lock().unwrap();
            if state.fail_connections_query {
                return Err("catalog offline".into());
            }
            return Ok(json!({
                "kind": "page",
                "revision": 7,
                "connections": [{
                    "basis": { "connectionId": "conn-ds", "revision": 1 },
                    "slug": "deepseek",
                    "name": "Existing DeepSeek Connection",
                    "provider": {
                        "name": "deepseek",
                        "namespace": "builtin",
                        "version": "1.0.0"
                    },
                    "enabled": true,
                    "enabledModelCount": 1
                }],
                "defaultTarget": null,
                "next": null
            }));
        }
        if endpoint == "settings" && method == "providers" {
            return Ok(json!({
                "providers": [
                    {
                        "customEndpoint": false,
                        "identity": {
                            "name": "openai",
                            "namespace": "builtin",
                            "version": "1.0.0"
                        },
                        "label": "OpenAI",
                        "authentication": [{ "label": "API Key", "interactive": false }]
                    },
                    {
                        "customEndpoint": true,
                        "identity": {
                            "name": "openai-compatible",
                            "namespace": "builtin",
                            "version": "1.0.0"
                        },
                        "label": "OpenAI Compatible",
                        "authentication": [{ "label": "API Key", "interactive": false }]
                    },
                    {
                        "customEndpoint": false,
                        "identity": {
                            "name": "deepseek",
                            "packageId": "maka.providers",
                            "entryId": "maka.providers",
                            "scope": "profile"
                        },
                        "label": "DeepSeek",
                        "authentication": [{ "label": "API Key", "interactive": false }]
                    }
                ],
                "next": null
            }));
        }
        if endpoint == "authentication" && method == "provider" {
            let name = input
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("openai");
            let is_compat = name == "openai-compatible";
            let is_deepseek = name == "deepseek";
            return Ok(json!({
                "identity": if is_deepseek {
                    json!({
                        "name": "deepseek",
                        "packageId": "maka.providers",
                        "entryId": "maka.providers",
                        "scope": "profile"
                    })
                } else {
                    json!({
                        "name": name,
                        "namespace": "builtin",
                        "version": "1.0.0"
                    })
                },
                "descriptor": {
                    "label": if is_compat {
                        "OpenAI Compatible"
                    } else if is_deepseek {
                        "DeepSeek"
                    } else {
                        "OpenAI"
                    },
                    "customEndpoint": is_compat,
                    "anonymous": true,
                    "authentication": [{ "id": "api-key", "label": "API Key", "interactive": false }],
                    "configurationSchema": {
                        "type": "object",
                        "properties": {
                            "baseUrl": { "type": "string" }
                        }
                    },
                    "configurationDefaults": {
                        "baseUrl": if is_compat {
                            ""
                        } else if is_deepseek {
                            "https://api.deepseek.com"
                        } else {
                            "https://api.openai.com/v1"
                        }
                    }
                }
            }));
        }
        if endpoint == "settings" && method == "connection" {
            let id = input
                .get("connectionId")
                .and_then(Value::as_str)
                .unwrap_or("conn-local");
            let is_local = id == "conn-local";
            let rev = if is_local {
                1
            } else if self
                .state
                .lock()
                .unwrap()
                .created_connection_credential_configured
            {
                2
            } else {
                1
            };
            return Ok(json!({
                "kind": "ready",
                "target": {
                    "connectionId": id,
                    "revision": rev,
                    "slug": if is_local { "local-whisper" } else { "openai" },
                    "provider": {
                        "name": if is_local { "openai-compatible" } else { "openai" },
                        "namespace": "builtin",
                        "version": "1.0.0"
                    },
                    "configuration": {
                        "baseUrl": if is_local { "http://127.0.0.1:8000/v1" } else { "https://api.openai.com/v1" }
                    }
                },
                "name": if is_local { "Local Whisper" } else { "OpenAI" },
                "enabled": true,
                "models": [],
                "editing": {
                    "enabledModelIds": [],
                    "discoveredModelIds": [],
                    "modelOverrides": {},
                    "requestBodyOverlay": null
                }
            }));
        }
        if endpoint == "settings" && method == "credentialStatus" {
            let configured = self
                .state
                .lock()
                .unwrap()
                .created_connection_credential_configured;
            return Ok(json!({
                "kind": "status",
                "status": {
                    "locator": input.get("locator").cloned().unwrap_or(Value::Null),
                    "configured": configured,
                    "revision": if configured { json!(1) } else { Value::Null }
                }
            }));
        }
        if endpoint == "settings" && (method == "voiceAssets" || method == "voiceAssetsStatus") {
            let state = self.state.lock().unwrap();
            let model_id = state
                .target_local_model_id
                .as_deref()
                .unwrap_or("whisper-base-int8");
            let ort_missing = state.ort_not_installed;
            return Ok(json!({
                "assetsDir": "/tmp/maka-voice-assets",
                "totalDiskBytes": 160_609_290u64,
                "installedBytes": 160_609_290u64,
                "stagingBytes": 0u64,
                "ortRuntime": if ort_missing {
                    json!({
                        "state": "missing",
                        "ready": false,
                        "loaded": false,
                        "source": "missing",
                        "managedAssetId": "onnxruntime",
                        "detail": "ONNX Runtime library is not installed"
                    })
                } else {
                    json!({
                        "state": "configured",
                        "ready": true,
                        "loaded": false,
                        "source": "asset",
                        "managedAssetId": "onnxruntime",
                        "detail": null
                    })
                },
                "localAsr": {
                    "ready": !ort_missing,
                    "assetsReady": true,
                    "ortReady": !ort_missing,
                    "blockedReason": if ort_missing { json!("local_runtime_missing") } else { Value::Null },
                    "detail": null,
                    "engine": "whisper",
                    "modelId": model_id
                },
                "qwen3Acceleration": state.qwen3_acceleration,
                "assets": [
                    {
                        "id": "whisper-base-int8-encoder",
                        "kind": "asr_model",
                        "displayName": "Whisper Base INT8 Encoder",
                        "version": "openai-whisper-base-int8-bb53ee20",
                        "license": "MIT",
                        "expectedBytes": 29_120_534u64,
                        "installedBytes": 29_120_534u64,
                        "downloadedBytes": 29_120_534u64,
                        "state": "installed",
                        "verified": true,
                        "error": null
                    },
                    {
                        "id": "whisper-base-int8-decoder",
                        "kind": "asr_model",
                        "displayName": "Whisper Base INT8 Decoder",
                        "version": "openai-whisper-base-int8-bb53ee20",
                        "license": "MIT",
                        "expectedBytes": 130_672_026u64,
                        "installedBytes": 130_672_026u64,
                        "downloadedBytes": 130_672_026u64,
                        "state": "installed",
                        "verified": true,
                        "error": null
                    },
                    {
                        "id": "whisper-base-int8-tokens",
                        "kind": "asr_model",
                        "displayName": "Whisper Base Tokens",
                        "version": "openai-whisper-base-int8-bb53ee20",
                        "license": "MIT",
                        "expectedBytes": 816_730u64,
                        "installedBytes": 816_730u64,
                        "downloadedBytes": 816_730u64,
                        "state": "installed",
                        "verified": true,
                        "error": null
                    },
                    {
                        "id": "whisper-small-int8-encoder",
                        "kind": "asr_model",
                        "displayName": "Whisper Small INT8 Encoder",
                        "version": "openai-whisper-small-int8-8f3c18b3",
                        "license": "MIT",
                        "expectedBytes": 112_442_483u64,
                        "installedBytes": 0u64,
                        "downloadedBytes": 0u64,
                        "state": "not_installed",
                        "verified": false,
                        "error": null
                    },
                    {
                        "id": "whisper-small-int8-decoder",
                        "kind": "asr_model",
                        "displayName": "Whisper Small INT8 Decoder",
                        "version": "openai-whisper-small-int8-8f3c18b3",
                        "license": "MIT",
                        "expectedBytes": 262_226_114u64,
                        "installedBytes": 0u64,
                        "downloadedBytes": 0u64,
                        "state": "not_installed",
                        "verified": false,
                        "error": null
                    },
                    {
                        "id": "whisper-small-int8-tokens",
                        "kind": "asr_model",
                        "displayName": "Whisper Small Tokens",
                        "version": "openai-whisper-small-int8-8f3c18b3",
                        "license": "MIT",
                        "expectedBytes": 816_730u64,
                        "installedBytes": 0u64,
                        "downloadedBytes": 0u64,
                        "state": "not_installed",
                        "verified": false,
                        "error": null
                    },
                    {
                        "id": "qwen3-asr-0.6b-config",
                        "kind": "asr_model",
                        "displayName": "Qwen3-ASR 0.6B Config",
                        "version": "qwen3-asr-0.6b-5eb14417",
                        "license": "Apache-2.0",
                        "expectedBytes": 2_255u64,
                        "installedBytes": 0u64,
                        "downloadedBytes": 0u64,
                        "state": "not_installed",
                        "verified": false,
                        "error": null
                    },
                    {
                        "id": "qwen3-asr-0.6b-vocab",
                        "kind": "asr_model",
                        "displayName": "Qwen3-ASR 0.6B Vocab",
                        "version": "qwen3-asr-0.6b-5eb14417",
                        "license": "Apache-2.0",
                        "expectedBytes": 2_776_833u64,
                        "installedBytes": 0u64,
                        "downloadedBytes": 0u64,
                        "state": "not_installed",
                        "verified": false,
                        "error": null
                    },
                    {
                        "id": "qwen3-asr-0.6b-merges",
                        "kind": "asr_model",
                        "displayName": "Qwen3-ASR 0.6B Merges",
                        "version": "qwen3-asr-0.6b-5eb14417",
                        "license": "Apache-2.0",
                        "expectedBytes": 1_671_853u64,
                        "installedBytes": 0u64,
                        "downloadedBytes": 0u64,
                        "state": "not_installed",
                        "verified": false,
                        "error": null
                    },
                    {
                        "id": "qwen3-asr-0.6b-weights",
                        "kind": "asr_model",
                        "displayName": "Qwen3-ASR 0.6B Weights",
                        "version": "qwen3-asr-0.6b-5eb14417",
                        "license": "Apache-2.0",
                        "expectedBytes": 1_876_091_704u64,
                        "installedBytes": 0u64,
                        "downloadedBytes": 0u64,
                        "state": "not_installed",
                        "verified": false,
                        "error": null
                    },
                    {
                        "id": "qwen3-asr-1.7b-config",
                        "kind": "asr_model",
                        "displayName": "Qwen3-ASR 1.7B Config",
                        "version": "qwen3-asr-1.7b-7278e1e7",
                        "license": "Apache-2.0",
                        "expectedBytes": 6_194u64,
                        "installedBytes": 0u64,
                        "downloadedBytes": 0u64,
                        "state": "not_installed",
                        "verified": false,
                        "error": null
                    },
                    {
                        "id": "qwen3-asr-1.7b-vocab",
                        "kind": "asr_model",
                        "displayName": "Qwen3-ASR 1.7B Vocabulary",
                        "version": "qwen3-asr-1.7b-7278e1e7",
                        "license": "Apache-2.0",
                        "expectedBytes": 2_776_833u64,
                        "installedBytes": 0u64,
                        "downloadedBytes": 0u64,
                        "state": "not_installed",
                        "verified": false,
                        "error": null
                    },
                    {
                        "id": "qwen3-asr-1.7b-merges",
                        "kind": "asr_model",
                        "displayName": "Qwen3-ASR 1.7B BPE Merges",
                        "version": "qwen3-asr-1.7b-7278e1e7",
                        "license": "Apache-2.0",
                        "expectedBytes": 1_671_853u64,
                        "installedBytes": 0u64,
                        "downloadedBytes": 0u64,
                        "state": "not_installed",
                        "verified": false,
                        "error": null
                    },
                    {
                        "id": "qwen3-asr-1.7b-weights-1",
                        "kind": "asr_model",
                        "displayName": "Qwen3-ASR 1.7B Weights (Part 1)",
                        "version": "qwen3-asr-1.7b-7278e1e7",
                        "license": "Apache-2.0",
                        "expectedBytes": 4_220_320_824u64,
                        "installedBytes": 0u64,
                        "downloadedBytes": 0u64,
                        "state": "not_installed",
                        "verified": false,
                        "error": null
                    },
                    {
                        "id": "qwen3-asr-1.7b-weights-2",
                        "kind": "asr_model",
                        "displayName": "Qwen3-ASR 1.7B Weights (Part 2)",
                        "version": "qwen3-asr-1.7b-7278e1e7",
                        "license": "Apache-2.0",
                        "expectedBytes": 478_200_688u64,
                        "installedBytes": 0u64,
                        "downloadedBytes": 0u64,
                        "state": "not_installed",
                        "verified": false,
                        "error": null
                    },
                    {
                        "id": "onnxruntime",
                        "kind": "onnx_runtime",
                        "displayName": "ONNX Runtime",
                        "version": "1.22.0",
                        "license": "MIT",
                        "expectedBytes": 18_000_000u64,
                        "installedBytes": if ort_missing { 0u64 } else { 18_000_000u64 },
                        "downloadedBytes": if ort_missing { 0u64 } else { 18_000_000u64 },
                        "state": if ort_missing { "not_installed" } else { "installed" },
                        "verified": !ort_missing,
                        "error": null
                    }
                ]
            }));
        }
        if endpoint == "settings" && method == "dictationStatus" {
            let state = self.state.lock().unwrap();
            let loopback_ready = state.allow_loopback;
            let blocked_reason = if loopback_ready {
                Value::Null
            } else {
                Value::String("loopback_not_authorized".into())
            };

            let mut choices = vec![json!({
                "name": "Official DeepSeek",
                "providerName": "deepseek",
                "basis": { "connectionId": "conn-ds", "revision": 1 },
                "supportedProtocols": ["deepseek_tools_asr"],
                "defaultProtocol": "deepseek_tools_asr",
                "defaultModel": null,
                "audioDestination": "remote_endpoint",
                "endpointHost": "api.deepseek.com",
                "hasCredential": true,
                "apiKeyRequired": true,
                "ready": true,
                "blockedReason": null
            })];

            if state.include_loopback_choice {
                choices.push(json!({
                    "name": "Local Whisper",
                    "providerName": "openai-compatible",
                    "basis": { "connectionId": "conn-local", "revision": 1 },
                    "supportedProtocols": ["openai_audio_transcriptions"],
                    "defaultProtocol": "openai_audio_transcriptions",
                    "defaultModel": "whisper-1",
                    "audioDestination": "host_loopback",
                    "endpointHost": "127.0.0.1:8000",
                    "hasCredential": false,
                    "apiKeyRequired": false,
                    "ready": loopback_ready,
                    "blockedReason": blocked_reason
                }));
            }

            if state.include_openai_choice {
                let has_credential =
                    !state.created_openai_choice || state.created_connection_credential_configured;
                choices.push(json!({
                    "name": "OpenAI",
                    "providerName": "openai",
                    "basis": { "connectionId": "conn-openai", "revision": 2 },
                    "supportedProtocols": ["openai_audio_transcriptions"],
                    "defaultProtocol": "openai_audio_transcriptions",
                    "defaultModel": "gpt-4o-mini-transcribe",
                    "audioDestination": "remote_endpoint",
                    "endpointHost": "api.openai.com",
                    "hasCredential": has_credential,
                    "apiKeyRequired": true,
                    "ready": has_credential,
                    "blockedReason": if has_credential { Value::Null } else { json!("missing_credential") }
                }));
            }

            if state.include_proprietary_choices {
                choices.push(json!({
                    "name": "Deepgram",
                    "providerName": "deepgram",
                    "basis": { "connectionId": "conn-deepgram", "revision": 3 },
                    "supportedProtocols": ["deepgram_listen_v1"],
                    "defaultProtocol": "deepgram_listen_v1",
                    "defaultModel": "nova-3",
                    "audioDestination": "remote_endpoint",
                    "endpointHost": "api.deepgram.com",
                    "hasCredential": true,
                    "apiKeyRequired": true,
                    "ready": true,
                    "blockedReason": null
                }));
                choices.push(json!({
                    "name": "Alibaba CN",
                    "providerName": "alibaba-cn",
                    "basis": { "connectionId": "conn-dashscope", "revision": 4 },
                    "supportedProtocols": ["dashscope_asr"],
                    "defaultProtocol": "dashscope_asr",
                    "defaultModel": "qwen3-asr-flash",
                    "audioDestination": "remote_endpoint",
                    "endpointHost": "dashscope.aliyuncs.com",
                    "hasCredential": true,
                    "apiKeyRequired": true,
                    "ready": true,
                    "blockedReason": null
                }));
                choices.push(json!({
                    "name": "Doubao Speech",
                    "providerName": "volcengine-speech",
                    "basis": { "connectionId": "conn-volcengine", "revision": 5 },
                    "supportedProtocols": ["volcengine_asr_flash"],
                    "defaultProtocol": "volcengine_asr_flash",
                    "defaultModel": "volc.bigasr.auc_turbo",
                    "audioDestination": "remote_endpoint",
                    "endpointHost": "openspeech.bytedance.com",
                    "hasCredential": true,
                    "apiKeyRequired": true,
                    "ready": true,
                    "blockedReason": null
                }));
            }

            let resolved = if state.target_connection_id == "conn-local" {
                json!({
                    "connectionId": "conn-local",
                    "name": "Local Whisper",
                    "providerName": "openai-compatible",
                    "basis": { "connectionId": "conn-local", "revision": 1 },
                    "protocol": state.target_protocol,
                    "model": state.target_model,
                    "audioDestination": "host_loopback",
                    "endpointHost": "127.0.0.1:8000",
                    "ready": loopback_ready,
                    "blockedReason": blocked_reason
                })
            } else if state.target_connection_id == "conn-openai" {
                json!({
                    "connectionId": "conn-openai",
                    "name": "OpenAI",
                    "providerName": "openai",
                    "basis": { "connectionId": "conn-openai", "revision": 2 },
                    "protocol": state.target_protocol,
                    "model": state.target_model,
                    "audioDestination": "remote_endpoint",
                    "endpointHost": "api.openai.com",
                    "ready": true,
                    "blockedReason": null
                })
            } else if state.target_connection_id == "conn-deepgram" {
                json!({
                    "connectionId": "conn-deepgram",
                    "name": "Deepgram",
                    "providerName": "deepgram",
                    "basis": { "connectionId": "conn-deepgram", "revision": 3 },
                    "protocol": state.target_protocol,
                    "model": state.target_model,
                    "audioDestination": "remote_endpoint",
                    "endpointHost": "api.deepgram.com",
                    "ready": true,
                    "blockedReason": null
                })
            } else if state.target_connection_id == "conn-dashscope" {
                json!({
                    "connectionId": "conn-dashscope",
                    "name": "Alibaba CN",
                    "providerName": "alibaba-cn",
                    "basis": { "connectionId": "conn-dashscope", "revision": 4 },
                    "protocol": state.target_protocol,
                    "model": state.target_model,
                    "audioDestination": "remote_endpoint",
                    "endpointHost": "dashscope.aliyuncs.com",
                    "ready": true,
                    "blockedReason": null
                })
            } else if state.target_connection_id == "conn-volcengine" {
                json!({
                    "connectionId": "conn-volcengine",
                    "name": "Doubao Speech",
                    "providerName": "volcengine-speech",
                    "basis": { "connectionId": "conn-volcengine", "revision": 5 },
                    "protocol": state.target_protocol,
                    "model": state.target_model,
                    "audioDestination": "remote_endpoint",
                    "endpointHost": "openspeech.bytedance.com",
                    "ready": true,
                    "blockedReason": null
                })
            } else {
                json!({
                    "connectionId": "conn-ds",
                    "name": "Official DeepSeek",
                    "providerName": "deepseek",
                    "basis": { "connectionId": "conn-ds", "revision": 1 },
                    "protocol": "deepseek_tools_asr",
                    "model": null,
                    "audioDestination": "remote_endpoint",
                    "endpointHost": "api.deepseek.com",
                    "ready": true,
                    "blockedReason": null
                })
            };

            let local_model_id = state
                .target_local_model_id
                .as_deref()
                .unwrap_or("whisper-base-int8");
            let target_json = if state.target_is_local {
                json!({
                    "kind": "local_native",
                    "modelId": local_model_id
                })
            } else {
                json!({
                    "kind": "connection",
                    "connectionId": state.target_connection_id,
                    "protocol": state.target_protocol,
                    "model": state.target_model
                })
            };
            let polish_target_json = if state.polish_enabled && !state.polish_target_unavailable {
                let conn_name = state.polish_target_connection_name.as_deref().unwrap_or(
                    if state.polish_target_is_loopback {
                        "Ollama Local"
                    } else {
                        "OpenAI"
                    },
                );
                let default_conn_id = if state.polish_target_is_loopback {
                    "conn-local"
                } else {
                    "conn-openai"
                };
                let default_model_id = if state.polish_target_is_loopback {
                    "qwen3:8b"
                } else {
                    "gpt-4o-mini"
                };
                json!({
                    "connectionId": state.polish_connection_id.as_deref().unwrap_or(default_conn_id),
                    "connectionName": conn_name,
                    "providerName": if state.polish_target_is_loopback { "openai-compatible" } else { "openai" },
                    "modelId": state.polish_model_id.as_deref().unwrap_or(default_model_id),
                    "isLoopback": state.polish_target_is_loopback,
                    "endpointHost": if state.polish_target_is_loopback { "127.0.0.1:11434" } else { "api.openai.com" }
                })
            } else {
                Value::Null
            };

            return Ok(json!({
                "revision": state.revision,
                "policy": {
                    "target": target_json,
                    "allowLoopback": state.allow_loopback,
                    "language": state.language,
                    "prompt": state.prompt,
                    "polish": {
                        "enabled": state.polish_enabled,
                        "connectionId": state.polish_connection_id,
                        "modelId": state.polish_model_id,
                        "dictionaryTerms": state.polish_dictionary_terms
                    }
                },
                "choices": choices,
                "resolved": if state.target_is_local { Value::Null } else { resolved },
                "localNative": if state.target_is_local {
                    json!({
                        "ready": true,
                        "assetsReady": true,
                        "ortReady": true,
                        "blockedReason": null,
                        "detail": null,
                        "modelId": local_model_id
                    })
                } else {
                    Value::Null
                },
                "polishTarget": polish_target_json
            }));
        }
        Ok(Value::Null)
    }

    pub fn settings_mutation(
        &self,
        endpoint: String,
        method: String,
        input: Value,
        _secret: Option<String>,
    ) -> Result<Value, String> {
        {
            let mut state = self.state.lock().unwrap();
            state.query_log.push(format!("mutate:{endpoint}.{method}"));
        }
        if endpoint == "settings" && method == "create" {
            let mut state = self.state.lock().unwrap();
            let provider_name = input["connection"]["provider"]["name"]
                .as_str()
                .unwrap_or("openai");
            let is_compat = provider_name == "openai-compatible";
            let id = if is_compat {
                state.include_loopback_choice = true;
                "conn-local"
            } else {
                state.include_openai_choice = true;
                state.created_openai_choice = true;
                "conn-openai"
            };
            return Ok(json!({
                "operationId": "op-create",
                "reply": {
                    "receipt": {
                        "kind": "recorded",
                        "outcome": {
                            "kind": "returned",
                            "result": {
                                "kind": "success",
                                "value": {
                                    "kind": "committed",
                                    "connection": { "connectionId": id, "revision": 1 }
                                }
                            }
                        }
                    }
                }
            }));
        }
        if endpoint == "settings" && method == "saveCredential" {
            let mut state = self.state.lock().unwrap();
            state.created_connection_credential_configured = true;
            return Ok(json!({
                "operationId": "op-cred",
                "reply": {
                    "receipt": {
                        "kind": "recorded",
                        "outcome": {
                            "kind": "returned",
                            "result": {
                                "kind": "success",
                                "value": { "kind": "saved" }
                            }
                        }
                    }
                }
            }));
        }
        if endpoint == "settings" && method == "updateAssistantPreferences" {
            let mut state = self.state.lock().unwrap();
            let expected_revision = input.get("expectedRevision").and_then(Value::as_u64);
            state.seen_expected_revisions.push(expected_revision);
            if expected_revision != Some(state.revision) {
                return Ok(json!({
                    "reply": {
                        "receipt": {
                            "kind": "recorded",
                            "outcome": {
                                "kind": "returned",
                                "result": {
                                    "kind": "success",
                                    "value": {
                                        "kind": "revision_conflict",
                                        "currentRevision": state.revision
                                    }
                                }
                            }
                        }
                    }
                }));
            }
            let value = &input["mutation"]["value"];
            state.allow_loopback = value
                .get("allowLoopback")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if let Some(target) = value.get("target") {
                if target.get("kind").and_then(Value::as_str) == Some("local_native") {
                    state.target_is_local = true;
                    state.target_local_model_id = target
                        .get("modelId")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                } else {
                    if target.get("kind").and_then(Value::as_str) == Some("connection") {
                        state.target_is_local = false;
                    }
                    if let Some(id) = target.get("connectionId").and_then(Value::as_str) {
                        state.target_connection_id = id.to_owned();
                    }
                    if let Some(proto) = target.get("protocol").and_then(Value::as_str) {
                        state.target_protocol = proto.to_owned();
                    }
                    state.target_model = target
                        .get("model")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                }
            }
            state.language = value
                .get("language")
                .and_then(Value::as_str)
                .map(str::to_owned);
            state.prompt = value
                .get("prompt")
                .and_then(Value::as_str)
                .map(str::to_owned);
            if let Some(polish) = value.get("polish") {
                state.polish_enabled = polish
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                state.polish_connection_id = polish
                    .get("connectionId")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                state.polish_model_id = polish
                    .get("modelId")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                state.polish_dictionary_terms = polish
                    .get("dictionaryTerms")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
            } else {
                state.polish_enabled = false;
                state.polish_connection_id = None;
                state.polish_model_id = None;
                state.polish_dictionary_terms.clear();
            }
            state.revision += 1;
            let rev = state.revision;
            return Ok(json!({
                "reply": {
                    "receipt": {
                        "kind": "recorded",
                        "outcome": {
                            "kind": "returned",
                            "result": {
                                "kind": "success",
                                "value": { "kind": "committed", "revision": rev }
                            }
                        }
                    }
                }
            }));
        }
        Err("unexpected mutation".into())
    }
}

fn dictation_settings_app(state: Arc<Mutex<DictationHostState>>) -> nsh_testing::Headless {
    dictation_settings_app_for_os(state, Os::MacOs)
}

fn dictation_settings_app_for_os(
    state: Arc<Mutex<DictationHostState>>,
    os: Os,
) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    let host_state = Arc::clone(&state);
    registry.value("host", move || {
        Instance::new(DictationTestHost {
            state: Arc::clone(&host_state),
        })
    });
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/dictation-settings-page.tsx")
            .canonicalize()
            .unwrap(),
        minify: false,
        split: false,
        ui_sets: sets
            .iter()
            .flat_map(nsh_core::element::Registry::sets)
            .map(Into::into)
            .collect(),
        asset_root_from: Some(manifest_dir.join("../../..")),
        ..Default::default()
    })
    .unwrap();
    nsh_testing::Headless::start(nsh_engine::EngineConfig {
        viewport: Size::new(px(1080.0), px(760.0)),
        environment: Environment {
            os,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    })
    .unwrap()
}

#[test]
fn cloud_only_dictation_hides_loopback_toggle_and_protocol_row() {
    let state = Arc::new(Mutex::new(DictationHostState {
        revision: 1,
        include_loopback_choice: false,
        allow_loopback: false,
        target_connection_id: "conn-ds".into(),
        target_protocol: "deepseek_tools_asr".into(),
        target_model: None,
        language: None,
        prompt: None,
        ..Default::default()
    }));
    let mut app = dictation_settings_app(Arc::clone(&state));
    app.wait_for("text:Enable dictation").unwrap();

    app.wait_for("text:dictation-revision:1").unwrap();
    let initial_status_queries = state
        .lock()
        .unwrap()
        .query_log
        .iter()
        .filter(|entry| entry.as_str() == "settings.dictationStatus")
        .count();
    assert_eq!(initial_status_queries, 1);

    // Dictation search items live under Dictation, no longer duplicated under General.
    assert!(app.shows("general-has-dictation:false"));
    let search_summary = app
        .screen()
        .texts()
        .into_iter()
        .find(|t| t.starts_with("dictation-search-ids:"))
        .expect("dictation search ids text");
    assert!(search_summary.contains("dictation-connection"));
    assert!(search_summary.contains("dictation-allow-loopback"));
    assert!(search_summary.contains("dictation-model"));

    // Progressive disclosure: transcription section stays hidden while dictation is off.
    assert!(!app.shows("Transcription"));

    app.press("role:switch[Enable dictation]").unwrap();
    app.wait_for("text:Cloud · api.deepseek.com").unwrap();
    assert!(app.shows("Official DeepSeek"));

    // Cloud-only users never see the local-connection toggle or a single-option protocol row.
    assert!(!app.shows("Allow local connections"));
    assert!(!app.shows("Protocol"));
    assert!(!app.shows("Settings Host"));
}

#[test]
fn loopback_progressive_disclosure_fail_closed_and_sticky_footer_discard() {
    let state = Arc::new(Mutex::new(DictationHostState {
        revision: 1,
        include_loopback_choice: true,
        allow_loopback: false,
        target_connection_id: "conn-local".into(),
        target_protocol: "openai_audio_transcriptions".into(),
        target_model: Some("whisper-large-v3-turbo".into()),
        language: None,
        prompt: None,
        ..Default::default()
    }));
    let mut app = dictation_settings_app(Arc::clone(&state));
    app.wait_for("text:Enable dictation").unwrap();

    // Enable dictation -> reveals local connection, fail-closed warning, local toggle, and model.
    app.press("role:switch[Enable dictation]").unwrap();
    app.wait_for("text:Local · 127.0.0.1:8000").unwrap();
    assert!(app.shows("Allow local connections"));
    assert!(app.shows("Model"));
    assert!(!app.shows("Protocol"));
    assert!(app.shows(r#"Turn on "Allow local connections" to use this endpoint."#));

    // Advanced fields stay collapsed until opened.
    assert!(!app.shows("Language"));
    app.press("text:Advanced").unwrap();
    app.wait_for("text:Language").unwrap();
    assert!(app.shows("Prompt"));

    // Sticky footer stays hidden until a text field becomes dirty.
    assert!(!app.shows("Discard changes"));

    // Edit Model FIRST while dirty, then toggle Allow local connections on the same page.
    app.type_text("label:Model", "-custom").unwrap();
    app.wait_for("text:Discard changes").unwrap();
    assert!(app.shows("Save"));

    // Toggling Allow local connections commits rev 1 -> 2 and advances local draft baseline.
    app.press("role:switch[Allow local connections]").unwrap();
    app.wait_for_gone(
        r#"text:Turn on "Allow local connections" to use this endpoint."#,
        std::time::Duration::from_secs(3),
    )
    .unwrap();
    assert!(state.lock().unwrap().allow_loopback);
    assert_eq!(state.lock().unwrap().revision, 2);

    // Navigating away while dirty opens the standard SettingsDiscard confirmation dialog.
    app.press("role:button[Settings section General]").unwrap();
    app.wait_for("text:Discard unsaved changes?").unwrap();
    assert!(app.shows("Keep editing"));

    // Choosing Keep editing preserves the draft on Dictation.
    app.press("text:Keep editing").unwrap();
    app.wait_for_gone(
        "text:Discard unsaved changes?",
        std::time::Duration::from_secs(3),
    )
    .unwrap();
    assert!(app.shows("Discard changes"));

    // Pressing Save commits Model cleanly without false revision_conflict (expectedRevision = 2 -> 3).
    app.press("role:button[Save dictation settings]").unwrap();
    app.wait_for_gone("text:Discard changes", std::time::Duration::from_secs(3))
        .unwrap();
    let final_state = state.lock().unwrap();
    assert_eq!(
        final_state.target_model.as_deref(),
        Some("whisper-large-v3-turbo-custom")
    );
    assert_eq!(final_state.revision, 3);
    assert_eq!(final_state.seen_expected_revisions, vec![Some(1), Some(2)]);
}

#[test]
fn revision_zero_baseline_still_detects_concurrent_conflict() {
    let state = Arc::new(Mutex::new(DictationHostState {
        revision: 0,
        include_loopback_choice: true,
        allow_loopback: true,
        target_connection_id: "conn-local".into(),
        target_protocol: "openai_audio_transcriptions".into(),
        target_model: Some("whisper-1".into()),
        language: None,
        prompt: None,
        ..Default::default()
    }));
    let mut app = dictation_settings_app(Arc::clone(&state));
    app.wait_for("text:Enable dictation").unwrap();
    app.press("role:switch[Enable dictation]").unwrap();
    app.wait_for("text:Local · 127.0.0.1:8000").unwrap();

    // Edit Model while server is at revision 0.
    app.type_text("label:Model", "-v0").unwrap();
    app.wait_for("text:Discard changes").unwrap();

    // Simulate a concurrent write from another window advancing server revision 0 -> 1.
    state.lock().unwrap().revision = 1;

    // Saving must send expectedRevision = 0 (not treat 0 as falsy), trigger revision_conflict,
    // preserve the dirty draft, and surface the conflict notice WITHOUT a Retry button.
    app.press("role:button[Save dictation settings]").unwrap();
    app.wait_for(
        "text:Dictation settings were updated elsewhere. Review your changes and save again.",
    )
    .unwrap();
    assert!(app.shows("Discard changes"));
    assert!(!app.shows("Retry"));
    let final_state = state.lock().unwrap();
    assert_eq!(final_state.seen_expected_revisions, vec![Some(0)]);
    assert_eq!(final_state.target_model.as_deref(), Some("whisper-1"));
}

#[test]
fn add_connection_from_dictation_loads_catalog_revision_before_opening_providers() {
    let state = Arc::new(Mutex::new(DictationHostState {
        revision: 1,
        include_loopback_choice: false,
        allow_loopback: false,
        target_connection_id: "conn-ds".into(),
        target_protocol: "deepseek_tools_asr".into(),
        target_model: None,
        language: None,
        prompt: None,
        ..Default::default()
    }));
    let mut app = dictation_settings_app(Arc::clone(&state));
    app.wait_for("text:Enable dictation").unwrap();
    app.press("role:switch[Enable dictation]").unwrap();
    app.wait_for("text:Add a connection").unwrap();

    // User has never visited Models yet; clicking Add a connection must load settings.connections
    // first so connections.revision() is populated before entering the provider picker.
    app.press("text:Add a connection").unwrap();
    app.wait_for("text:OpenAI").unwrap();

    let log = state.lock().unwrap().query_log.clone();
    let conn_idx = log
        .iter()
        .position(|entry| entry == "settings.connections")
        .expect("settings.connections must be queried to populate catalog revision");
    let prov_idx = log
        .iter()
        .position(|entry| entry == "settings.providers")
        .expect("settings.providers must be queried after opening new connection");
    assert!(
        conn_idx < prov_idx,
        "expected settings.connections before settings.providers, got: {log:?}"
    );
}

#[test]
fn quick_tools_add_connection_hides_connection_list_on_load_failure() {
    let state = Arc::new(Mutex::new(DictationHostState {
        storage_prefix: Some("quick-fail:".into()),
        revision: 1,
        fail_connections_query: true,
        target_connection_id: "conn-ds".into(),
        target_protocol: "deepseek_tools_asr".into(),
        ..Default::default()
    }));
    let mut app = dictation_settings_app(Arc::clone(&state));
    app.wait_for("text:Enable dictation").unwrap();
    app.press("role:switch[Enable dictation]").unwrap();
    app.wait_for("text:Add a connection").unwrap();

    // Clicking Add a connection when catalog load fails must show the problem view under
    // "Add connection" and NEVER expose the full Models ConnectionList.
    app.press("text:Add a connection").unwrap();
    app.wait_for("text:quick-title:Add connection").unwrap();
    app.wait_for("text:Retry").unwrap();
    assert!(!app.shows("Existing DeepSeek Connection"));
}

#[test]
fn quick_tools_add_connection_saves_keyless_loopback_and_selects_it() {
    let state = Arc::new(Mutex::new(DictationHostState {
        storage_prefix: Some("quick-loopback:".into()),
        revision: 1,
        include_loopback_choice: false,
        allow_loopback: false,
        target_connection_id: "conn-ds".into(),
        target_protocol: "deepseek_tools_asr".into(),
        ..Default::default()
    }));
    let mut app = dictation_settings_app(Arc::clone(&state));
    app.wait_for("text:Enable dictation").unwrap();
    app.press("role:switch[Enable dictation]").unwrap();
    app.wait_for("text:Add a connection").unwrap();

    // Open Add a connection from Quick Tools -> pick OpenAI Compatible and enter loopback Base URL.
    app.press("text:Add a connection").unwrap();
    app.wait_for("text:OpenAI Compatible").unwrap();
    assert!(!app.shows("Existing DeepSeek Connection"));
    app.press("text:OpenAI Compatible").unwrap();
    app.wait_for("label:Base URL").unwrap();
    app.type_text("label:Base URL", "http://127.0.0.1:8000/v1")
        .unwrap();

    // Save WITHOUT entering an API key (credential.configured remains false).
    // Keyless loopback endpoint must still trigger connectionSaved, return to Dictation,
    // refresh dictationStatus, and auto-select conn-local.
    app.press("role:button[Save connection]").unwrap();
    app.wait_for("text:quick-title:Dictation").unwrap();
    app.wait_for("text:Local · 127.0.0.1:8000").unwrap();
    let final_state = state.lock().unwrap();
    assert_eq!(final_state.target_connection_id, "conn-local");
    assert!(!final_state.created_connection_credential_configured);
}

#[test]
fn quick_tools_add_connection_saves_cloud_with_key_and_selects_it() {
    let state = Arc::new(Mutex::new(DictationHostState {
        storage_prefix: Some("quick-cloud:".into()),
        revision: 1,
        include_openai_choice: false,
        target_connection_id: "conn-ds".into(),
        target_protocol: "deepseek_tools_asr".into(),
        ..Default::default()
    }));
    let mut app = dictation_settings_app(Arc::clone(&state));
    app.wait_for("text:Enable dictation").unwrap();
    app.press("role:switch[Enable dictation]").unwrap();
    app.wait_for("text:Add a connection").unwrap();

    app.press("text:Add a connection").unwrap();
    app.wait_for("text:OpenAI").unwrap();
    app.press("text:OpenAI").unwrap();
    app.wait_for("label:API key").unwrap();
    app.type_text("label:API key", "sk-test-1234").unwrap();
    app.press("role:button[Save connection]").unwrap();

    // Returns to Quick Tools Dictation, refreshes dictationStatus, and selects the new conn-openai.
    app.wait_for("text:quick-title:Dictation").unwrap();
    app.wait_for("text:Cloud · api.openai.com").unwrap();
    let final_state = state.lock().unwrap();
    assert_eq!(final_state.target_connection_id, "conn-openai");
    assert!(final_state.created_connection_credential_configured);
}

#[test]
fn quick_tools_add_connection_without_key_keeps_existing_working_dictation_target() {
    let state = Arc::new(Mutex::new(DictationHostState {
        storage_prefix: Some("quick-cloud-nokey:".into()),
        revision: 1,
        include_openai_choice: false,
        target_connection_id: "conn-ds".into(),
        target_protocol: "deepseek_tools_asr".into(),
        ..Default::default()
    }));
    let mut app = dictation_settings_app(Arc::clone(&state));
    app.wait_for("text:Enable dictation").unwrap();
    app.press("role:switch[Enable dictation]").unwrap();
    app.wait_for("text:Add a connection").unwrap();

    app.press("text:Add a connection").unwrap();
    app.wait_for("text:OpenAI").unwrap();
    app.press("text:OpenAI").unwrap();
    app.wait_for("label:API key").unwrap();
    // Save official cloud connection with empty API key.
    app.press("role:button[Save connection]").unwrap();

    // Returns to Quick Tools Dictation without overwriting the working DeepSeek target.
    app.wait_for("text:quick-title:Dictation").unwrap();
    app.wait_for("text:Cloud · api.deepseek.com").unwrap();
    let final_state = state.lock().unwrap();
    assert_eq!(final_state.target_connection_id, "conn-ds");
    assert_eq!(final_state.revision, 1);
    assert!(final_state.include_openai_choice);
    assert!(!final_state.created_connection_credential_configured);
}

#[test]
fn non_local_windows_settings_hides_dictation_and_isolates_local_dictation_state() {
    let state = Arc::new(Mutex::new(DictationHostState {
        storage_prefix: Some("remote-wsl:".into()),
        revision: 1,
        target_connection_id: "conn-ds".into(),
        target_protocol: "deepseek_tools_asr".into(),
        ..Default::default()
    }));
    let mut app = dictation_settings_app_for_os(Arc::clone(&state), Os::Windows);

    // Local dictation preferences load at revision 1, while the non-local settings instance
    // redirects restored `dictation` to General and loads remote assistantPreferences (rev 99).
    app.wait_for("text:dictation-revision:1").unwrap();
    app.wait_for("text:Ada").unwrap();

    // Non-local General preferences must NOT overwrite local dictationPreferences revision.
    assert!(app.shows("dictation-revision:1"));
    assert!(!app.shows("dictation-revision:99"));

    // Dictation page and search entries are hidden on non-local targets.
    assert!(!app.shows("Dictation"));
    assert!(!app.shows("Enable dictation"));
    let search_summary = app
        .screen()
        .texts()
        .into_iter()
        .find(|t| t.starts_with("dictation-search-ids:"))
        .expect("dictation search ids text");
    assert_eq!(search_summary, "dictation-search-ids:");

    // Opening Add connection -> DeepSeek on a non-local target must NOT offer local dictation.
    app.press("role:button[Settings section Models]").unwrap();
    app.wait_for("text:Add connection").unwrap();
    app.press("text:Add connection").unwrap();
    app.wait_for("text:DeepSeek").unwrap();
    app.press("text:DeepSeek").unwrap();
    app.wait_for("label:API key").unwrap();
    assert!(!app.shows("Use for dictation"));
}

#[test]
fn local_windows_models_add_deepseek_offers_dictation_toggle() {
    let state = Arc::new(Mutex::new(DictationHostState {
        storage_prefix: Some("local-win:".into()),
        revision: 1,
        target_connection_id: "conn-ds".into(),
        target_protocol: "deepseek_tools_asr".into(),
        ..Default::default()
    }));
    let mut app = dictation_settings_app_for_os(Arc::clone(&state), Os::Windows);
    app.wait_for("text:Enable dictation").unwrap();

    app.press("role:button[Settings section Models]").unwrap();
    app.wait_for("text:Add connection").unwrap();
    app.press("text:Add connection").unwrap();
    app.wait_for("text:DeepSeek").unwrap();
    app.press("text:DeepSeek").unwrap();
    app.wait_for("label:API key").unwrap();
    assert!(app.shows("Use for dictation"));
}

#[test]
fn proprietary_stt_connections_surface_model_hints_and_protocol_notes() {
    for (conn_id, protocol, model, expected_note, expect_volc_desc) in [
        (
            "conn-deepgram",
            "deepgram_listen_v1",
            "nova-3",
            "Cloud · api.deepgram.com · Deepgram",
            false,
        ),
        (
            "conn-dashscope",
            "dashscope_asr",
            "qwen3-asr-flash",
            "Cloud · dashscope.aliyuncs.com · DashScope",
            false,
        ),
        (
            "conn-volcengine",
            "volcengine_asr_flash",
            "volc.bigasr.auc_turbo",
            "Cloud · openspeech.bytedance.com · Volcengine Doubao",
            true,
        ),
    ] {
        let state = Arc::new(Mutex::new(DictationHostState {
            storage_prefix: Some(format!("prop-{conn_id}:")),
            revision: 1,
            include_proprietary_choices: true,
            target_connection_id: conn_id.into(),
            target_protocol: protocol.into(),
            target_model: Some(model.into()),
            ..Default::default()
        }));
        let mut app = dictation_settings_app(Arc::clone(&state));
        app.wait_for("text:Enable dictation").unwrap();
        app.press("role:switch[Enable dictation]").unwrap();
        app.wait_for(&format!("text:{expected_note}")).unwrap();
        app.wait_for("text:Model").unwrap();
        app.wait_for("text:Advanced").unwrap();
        assert_eq!(
            app.shows("Volcengine speech resource ID, such as volc.bigasr.auc_turbo."),
            expect_volc_desc,
            "unexpected Volcengine resource ID hint for {conn_id}"
        );
        app.press("text:Advanced").unwrap();
        app.wait_for("text:Language").unwrap();
        assert_eq!(
            app.shows("Optional regional language code, such as zh-CN, en-US, or ja-JP."),
            expect_volc_desc,
            "unexpected Volcengine regional language hint for {conn_id}"
        );
    }

    // Edit and save a custom Volcengine resource ID through Settings -> Dictation and confirm re-echo.
    let state = Arc::new(Mutex::new(DictationHostState {
        storage_prefix: Some("prop-save-volc:".into()),
        revision: 1,
        include_proprietary_choices: true,
        target_connection_id: "conn-volcengine".into(),
        target_protocol: "volcengine_asr_flash".into(),
        target_model: Some("volc.bigasr.auc_turbo".into()),
        ..Default::default()
    }));
    let mut app = dictation_settings_app(Arc::clone(&state));
    app.wait_for("text:Enable dictation").unwrap();
    app.press("role:switch[Enable dictation]").unwrap();
    app.wait_for("text:Cloud · openspeech.bytedance.com · Volcengine Doubao")
        .unwrap();
    app.wait_for("text:volc.bigasr.auc_turbo").unwrap();

    app.type_text("label:Model", ".custom").unwrap();
    app.wait_for("role:button[Save dictation settings]")
        .unwrap();
    app.press("role:button[Save dictation settings]").unwrap();
    app.wait_for_gone("text:Discard changes", std::time::Duration::from_secs(3))
        .unwrap();
    {
        let guard = state.lock().unwrap();
        assert_eq!(
            guard.target_model.as_deref(),
            Some("volc.bigasr.auc_turbo.custom")
        );
        assert_eq!(guard.target_protocol, "volcengine_asr_flash");
    }

    // Re-mount a fresh Settings -> Dictation instance against the same persisted state:
    // typing ".v2" produces "volc.bigasr.auc_turbo.custom.v2" only if the saved custom ID echoed back.
    let mut reopened = dictation_settings_app(Arc::clone(&state));
    reopened.wait_for("text:Enable dictation").unwrap();
    reopened.press("role:switch[Enable dictation]").unwrap();
    reopened
        .wait_for("text:Cloud · openspeech.bytedance.com · Volcengine Doubao")
        .unwrap();
    reopened.type_text("label:Model", ".v2").unwrap();
    reopened
        .wait_for("role:button[Save dictation settings]")
        .unwrap();
    reopened
        .press("role:button[Save dictation settings]")
        .unwrap();
    reopened
        .wait_for_gone("text:Discard changes", std::time::Duration::from_secs(3))
        .unwrap();
    {
        let guard = state.lock().unwrap();
        assert_eq!(
            guard.target_model.as_deref(),
            Some("volc.bigasr.auc_turbo.custom.v2")
        );
        assert_eq!(guard.target_protocol, "volcengine_asr_flash");
    }
}

#[test]
fn hold_input_to_dictate_defaults_off_and_toggles_when_enabled() {
    let state = Arc::new(Mutex::new(DictationHostState {
        storage_prefix: Some("hold-toggle:".into()),
        revision: 1,
        target_connection_id: "conn-ds".into(),
        target_protocol: "deepseek_tools_asr".into(),
        ..Default::default()
    }));
    let mut app = dictation_settings_app(Arc::clone(&state));
    app.wait_for("text:Enable dictation").unwrap();
    let hold_switch = "role:switch[Hold input to dictate]";
    app.wait_for(hold_switch).unwrap();

    // Off and disabled while dictation is off.
    let initial = app.screen().accessibility_state(hold_switch).unwrap();
    assert_eq!(initial.checked, Some(nsh_core::Checked::False));
    assert!(initial.disabled);

    // Enable dictation first: switch becomes interactive and remains off by default.
    app.press("role:switch[Enable dictation]").unwrap();
    app.wait_for("text:Transcription").unwrap();
    let enabled_before = app.screen().accessibility_state(hold_switch).unwrap();
    assert_eq!(enabled_before.checked, Some(nsh_core::Checked::False));
    assert!(!enabled_before.disabled);

    // Toggle "Hold input to dictate" on and verify checked state flips to True.
    app.press(hold_switch).unwrap();
    app.wait_until(
        "hold-input-to-dictate checked",
        std::time::Duration::from_secs(3),
        |screen| {
            screen
                .accessibility_state(hold_switch)
                .ok()
                .and_then(|s| s.checked)
                == Some(nsh_core::Checked::True)
        },
    )
    .unwrap();
    assert_eq!(
        app.screen()
            .accessibility_state(hold_switch)
            .unwrap()
            .checked,
        Some(nsh_core::Checked::True)
    );
}

#[test]
fn post_processing_polish_defaults_off_and_saves_custom_dictionary() {
    let state = Arc::new(Mutex::new(DictationHostState {
        storage_prefix: Some("polish-ui:".into()),
        revision: 1,
        include_openai_choice: true,
        target_connection_id: "conn-openai".into(),
        target_protocol: "openai_audio_transcriptions".into(),
        target_model: Some("gpt-4o-mini-transcribe".into()),
        ..Default::default()
    }));
    let mut app = dictation_settings_app(Arc::clone(&state));
    app.wait_for("text:Enable dictation").unwrap();
    app.press("role:switch[Enable dictation]").unwrap();
    app.wait_for("text:Post-processing").unwrap();
    app.wait_for("role:switch[Polish transcripts]").unwrap();

    // Progressive disclosure: model picker & custom dictionary stay hidden while polish is off,
    // and the paginated settings.models catalog is NOT eagerly fetched until polish is enabled.
    assert!(!app.shows("Polish model"));
    assert!(!app.shows("Custom dictionary"));
    assert!(
        !state
            .lock()
            .unwrap()
            .query_log
            .iter()
            .any(|entry| entry == "settings.models"),
        "settings.models must stay lazy while polish is disabled"
    );

    // Turning Polish transcripts on commits enabled=true, lazily loads settings.models,
    // and reveals model picker & folded custom dictionary.
    app.press("role:switch[Polish transcripts]").unwrap();
    app.wait_for("text:Polish model").unwrap();
    app.wait_for("text:Custom dictionary").unwrap();
    assert!(state.lock().unwrap().polish_enabled);
    assert!(
        state
            .lock()
            .unwrap()
            .query_log
            .iter()
            .any(|entry| entry == "settings.models"),
        "enabling polish should lazily fetch settings.models"
    );

    // Editing custom dictionary (one term per line, preserving commas losslessly) persists normalized terms.
    app.type_text("label:Custom dictionary", "ACME, Inc.\nQwen3-ASR")
        .unwrap();
    app.wait_for("role:button[Save dictation settings]")
        .unwrap();
    app.press("role:button[Save dictation settings]").unwrap();
    app.wait_for("text:2 / 200").unwrap();
    let saved_terms = state.lock().unwrap().polish_dictionary_terms.clone();
    assert_eq!(
        saved_terms,
        vec!["ACME, Inc.".to_string(), "Qwen3-ASR".to_string()]
    );

    // Enter an invalid >64-char dictionary term, then toggle Polish transcripts OFF:
    // the hidden dictionary error must not block saving Model changes.
    let overlong = format!("\n{}", "x".repeat(70));
    app.type_text("label:Custom dictionary", &overlong).unwrap();
    app.wait_for("text:Each dictionary term can be at most 64 characters.")
        .unwrap();
    app.press("role:switch[Polish transcripts]").unwrap();
    app.wait_for_gone("text:Custom dictionary", std::time::Duration::from_secs(3))
        .unwrap();
    assert!(!state.lock().unwrap().polish_enabled);

    app.type_text("label:Model", "-v2").unwrap();
    app.wait_for("role:button[Save dictation settings]")
        .unwrap();
    app.press("role:button[Save dictation settings]").unwrap();
    app.wait_for_gone("text:Discard changes", std::time::Duration::from_secs(3))
        .unwrap();
    assert_eq!(
        state.lock().unwrap().target_model.as_deref(),
        Some("gpt-4o-mini-transcribe-v2")
    );
    // Previously saved valid dictionary terms remain intact (invalid hidden draft was not submitted).
    assert_eq!(
        state.lock().unwrap().polish_dictionary_terms,
        vec!["ACME, Inc.".to_string(), "Qwen3-ASR".to_string()]
    );
}

#[test]
fn dictation_on_device_asr_with_cloud_polish_shows_explicit_data_routing_notice() {
    let state = Arc::new(Mutex::new(DictationHostState {
        storage_prefix: Some("polish-on-device-cloud-test:".into()),
        revision: 2,
        include_openai_choice: true,
        target_is_local: true,
        target_connection_id: "conn-openai".into(),
        target_protocol: "openai_audio_transcriptions".into(),
        target_model: None,
        polish_enabled: true,
        polish_connection_id: Some("conn-openai".into()),
        polish_model_id: Some("gpt-4o-mini".into()),
        polish_dictionary_terms: vec!["Maka".into(), "AppKit".into()],
        polish_target_connection_name: Some("OpenAI".into()),
        polish_target_is_loopback: false,
        ..Default::default()
    }));

    let mut app = dictation_settings_app(Arc::clone(&state));
    app.wait_for("text:Enable dictation").unwrap();
    app.press("role:switch[Enable dictation]").unwrap();
    app.wait_for("text:Post-processing").unwrap();
    app.wait_for(
        "text:Audio stays on this device, but transcripts and your custom dictionary are sent to OpenAI for polishing.",
    )
    .unwrap();
    app.wait_for("text:Custom dictionary").unwrap();
}

#[test]
fn dictation_polish_default_model_switch_from_local_to_cloud_syncs_dropdown_and_callout_on_menu_open()
 {
    let state = Arc::new(Mutex::new(DictationHostState {
        storage_prefix: Some("polish-default-switch-test:".into()),
        revision: 2,
        include_openai_choice: true,
        target_is_local: true,
        target_connection_id: "conn-openai".into(),
        target_protocol: "openai_audio_transcriptions".into(),
        polish_enabled: true,
        polish_connection_id: None,
        polish_model_id: None,
        polish_target_connection_name: Some("Ollama Local".into()),
        polish_target_is_loopback: true,
        ..Default::default()
    }));

    let mut app = dictation_settings_app(Arc::clone(&state));
    app.wait_for("text:Enable dictation").unwrap();
    app.press("role:switch[Enable dictation]").unwrap();
    app.wait_for(
        "text:On-device audio stays local. Transcripts and your custom dictionary are sent to local connection Ollama Local.",
    )
    .unwrap();
    app.wait_for("text:Default model (Qwen3 8B)").unwrap();

    // Default chat model changes externally from local Ollama to cloud OpenAI.
    {
        let mut guard = state.lock().unwrap();
        guard.polish_target_connection_name = Some("OpenAI".into());
        guard.polish_target_is_loopback = false;
    }

    // Opening the Polish model dropdown refreshes the authoritative snapshot so
    // both the dropdown label and the data-destination callout flip to OpenAI together.
    app.press("label:Polish model").unwrap();
    app.wait_for(
        "text:Audio stays on this device, but transcripts and your custom dictionary are sent to OpenAI for polishing.",
    )
    .unwrap();
    app.wait_for("text:Default model (GPT-4o mini)").unwrap();
}

#[test]
fn dictation_polish_disabled_selected_model_refresh_downgrades_dropdown_and_callout_without_stale_cache()
 {
    let state = Arc::new(Mutex::new(DictationHostState {
        storage_prefix: Some("polish-disabled-model-refresh-test:".into()),
        revision: 3,
        include_openai_choice: true,
        target_is_local: true,
        target_connection_id: "conn-openai".into(),
        target_protocol: "openai_audio_transcriptions".into(),
        polish_enabled: true,
        polish_connection_id: Some("conn-openai".into()),
        polish_model_id: Some("gpt-4o-mini".into()),
        polish_target_connection_name: Some("OpenAI".into()),
        polish_target_is_loopback: false,
        ..Default::default()
    }));

    let mut app = dictation_settings_app(Arc::clone(&state));
    app.wait_for("text:Enable dictation").unwrap();
    app.press("role:switch[Enable dictation]").unwrap();
    app.wait_for(
        "text:Audio stays on this device, but transcripts and your custom dictionary are sent to OpenAI for polishing.",
    )
    .unwrap();
    // Confirm the model catalog has loaded and cached GPT-4o mini.
    app.wait_for("text:GPT-4o mini").unwrap();

    // Disable the selected model externally; even if settings.models fails and
    // leaves the previous availableModels cache in memory, refreshing dictationStatus
    // must downgrade BOTH the callout and the dropdown to unavailable.
    {
        let mut guard = state.lock().unwrap();
        guard.polish_target_unavailable = true;
        guard.models_query_fail = true;
    }

    // Trigger page focus/re-activation refresh (dictationPreferences.refresh()).
    app.press("role:button[Settings section General]").unwrap();
    app.press("role:button[Settings section Dictation]")
        .unwrap();
    app.wait_for("text:No polish model is available yet. Raw transcripts will be kept as-is.")
        .unwrap();
    app.wait_for("text:· Unavailable").unwrap();
    assert!(!app.shows("GPT-4o mini"));
}

#[test]
fn dictation_settings_distinguishes_qwen3_metal_gpu_and_cross_platform_cpu_modes() {
    // 1. Apple Silicon Metal GPU view
    let metal_state = Arc::new(Mutex::new(DictationHostState {
        storage_prefix: Some("qwen3-metal-ui:".into()),
        revision: 1,
        target_is_local: true,
        target_local_model_id: Some("qwen3-asr-0.6b-q8".into()),
        qwen3_acceleration: Some("metal".into()),
        ..Default::default()
    }));
    let mut metal_app = dictation_settings_app(metal_state);
    metal_app.wait_for("text:Enable dictation").unwrap();
    metal_app.press("role:switch[Enable dictation]").unwrap();
    metal_app
        .wait_for("text:Qwen3-ASR 0.6B (Apple Silicon GPU · High quality)")
        .unwrap();
    metal_app
        .wait_for("text:High-quality offline recognition accelerated by Apple Silicon Metal GPU.")
        .unwrap();
    metal_app
        .wait_for(
            "text:Apple Silicon Metal GPU (~1.75 GB download, ~950 MB on disk) · Not installed",
        )
        .unwrap();

    // 2. Cross-platform CPU view (Windows / Linux / Intel Mac)
    let cpu_state = Arc::new(Mutex::new(DictationHostState {
        storage_prefix: Some("qwen3-cpu-ui:".into()),
        revision: 1,
        target_is_local: true,
        target_local_model_id: Some("qwen3-asr-0.6b-q8".into()),
        qwen3_acceleration: Some("cpu".into()),
        ..Default::default()
    }));
    let mut cpu_app = dictation_settings_app_for_os(cpu_state, Os::Windows);
    cpu_app.wait_for("text:Enable dictation").unwrap();
    cpu_app.press("role:switch[Enable dictation]").unwrap();
    cpu_app
        .wait_for("text:Qwen3-ASR 0.6B (CPU · High quality, slower)")
        .unwrap();
    cpu_app
        .wait_for(
            "text:High-quality cross-platform CPU offline recognition. Slower on CPU; 8+ cores recommended.",
        )
        .unwrap();
    cpu_app
        .wait_for(
            "text:Cross-platform CPU (~1.75 GB download, ~950 MB on disk · slower, 8+ cores recommended) · Not installed",
        )
        .unwrap();
}

#[test]
fn dictation_on_device_whisper_small_tier_selects_and_displays_assets_and_ort() {
    let state = Arc::new(Mutex::new(DictationHostState {
        storage_prefix: Some("whisper-small-tier-test:".into()),
        revision: 1,
        target_is_local: true,
        target_local_model_id: Some("whisper-base-int8".into()),
        ..Default::default()
    }));

    let mut app = dictation_settings_app(Arc::clone(&state));
    app.wait_for("text:Enable dictation").unwrap();
    app.press("role:switch[Enable dictation]").unwrap();
    app.wait_for("text:Whisper Base (CPU · Fast)").unwrap();
    app.wait_for("text:Whisper Base (INT8)").unwrap();
    app.wait_for("text:Whisper Small (INT8)").unwrap();
    app.wait_for("text:Qwen3-ASR 0.6B (Q8_0)").unwrap();
    let rendered_texts = app.screen().texts();
    assert!(
        !rendered_texts
            .iter()
            .any(|text| text.contains("Apache-2.0") || text.contains("MIT"))
    );
    app.wait_for("text:ONNX Runtime").unwrap();

    // Select the balanced high-quality Whisper Small INT8 tier.
    app.press("label:Local model").unwrap();
    app.wait_for("text:Whisper Small (CPU · Balanced quality)")
        .unwrap();
    app.press("text:Whisper Small (CPU · Balanced quality)")
        .unwrap();

    app.wait_for(
        "text:Balanced high-quality cross-platform CPU offline recognition via ONNX Runtime, better for Chinese and English mixed speech.",
    )
    .unwrap();
    assert_eq!(
        state.lock().unwrap().target_local_model_id.as_deref(),
        Some("whisper-small-int8")
    );
    // ONNX Runtime row must remain visible for Whisper Small (same ORT backend as Whisper Base).
    assert!(app.shows("ONNX Runtime"));
}

#[test]
fn dictation_on_device_whisper_small_shows_ort_install_entry_when_ort_missing() {
    let state = Arc::new(Mutex::new(DictationHostState {
        storage_prefix: Some("whisper-small-ort-missing-test:".into()),
        revision: 1,
        target_is_local: true,
        target_local_model_id: Some("whisper-small-int8".into()),
        ort_not_installed: true,
        ..Default::default()
    }));

    let mut app = dictation_settings_app(Arc::clone(&state));
    app.wait_for("text:Enable dictation").unwrap();
    app.press("role:switch[Enable dictation]").unwrap();
    app.wait_for("text:Whisper Small (CPU · Balanced quality)")
        .unwrap();
    // Even when ONNX Runtime is missing/unconfigured, selecting Whisper Small must keep
    // the ONNX Runtime row and its Install entry visible (verifying isOnnxWhisperModelId).
    app.wait_for("text:ONNX Runtime").unwrap();
    app.wait_for(
        "text:Not installed · Install the platform ONNX Runtime library or set ORT_DYLIB_PATH.",
    )
    .unwrap();
    assert!(app.shows("Install"));
}

#[test]
fn download_local_model_cta_navigates_to_connections_and_highlights_builtin_local_models_anchor() {
    let state = Arc::new(Mutex::new(DictationHostState {
        storage_prefix: Some("download-local-anchor-test:".into()),
        revision: 1,
        target_is_local: true,
        target_local_model_id: Some("qwen3-asr-0.6b-q8".into()),
        polish_enabled: true,
        polish_target_connection_name: Some("OpenAI".into()),
        polish_target_is_loopback: false,
        ..Default::default()
    }));

    let mut app = dictation_settings_app(Arc::clone(&state));
    app.wait_for("text:Enable dictation").unwrap();
    app.press("role:switch[Enable dictation]").unwrap();
    app.wait_for("text:Post-processing").unwrap();
    app.wait_for("role:button[Download local model]").unwrap();

    // Clicking "Download local model" navigates to Settings -> Models (connections)
    // and activates the #builtin-local-models SettingsAnchor scroll & highlight ring.
    app.press("role:button[Download local model]").unwrap();
    app.wait_for("text:Built-in Local Models").unwrap();
    app.wait_for("id:settings-highlight-builtin-local-models")
        .unwrap();
}

#[test]
fn dictation_settings_qwen3_1_7b_flagship_tier_selects_and_distinguishes_metal_and_cpu() {
    // 1. Apple Silicon Metal GPU view: switch from 0.6B to 1.7B flagship tier
    let metal_state = Arc::new(Mutex::new(DictationHostState {
        storage_prefix: Some("qwen3-17b-metal-ui:".into()),
        revision: 1,
        target_is_local: true,
        target_local_model_id: Some("qwen3-asr-0.6b-q8".into()),
        qwen3_acceleration: Some("metal".into()),
        ..Default::default()
    }));
    let mut metal_app = dictation_settings_app(Arc::clone(&metal_state));
    metal_app.wait_for("text:Enable dictation").unwrap();
    metal_app.press("role:switch[Enable dictation]").unwrap();
    metal_app.wait_for("text:Qwen3-ASR 0.6B (Q8_0)").unwrap();
    metal_app.wait_for("text:Qwen3-ASR 1.7B (Q8_0)").unwrap();
    metal_app
        .wait_for(
            "text:Apple Silicon Metal GPU (~4.38 GB download, ~2.3 GB on disk) · Not installed",
        )
        .unwrap();

    metal_app.press("label:Local model").unwrap();
    metal_app
        .wait_for("text:Qwen3-ASR 1.7B (Apple Silicon GPU · Highest accuracy)")
        .unwrap();
    metal_app
        .press("text:Qwen3-ASR 1.7B (Apple Silicon GPU · Highest accuracy)")
        .unwrap();
    metal_app
        .wait_for(
            "text:Flagship highest-accuracy offline recognition accelerated by Apple Silicon Metal GPU.",
        )
        .unwrap();
    assert_eq!(
        metal_state.lock().unwrap().target_local_model_id.as_deref(),
        Some("qwen3-asr-1.7b-q8")
    );

    // 2. Cross-platform CPU view (Windows / Linux / Intel Mac)
    let cpu_state = Arc::new(Mutex::new(DictationHostState {
        storage_prefix: Some("qwen3-17b-cpu-ui:".into()),
        revision: 1,
        target_is_local: true,
        target_local_model_id: Some("qwen3-asr-1.7b-q8".into()),
        qwen3_acceleration: Some("cpu".into()),
        ..Default::default()
    }));
    let mut cpu_app = dictation_settings_app_for_os(cpu_state, Os::Windows);
    cpu_app.wait_for("text:Enable dictation").unwrap();
    cpu_app.press("role:switch[Enable dictation]").unwrap();
    cpu_app
        .wait_for("text:Qwen3-ASR 1.7B (CPU · Highest accuracy, slower)")
        .unwrap();
    cpu_app
        .wait_for(
            "text:Flagship highest-accuracy cross-platform CPU offline recognition. Much slower on CPU; 16 GB RAM recommended.",
        )
        .unwrap();
    cpu_app
        .wait_for(
            "text:Cross-platform CPU (~4.38 GB download, ~2.3 GB on disk · slower, 16 GB RAM recommended) · Not installed",
        )
        .unwrap();
}
