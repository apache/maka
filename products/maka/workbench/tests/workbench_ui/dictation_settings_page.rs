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
    include_proprietary_choices: bool,
    fail_connections_query: bool,
    created_connection_credential_configured: bool,
    allow_loopback: bool,
    target_connection_id: String,
    target_managed_model_id: Option<String>,
    target_protocol: String,
    target_model: Option<String>,
    managed_models: Vec<Value>,
    language: Option<String>,
    prompt: Option<String>,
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
                    "anonymous": false,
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
                choices.push(json!({
                    "name": "OpenAI",
                    "providerName": "openai",
                    "basis": { "connectionId": "conn-openai", "revision": 2 },
                    "supportedProtocols": ["openai_audio_transcriptions"],
                    "defaultProtocol": "openai_audio_transcriptions",
                    "defaultModel": "gpt-4o-mini-transcribe",
                    "audioDestination": "remote_endpoint",
                    "endpointHost": "api.openai.com",
                    "hasCredential": true,
                    "apiKeyRequired": true,
                    "ready": true,
                    "blockedReason": null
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

            let resolved = if let Some(model_id) = state.target_managed_model_id.as_deref() {
                let installed = state.managed_models.iter().any(|m| {
                    m["id"].as_str() == Some(model_id) && m["phase"].as_str() == Some("installed")
                });
                let name = state
                    .managed_models
                    .iter()
                    .find(|m| m["id"].as_str() == Some(model_id))
                    .and_then(|m| m["name"].as_str())
                    .map(str::to_owned);
                json!({
                    "connectionId": "",
                    "managedLocalModelId": model_id,
                    "name": name,
                    "providerName": null,
                    "basis": null,
                    "protocol": "openai_audio_transcriptions",
                    "model": model_id,
                    "audioDestination": "device_only",
                    "endpointHost": null,
                    "ready": installed,
                    "blockedReason": if installed { Value::Null } else { Value::String("managed_model_not_installed".into()) }
                })
            } else if state.target_connection_id == "conn-local" {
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

            let policy_target = if let Some(model_id) = state.target_managed_model_id.as_deref() {
                json!({
                    "kind": "managed_local",
                    "modelId": model_id
                })
            } else {
                json!({
                    "kind": "connection",
                    "connectionId": state.target_connection_id,
                    "protocol": state.target_protocol,
                    "model": state.target_model
                })
            };
            let managed_local_models: Vec<Value> = state
                .managed_models
                .iter()
                .map(|m| {
                    let mut entry = m.clone();
                    let is_active = state.target_managed_model_id.as_deref() == m["id"].as_str();
                    entry["active"] = json!(is_active);
                    entry
                })
                .collect();
            return Ok(json!({
                "revision": state.revision,
                "policy": {
                    "target": policy_target,
                    "allowLoopback": state.allow_loopback,
                    "language": state.language,
                    "prompt": state.prompt
                },
                "choices": choices,
                "resolved": resolved,
                "managedLocalModels": managed_local_models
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
        if endpoint == "settings" && method == "dictationManagedModelDownload" {
            let mut state = self.state.lock().unwrap();
            let model_id = input["modelId"].as_str().unwrap_or("");
            for model in &mut state.managed_models {
                if model["id"].as_str() == Some(model_id) {
                    model["phase"] = json!("installed");
                    model["downloadedBytes"] = model["totalBytes"].clone();
                    model["resumable"] = json!(false);
                    model["error"] = Value::Null;
                }
            }
            return Ok(json!({
                "operationId": "op-download",
                "reply": {
                    "receipt": {
                        "kind": "recorded",
                        "outcome": {
                            "kind": "returned",
                            "result": { "kind": "success", "value": { "ok": true } }
                        }
                    }
                }
            }));
        }
        if endpoint == "settings" && method == "dictationManagedModelDelete" {
            let mut state = self.state.lock().unwrap();
            let model_id = input["modelId"].as_str().unwrap_or("");
            for model in &mut state.managed_models {
                if model["id"].as_str() == Some(model_id) {
                    model["phase"] = json!("not_installed");
                    model["downloadedBytes"] = json!(0);
                    model["resumable"] = json!(false);
                    model["error"] = Value::Null;
                }
            }
            return Ok(json!({
                "operationId": "op-delete",
                "reply": {
                    "receipt": {
                        "kind": "recorded",
                        "outcome": {
                            "kind": "returned",
                            "result": { "kind": "success", "value": { "ok": true } }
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
                if target.get("kind").and_then(Value::as_str) == Some("managed_local") {
                    state.target_managed_model_id = target
                        .get("modelId")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                } else {
                    state.target_managed_model_id = None;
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
fn managed_local_models_download_select_and_delete_confirm_fail_closed() {
    let state = Arc::new(Mutex::new(DictationHostState {
        storage_prefix: Some("managed-local:".into()),
        revision: 1,
        target_connection_id: "conn-ds".into(),
        target_protocol: "deepseek_tools_asr".into(),
        managed_models: vec![
            json!({
                "id": "whisper-base",
                "name": "Whisper Base",
                "summary": "Fast multilingual speech recognition",
                "languages": "Multilingual",
                "totalBytes": 147_964_211u64,
                "downloadedBytes": 0u64,
                "phase": "not_installed",
                "resumable": false,
                "error": null,
                "active": false,
                "audioDestination": "device_only"
            }),
            json!({
                "id": "sensevoice-small",
                "name": "SenseVoice Small",
                "summary": "Low-latency CJK and English",
                "languages": "Chinese · English · Japanese · Korean",
                "totalBytes": 239_656_120u64,
                "downloadedBytes": 120_000_000u64,
                "phase": "downloading",
                "resumable": false,
                "error": null,
                "active": false,
                "audioDestination": "device_only"
            }),
        ],
        ..Default::default()
    }));

    let mut app = dictation_settings_app(Arc::clone(&state));
    app.wait_for("text:Enable dictation").unwrap();
    app.press("role:switch[Enable dictation]").unwrap();
    app.wait_for("text:Local models").unwrap();
    app.wait_for("text:Whisper Base").unwrap();
    app.wait_for("text:SenseVoice Small").unwrap();

    // Download Whisper Base -> transitions to Installed with Use + Delete controls.
    app.press("role:button[Download Whisper Base]").unwrap();
    app.wait_for("role:button[Use Whisper Base]").unwrap();

    // Select Whisper Base -> destination becomes "On device" and row displays "In use".
    app.press("role:button[Use Whisper Base]").unwrap();
    app.wait_for("text:On device").unwrap();
    app.wait_for("text:In use").unwrap();
    assert_eq!(
        state.lock().unwrap().target_managed_model_id.as_deref(),
        Some("whisper-base")
    );

    // Delete active local model -> opens confirmation dialog first; cancelling preserves model.
    app.press("role:button[Delete Whisper Base]").unwrap();
    app.wait_for("text:Delete Whisper Base?").unwrap();
    app.press("role:button[Cancel]").unwrap();
    app.wait_for_gone(
        "text:Delete Whisper Base?",
        std::time::Duration::from_secs(3),
    )
    .unwrap();
    assert!(app.shows("In use"));

    // Confirming delete removes the model and fails closed with blocked warning banner.
    app.press("role:button[Delete Whisper Base]").unwrap();
    app.wait_for("text:Delete Whisper Base?").unwrap();
    app.press("role:button[Delete]").unwrap();
    app.wait_for("text:Download the selected local speech model before recording.")
        .unwrap();
    assert_eq!(
        state.lock().unwrap().target_managed_model_id.as_deref(),
        Some("whisper-base")
    );
}
