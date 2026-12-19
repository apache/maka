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
    revision: u64,
    allow_loopback: bool,
    target_connection_id: String,
    target_protocol: String,
    target_model: Option<String>,
    language: Option<String>,
    prompt: Option<String>,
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

    pub fn dictation_storage_prefix(&self) -> String {
        "test-dictation:".into()
    }

    pub fn dictation_microphones(&self) -> Vec<Value> {
        vec![json!({ "id": "built-in-mic", "name": "MacBook Pro Microphone" })]
    }

    pub fn legacy_dictation_key(&self) -> bool {
        false
    }

    pub fn query(&self, endpoint: String, method: String, _input: Value) -> Result<Value, String> {
        if endpoint == "settings" && method == "assistantPreferences" {
            let state = self.state.lock().unwrap();
            let loopback_ready = state.allow_loopback;
            let blocked_reason = if loopback_ready {
                Value::Null
            } else {
                Value::String("loopback_not_authorized".into())
            };
            let is_local = state.target_connection_id == "conn-local";
            let resolved = if is_local {
                json!({
                    "name": "Local Whisper",
                    "providerName": "localai",
                    "basis": { "connectionId": "conn-local", "revision": 1 },
                    "protocol": state.target_protocol,
                    "model": state.target_model,
                    "backendKind": "connection",
                    "executionSite": "settings_host",
                    "audioDestination": "host_loopback",
                    "recognitionMode": "batch",
                    "isLoopback": true,
                    "endpointHost": "127.0.0.1:8000",
                    "ready": loopback_ready,
                    "blockedReason": blocked_reason
                })
            } else {
                json!({
                    "name": "Official DeepSeek",
                    "providerName": "deepseek",
                    "basis": { "connectionId": "conn-ds", "revision": 1 },
                    "protocol": "deepseek_tools_asr",
                    "model": null,
                    "backendKind": "connection",
                    "executionSite": "settings_host",
                    "audioDestination": "remote_endpoint",
                    "recognitionMode": "batch",
                    "isLoopback": false,
                    "endpointHost": "api.deepseek.com",
                    "ready": true,
                    "blockedReason": null
                })
            };
            return Ok(json!({
                "revision": state.revision,
                "language": "auto",
                "resolvedLanguage": "en",
                "displayName": "Ada",
                "avatar": null,
                "workspaceInstructions": true,
                "compactionPrompt": "Summarize.",
                "defaultCompactionPrompt": "Summarize.",
                "memory": { "enabled": false, "agentReadEnabled": false },
                "defaultSandboxMode": "workspace-write",
                "shell": { "preference": "auto", "executable": "", "titles": true },
                "decisions": { "recommendTools": true, "recommendSkills": true, "computerRisk": false },
                "promptTemplates": [],
                "predictions": {
                    "enabled": true,
                    "ordinarySessionsOnly": false,
                    "liveSamplePercent": 100,
                    "catchUpSamplePercent": 50,
                    "prompt": null
                },
                "defaultPredictionPrompt": "Predict.",
                "imageGeneration": { "mode": "auto" },
                "imageGenerationChoices": [],
                "imageGenerationResolved": null,
                "storageLifecycle": {
                    "coldArchiveAfterDays": 14,
                    "archiveExplicitlyArchived": true,
                    "pruneStaleTracesAfterDays": 90
                },
                "remoteModelSharing": {
                    "enabled": false,
                    "allowCoLocated": true,
                    "shareExternalAgents": true
                },
                "dictation": {
                    "target": {
                        "kind": "connection",
                        "connectionId": state.target_connection_id,
                        "protocol": state.target_protocol,
                        "model": state.target_model
                    },
                    "allowLoopback": state.allow_loopback,
                    "language": state.language,
                    "prompt": state.prompt
                },
                "dictationChoices": [
                    {
                        "name": "Official DeepSeek",
                        "providerName": "deepseek",
                        "basis": { "connectionId": "conn-ds", "revision": 1 },
                        "supportedProtocols": ["deepseek_tools_asr"],
                        "defaultProtocol": "deepseek_tools_asr",
                        "defaultModel": null,
                        "backendKind": "connection",
                        "executionSite": "settings_host",
                        "audioDestination": "remote_endpoint",
                        "recognitionMode": "batch",
                        "isLoopback": false,
                        "endpointHost": "api.deepseek.com",
                        "hasCredential": true,
                        "apiKeyRequired": true,
                        "ready": true,
                        "blockedReason": null
                    },
                    {
                        "name": "Local Whisper",
                        "providerName": "localai",
                        "basis": { "connectionId": "conn-local", "revision": 1 },
                        "supportedProtocols": ["openai_audio_transcriptions"],
                        "defaultProtocol": "openai_audio_transcriptions",
                        "defaultModel": "whisper-1",
                        "backendKind": "connection",
                        "executionSite": "settings_host",
                        "audioDestination": "host_loopback",
                        "recognitionMode": "batch",
                        "isLoopback": true,
                        "endpointHost": "127.0.0.1:8000",
                        "hasCredential": false,
                        "apiKeyRequired": false,
                        "ready": loopback_ready,
                        "blockedReason": blocked_reason
                    }
                ],
                "dictationResolved": resolved
            }));
        }
        Ok(json!([]))
    }

    pub fn settings_mutation(
        &self,
        endpoint: String,
        method: String,
        input: Value,
    ) -> Result<Value, String> {
        if endpoint == "settings" && method == "updateAssistantPreferences" {
            let mut state = self.state.lock().unwrap();
            let value = &input["mutation"]["value"];
            state.allow_loopback = value
                .get("allowLoopback")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if let Some(target) = value.get("target") {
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
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    })
    .unwrap()
}

#[test]
fn unified_dictation_settings_page_progressive_disclosure_and_loopback_authorization() {
    let state = Arc::new(Mutex::new(DictationHostState {
        revision: 1,
        allow_loopback: false,
        target_connection_id: "conn-local".into(),
        target_protocol: "openai_audio_transcriptions".into(),
        target_model: Some("whisper-large-v3-turbo".into()),
        language: None,
        prompt: None,
    }));
    let mut app = dictation_settings_app(Arc::clone(&state));
    app.wait_for("text:Enable dictation").unwrap();

    // Dictation search items live under Dictation, no longer duplicated under General.
    assert!(app.shows("general-has-dictation:false"));
    let search_summary = app
        .screen()
        .texts()
        .into_iter()
        .find(|t| t.starts_with("dictation-search-ids:"))
        .expect("dictation search ids text");
    assert!(search_summary.contains("allow-loopback"));
    assert!(search_summary.contains("transcription-model"));

    // Progressive disclosure: service details stay hidden while dictation is off.
    assert!(!app.shows("Transcription service"));
    assert!(!app.shows("Allow local loopback endpoints"));

    // Enable dictation -> progressively reveals transcription service, destination badge, model, and loopback switch.
    app.press("role:switch[Enable dictation]").unwrap();
    app.wait_for("text:Transcription service").unwrap();
    app.wait_for("text:Host loopback · 127.0.0.1:8000").unwrap();
    assert!(app.shows("OpenAI Audio Transcriptions (/v1/audio/transcriptions)"));
    assert!(app.shows("Transcription model"));
    assert!(app.shows("Allow local loopback endpoints"));

    // Advanced hints start collapsed, then expand on click.
    assert!(!app.shows("Language hint"));
    app.press("text:Advanced").unwrap();
    app.wait_for("text:Language hint").unwrap();
    assert!(app.shows("Prompt hint"));

    // Explicitly authorize loopback endpoints -> commits DictationPolicy and clears the warning.
    assert!(
        app.screen()
            .texts()
            .iter()
            .any(|t| t.contains("This connection points to a local loopback endpoint."))
    );
    app.press("role:switch[Allow local loopback endpoints]")
        .unwrap();
    app.wait_for_gone(
        r#"text:This connection points to a local loopback endpoint. Enable "Allow local loopback endpoints" below to authorize it."#,
        std::time::Duration::from_secs(3),
    )
    .unwrap();
    assert!(state.lock().unwrap().allow_loopback);
    assert!(app.shows("Settings Host loopback · proxy bypassed"));

    // Sticky footer stays hidden until a text field becomes dirty.
    assert!(!app.shows("Discard changes"));

    // Editing Transcription model reveals the sticky SettingsFormFooter.
    app.type_text("label:Transcription model", "-custom")
        .unwrap();
    app.wait_for("text:Discard changes").unwrap();
    assert!(app.shows("Save"));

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

    // Pressing Save in the sticky footer commits the edited model and hides the footer.
    app.press("role:button[Save transcription settings]")
        .unwrap();
    app.wait_for_gone("text:Discard changes", std::time::Duration::from_secs(3))
        .unwrap();
    assert_eq!(
        state.lock().unwrap().target_model.as_deref(),
        Some("whisper-large-v3-turbo-custom")
    );
}
