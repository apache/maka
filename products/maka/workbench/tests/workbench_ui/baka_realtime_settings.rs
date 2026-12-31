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

use nsh_core::{
    Size,
    element::Instance,
    platform::{Environment, Idiom, Os},
    prelude::px,
};
use serde_json::{Value, json};

#[nsh_core::element::class]
struct BakaRealtimeSettingsHost {
    session: Value,
    extra_minicpm: bool,
    asr_installed: bool,
    cascade_supported: bool,
    started_calls: std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
}

#[nsh_core::element::class]
impl BakaRealtimeSettingsHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }

    #[getter]
    pub fn root_id(&self) -> String {
        "local".into()
    }

    pub fn dictation_storage_prefix(&self) -> String {
        "test-baka-realtime:".into()
    }

    pub fn realtime_cascade_supported(&self) -> bool {
        self.cascade_supported
    }

    pub fn realtime_tts_voices(&self) -> Vec<Value> {
        vec![
            json!({
                "id": "com.apple.voice.compact.en-US.Samantha",
                "name": "Samantha",
                "language": "en-US"
            }),
            json!({
                "id": "com.apple.voice.compact.zh-CN.Tingting",
                "name": "Tingting",
                "language": "zh-CN"
            }),
        ]
    }

    pub fn start_realtime(&self, input: Value) {
        self.started_calls.lock().unwrap().push(input);
    }

    pub fn stop_realtime(&self) {}

    pub fn next_realtime(&self) -> Value {
        json!({
            "phase": "idle",
            "level": 0.0,
            "latencyMs": null,
            "screen": false,
            "userText": true,
            "caption": "",
            "error": null
        })
    }

    pub fn query(&self, endpoint: String, method: String, input: Value) -> Value {
        if endpoint == "management" && method == "instances" {
            return json!({ "instances": [], "next": null });
        }
        if endpoint == "settings" && method == "models" {
            return json!({
                "kind": "ready",
                "revision": 1,
                "next": null,
                "defaultModel": null,
                "choices": [
                    {
                        "selection": { "connectionId": "openai-main", "modelId": "gpt-4.1" },
                        "label": "GPT-4.1",
                        "connectionName": "OpenAI",
                        "providerId": "openai"
                    },
                    {
                        "selection": { "connectionId": "anthropic-main", "modelId": "claude-sonnet-4" },
                        "label": "Claude Sonnet 4",
                        "connectionName": "Anthropic",
                        "providerId": "anthropic"
                    }
                ]
            });
        }
        if endpoint == "settings" && method == "voiceAssetsStatus" {
            let state = if self.asr_installed {
                "installed"
            } else {
                "not_installed"
            };
            let verified = self.asr_installed;
            let bytes = |expected: u64| if self.asr_installed { expected } else { 0 };
            return json!({
                "assetsDir": "/tmp/voice-assets",
                "totalDiskBytes": if self.asr_installed { 620_000_000u64 } else { 0u64 },
                "installedBytes": if self.asr_installed { 620_000_000u64 } else { 0u64 },
                "stagingBytes": 0u64,
                "ortRuntime": { "state": "not_installed", "ready": false, "source": "none" },
                "qwen3Acceleration": "metal",
                "assets": [
                    {
                        "id": "qwen3-asr-0.6b-config",
                        "kind": "asr_model",
                        "displayName": "Qwen3-ASR 0.6B Config",
                        "version": "v1",
                        "license": "Apache-2.0",
                        "expectedBytes": 2_255u64,
                        "installedBytes": bytes(2_255),
                        "downloadedBytes": bytes(2_255),
                        "state": state,
                        "verified": verified,
                        "error": null
                    },
                    {
                        "id": "qwen3-asr-0.6b-vocab",
                        "kind": "asr_model",
                        "displayName": "Qwen3-ASR 0.6B Vocab",
                        "version": "v1",
                        "license": "Apache-2.0",
                        "expectedBytes": 2_776_833u64,
                        "installedBytes": bytes(2_776_833),
                        "downloadedBytes": bytes(2_776_833),
                        "state": state,
                        "verified": verified,
                        "error": null
                    },
                    {
                        "id": "qwen3-asr-0.6b-merges",
                        "kind": "asr_model",
                        "displayName": "Qwen3-ASR 0.6B Merges",
                        "version": "v1",
                        "license": "Apache-2.0",
                        "expectedBytes": 1_671_853u64,
                        "installedBytes": bytes(1_671_853),
                        "downloadedBytes": bytes(1_671_853),
                        "state": state,
                        "verified": verified,
                        "error": null
                    },
                    {
                        "id": "qwen3-asr-0.6b-weights",
                        "kind": "asr_model",
                        "displayName": "Qwen3-ASR 0.6B Weights",
                        "version": "v1",
                        "license": "Apache-2.0",
                        "expectedBytes": 615_000_000u64,
                        "installedBytes": bytes(615_000_000),
                        "downloadedBytes": bytes(615_000_000),
                        "state": state,
                        "verified": verified,
                        "error": null
                    }
                ]
            });
        }
        assert_eq!(endpoint, "agent");
        if method == "realtimeConnections" {
            return match input["backend"].as_str().unwrap() {
                "minicpm" if self.extra_minicpm => json!([
                    {"connectionId":"local","name":"Local MiniCPM","baseUrl":"http://127.0.0.1:19095"},
                    {"connectionId":"v1-local","name":"Local Relay","baseUrl":"http://127.0.0.1:19095/v1"}
                ]),
                "minicpm" => json!([
                    {"connectionId":"local","name":"ModelBest","baseUrl":"http://127.0.0.1:19095"}
                ]),
                "openai_realtime" => json!([
                    {"connectionId":"gateway","name":"Omni Gateway","baseUrl":"http://127.0.0.1:8080/v1"}
                ]),
                _ => json!([]),
            };
        }
        if method == "bakaOutbox" {
            assert_eq!(input, json!({"limit":0}));
            return json!({"activeSessionId":self.session["id"]});
        }
        assert_eq!(method, "observe");
        assert_eq!(input["sessionId"], "baka");
        json!({"session":self.session})
    }

    pub fn control(&mut self, method: String, input: Value) -> Value {
        assert_eq!(method, "metadata");
        assert_eq!(input["sessionId"], "baka");
        assert_eq!(input["expectedRevision"], self.session["revision"]);
        assert_eq!(input["title"], self.session["title"]);
        assert_eq!(input["labels"], self.session["labels"]);
        assert_eq!(input["hostCapabilities"]["browser"], true);
        self.session["hostCapabilities"] = input["hostCapabilities"].clone();
        self.session["revision"] = json!(self.session["revision"].as_u64().unwrap() + 1);
        json!({"operationId":"op","reply":{"receipt":{"kind":"recorded","outcome":{
            "kind":"returned","result":{"kind":"success","value":{"kind":"committed","session":self.session}}
        }}}})
    }

    pub fn resolve_realtime_endpoint(&self, input: Value) -> Result<String, String> {
        let base_url = input["baseUrl"].as_str().unwrap_or("");
        let backend: maka_agent_facts::duplex::RealtimeProtocol =
            serde_json::from_value(input["backend"].clone()).map_err(|e| e.to_string())?;
        let model = input["model"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| backend.default_model());
        let screen = input["screen"].as_bool().unwrap_or(false);
        let endpoint = input["endpoint"].as_str();
        maka_agent_facts::duplex::resolve_realtime_endpoint(
            base_url, backend, model, screen, endpoint,
        )
    }

    pub fn realtime_capabilities(&self) -> Value {
        json!({
            "minicpm": { "vision": true, "tools": true, "userText": true, "defaultModel":"MiniCPM-o-5.5" },
            "openai_live": { "vision": false, "tools": false, "userText": false, "defaultModel":"gpt-live-1.2" },
            "openai_realtime": { "vision": false, "tools": true, "userText": true, "defaultModel":"gpt-realtime" },
            "gemini_live": { "vision": true, "tools": true, "userText": false, "defaultModel":"gemini-live-duplex-1" },
        })
    }
}

fn baka_realtime_settings_app() -> nsh_testing::Headless {
    baka_realtime_settings_app_with(false)
}

fn baka_realtime_settings_app_with(extra_minicpm: bool) -> nsh_testing::Headless {
    baka_realtime_settings_app_cascade(extra_minicpm, true).0
}

fn baka_realtime_settings_app_cascade(
    extra_minicpm: bool,
    asr_installed: bool,
) -> (
    nsh_testing::Headless,
    std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
) {
    baka_realtime_settings_app_custom(extra_minicpm, asr_installed, Os::MacOs, true, None)
}

fn baka_realtime_settings_app_custom(
    extra_minicpm: bool,
    asr_installed: bool,
    os: Os,
    cascade_supported: bool,
    stored_prefs: Option<String>,
) -> (
    nsh_testing::Headless,
    std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
) {
    let started_calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let started_for_host = std::sync::Arc::clone(&started_calls);
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", move || {
        Instance::new(BakaRealtimeSettingsHost {
            extra_minicpm,
            asr_installed,
            cascade_supported,
            started_calls: std::sync::Arc::clone(&started_for_host),
            session: json!({
                "id":"baka","kind":"agent","title":"Baka","labels":["work"],"revision":4,
                "backend":{"kind":"executor","selection":{"executor":"external","settings":{"runtime":"codex"}}},
                "permissions":{"access":"danger_full_access","requestPermissions":true},
                "hostCapabilities":{"desktop":false,"browser":true}
            }),
        })
    });
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/baka-realtime-settings.tsx")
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
    let config = nsh_engine::EngineConfig {
        viewport: Size::new(px(720.0), px(720.0)),
        environment: Environment {
            os,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    };
    if let Some(raw) = stored_prefs {
        let mut params = serde_json::Map::new();
        params.insert("storedPrefs".into(), json!(raw));
        config.host.set_params(params);
    }
    (nsh_testing::Headless::start(config).unwrap(), started_calls)
}

#[test]
fn quick_typing_shortcut_records_blocks_conflicts_clears_and_resets() {
    let mut app = baka_realtime_settings_app();
    app.wait_for("text:Quick typing").unwrap();
    app.wait_for("text:typing:mod+alt+shift+b").unwrap();
    assert!(!app.shows("Reset to default"));

    // Record Hold to talk (F6) and Toggle live call (Cmd+Shift+C) first.
    app.press("role:button[Record shortcut] >> nth=2").unwrap();
    app.press_key("f6").unwrap();
    app.wait_for("text:hold:f6").unwrap();

    app.press("role:button[Record shortcut] >> nth=3").unwrap();
    app.press_key("cmd+shift+c").unwrap();
    app.wait_for("text:call:cmd+shift+c").unwrap();

    // Quick typing cannot steal Quick launcher, Hold to talk, or Toggle live call.
    app.press("role:button[Record shortcut] >> nth=0").unwrap();
    app.press_key("alt+space").unwrap();
    app.wait_for("text:Used by Quick launcher").unwrap();
    assert!(app.shows("typing:mod+alt+shift+b"));

    app.press("role:button[Record shortcut] >> nth=0").unwrap();
    app.press_key("f6").unwrap();
    app.wait_for("text:Used by Hold to talk").unwrap();
    assert!(app.shows("typing:mod+alt+shift+b"));

    app.press("role:button[Record shortcut] >> nth=0").unwrap();
    app.press_key("cmd+shift+c").unwrap();
    app.wait_for("text:Used by Toggle live call").unwrap();
    assert!(app.shows("typing:mod+alt+shift+b"));

    // Record a custom Quick typing shortcut: Reset to default appears immediately.
    app.press("role:button[Record shortcut] >> nth=0").unwrap();
    app.press_key("cmd+shift+k").unwrap();
    app.wait_for("text:typing:cmd+shift+k").unwrap();
    app.wait_for("role:button[Reset to default]").unwrap();

    // Toggle live call and Quick launcher cannot steal the customized Quick typing shortcut.
    app.press("role:button[Record shortcut] >> nth=3").unwrap();
    app.press_key("cmd+shift+k").unwrap();
    app.wait_for("text:Used by Quick typing").unwrap();
    assert!(app.shows("call:cmd+shift+c"));

    app.press("role:button[Record shortcut] >> nth=1").unwrap();
    app.press_key("cmd+shift+k").unwrap();
    app.wait_for("text:Used by Quick typing").unwrap();
    assert!(app.shows("launcher:alt+space"));

    // Clear Quick typing; Toggle live call can now take Cmd+Alt+Shift+B.
    app.press("role:button[Remove shortcut] >> nth=0").unwrap();
    app.wait_for("text:typing:none").unwrap();

    app.press("role:button[Record shortcut] >> nth=3").unwrap();
    app.press_key("cmd+alt+shift+b").unwrap();
    app.wait_for("text:call:cmd+alt+shift+b").unwrap();

    // Resetting Quick typing back to default is blocked while Toggle live call holds it.
    app.press("role:button[Reset to default]").unwrap();
    app.wait_for("text:Used by Toggle live call").unwrap();
    assert!(app.shows("typing:none"));

    // Remove Toggle live call, then Reset to default restores mod+alt+shift+b.
    app.press("role:button[Remove shortcut] >> nth=1").unwrap();
    app.wait_for("text:call:none").unwrap();
    app.press("role:button[Reset to default]").unwrap();
    app.wait_for("text:typing:mod+alt+shift+b").unwrap();
    assert_eq!(
        app.screen().matches("role:button[Reset to default]"),
        Ok(false)
    );
}

#[test]
fn recording_intercepts_registered_global_hotkeys_and_restores_dispatch_after_exit() {
    let mut app = baka_realtime_settings_app();
    app.wait_for("text:Quick typing").unwrap();
    app.wait_for("text:fired:call=0,launcher=0,typing=0")
        .unwrap();

    // Bind Toggle live call to Cmd+Shift+C (registered in global shortcut coordinator).
    app.press("role:button[Record shortcut] >> nth=3").unwrap();
    app.press_key("cmd+shift+c").unwrap();
    app.wait_for("text:call:cmd+shift+c").unwrap();

    // Start recording Quick typing, then fire the native global hotkey for Toggle live call.
    // Must not hang up / toggle the live call; must surface conflict and exit recording.
    app.press("role:button[Record shortcut] >> nth=0").unwrap();
    app.send_host_event("fixture.fireGlobal", json!({ "shortcut": "cmd+shift+c" }))
        .unwrap();
    app.wait_for("text:Used by Toggle live call").unwrap();
    assert!(app.shows("fired:call=0,launcher=0,typing=0"));
    assert!(app.shows("typing:mod+alt+shift+b"));

    // Once recording has exited, the same global hotkey resumes normal execution.
    app.send_host_event("fixture.fireGlobal", json!({ "shortcut": "cmd+shift+c" }))
        .unwrap();
    app.wait_for("text:fired:call=1,launcher=0,typing=0")
        .unwrap();

    // While recording Quick typing, firing the launcher global hotkey shows conflict without opening launcher.
    app.press("role:button[Record shortcut] >> nth=0").unwrap();
    app.send_host_event("fixture.fireGlobal", json!({ "shortcut": "alt+space" }))
        .unwrap();
    app.wait_for("text:Used by Quick launcher").unwrap();
    assert!(app.shows("fired:call=1,launcher=0,typing=0"));

    // While recording Toggle live call, firing the quick typing global hotkey shows conflict without triggering quick typing.
    app.press("role:button[Record shortcut] >> nth=3").unwrap();
    app.send_host_event(
        "fixture.fireGlobal",
        json!({ "shortcut": "mod+alt+shift+b" }),
    )
    .unwrap();
    app.wait_for("text:Used by Quick typing").unwrap();
    assert!(app.shows("fired:call=1,launcher=0,typing=0"));

    // After recording exits, both launcher and quick typing global hotkeys fire normally.
    app.send_host_event("fixture.fireGlobal", json!({ "shortcut": "alt+space" }))
        .unwrap();
    app.send_host_event(
        "fixture.fireGlobal",
        json!({ "shortcut": "mod+alt+shift+b" }),
    )
    .unwrap();
    app.wait_for("text:fired:call=1,launcher=1,typing=1")
        .unwrap();
}

#[test]
fn desktop_control_uses_baka_metadata_even_with_an_external_backend() {
    let mut app = baka_realtime_settings_app();
    app.wait_for("text:Quick typing").unwrap();
    app.press("text:Live interaction").unwrap();
    let screen = "role:switch[Allow screen access during live calls]";
    let desktop = "role:switch[Allow desktop control during live calls]";
    app.wait_for("text:Turn on screen access first.").unwrap();
    assert!(app.screen().accessibility_state(desktop).unwrap().disabled);
    app.press(screen).unwrap();
    app.wait_for("text:Press Esc to interrupt an action.")
        .unwrap();
    assert!(!app.screen().accessibility_state(desktop).unwrap().disabled);
    app.press(desktop).unwrap();
    app.settle();
    assert_eq!(
        app.screen().accessibility_state(desktop).unwrap().checked,
        Some(nsh_core::Checked::True)
    );
    app.press(screen).unwrap();
    app.wait_for("text:Turn on screen access first.").unwrap();
    let disabled = app.screen().accessibility_state(desktop).unwrap();
    assert!(disabled.disabled);
    assert_eq!(disabled.checked, Some(nsh_core::Checked::True));
    app.press(screen).unwrap();
    app.wait_for("text:Press Esc to interrupt an action.")
        .unwrap();
    app.settle();
    app.press(desktop).unwrap();
    app.settle();
    assert_eq!(
        app.screen().accessibility_state(desktop).unwrap().checked,
        Some(nsh_core::Checked::False)
    );
}

#[test]
fn protocol_selection_lists_connections_without_probing() {
    let mut app = baka_realtime_settings_app();
    app.wait_for("text:Quick typing").unwrap();
    app.press("text:Live interaction").unwrap();
    app.wait_for("text:ModelBest").unwrap();
    app.press("text:MiniCPM-o").unwrap();
    app.wait_for("text:gpt-realtime · OpenAI Realtime-compatible servers")
        .unwrap();
    app.press("text:OpenAI Realtime").unwrap();
    app.wait_for("text:Omni Gateway").unwrap();
    app.wait_for("text:Not tested").unwrap();
    app.wait_for_gone("text:Gemini Live", std::time::Duration::from_secs(2))
        .unwrap();
    app.press("text:OpenAI Realtime").unwrap();
    app.press("text:Gemini Live").unwrap();
    app.wait_for("text:No matching connections.").unwrap();
    app.press("text:Add a connection").unwrap();
    app.wait_for("text:connections opened:new:gemini_live")
        .unwrap();
}

#[test]
fn endpoint_preview_override_and_model_id_stay_editable_across_paths() {
    let mut app = baka_realtime_settings_app_with(true);
    app.wait_for("text:Quick typing").unwrap();
    app.press("text:Live interaction").unwrap();
    app.wait_for("text:Choose a model connection").unwrap();

    // Select local root MiniCPM connection -> resolves to /backend, and Model ID remains editable.
    app.press("text:Choose a model connection").unwrap();
    app.wait_for("text:Local MiniCPM").unwrap();
    app.press("text:Local MiniCPM").unwrap();
    app.wait_for("text:ws://127.0.0.1:19095/backend").unwrap();
    app.wait_for("label:Model ID").unwrap();
    assert!(
        !app.screen()
            .accessibility_state("label:Model ID")
            .unwrap()
            .disabled
    );
    app.type_text("label:Model ID", "custom-model").unwrap();

    // Switch to /v1 relay connection -> auto-derives /v1/realtime with model & mode query.
    app.press("text:Local MiniCPM >> nth=0").unwrap();
    app.wait_for("text:Local Relay").unwrap();
    app.press("text:Local Relay").unwrap();
    app.wait_for("text:ws://127.0.0.1:19095/v1/realtime?model=custom-model&mode=audio")
        .unwrap();

    // Override endpoint to /backend -> switches resolved WebSocket URL immediately.
    app.type_text("label:Realtime endpoint", "/backend")
        .unwrap();
    app.wait_for("text:ws://127.0.0.1:19095/backend").unwrap();
    assert!(
        !app.screen()
            .accessibility_state("label:Model ID")
            .unwrap()
            .disabled
    );

    // Override endpoint to /v1/realtime?mode=omni -> fills missing model without clobbering mode.
    app.clear("label:Realtime endpoint").unwrap();
    app.type_text("label:Realtime endpoint", "/v1/realtime?mode=omni")
        .unwrap();
    app.wait_for("text:ws://127.0.0.1:19095/v1/realtime?mode=omni&model=custom-model")
        .unwrap();

    // Invalid override disables testing and surfaces an inline status error.
    app.clear("label:Realtime endpoint").unwrap();
    app.type_text("label:Realtime endpoint", "ftp://invalid.local/ws")
        .unwrap();
    app.wait_for("text:Expected an HTTP, HTTPS, WS, or WSS realtime endpoint")
        .unwrap();
    assert!(
        app.screen()
            .accessibility_state("role:button[Test connection and microphone]")
            .unwrap()
            .disabled
    );

    // Manage connections passes protocol intent and auto-selects newly saved connection.
    app.clear("label:Realtime endpoint").unwrap();
    app.press("text:Manage connections").unwrap();
    app.wait_for("text:connections opened:list:minicpm")
        .unwrap();
    app.send_host_event(
        "fixture.completeConnection",
        json!({ "connectionId": "local" }),
    )
    .unwrap();
    app.wait_for("text:ws://127.0.0.1:19095/backend").unwrap();
}

#[nsh_core::element::class]
struct ConnectionsUxHost {
    discover_calls: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    connections: std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
    next_id: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

#[nsh_core::element::class]
impl ConnectionsUxHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }

    #[getter]
    pub fn root_id(&self) -> String {
        "local".into()
    }

    pub fn refresh_directory(&self) {}

    pub fn list_roots(&self) -> Vec<maka_workbench::bindings::RootInfo> {
        Vec::new()
    }

    pub fn pending_settings(&self) -> Vec<Value> {
        Vec::new()
    }

    pub fn dictation_storage_prefix(&self) -> String {
        "test-conn-ux:".into()
    }

    pub fn query(&self, endpoint: String, method: String, input: Value) -> Value {
        if endpoint == "settings" && method == "connections" {
            let rows = self.connections.lock().unwrap().clone();
            return json!({
                "kind": "ready",
                "revision": 1,
                "defaultTarget": null,
                "connections": rows,
                "next": null
            });
        }
        if endpoint == "settings" && method == "providers" {
            return json!({
                "providers": [
                    {
                        "customEndpoint": false,
                        "identity": { "scope": "profile", "packageId": "maka.providers", "entryId": "maka.providers", "name": "google" },
                        "label": "Google Gemini",
                        "authentication": [{ "label": "API key", "interactive": false }],
                        "realtime": ["gemini_live"]
                    },
                    {
                        "customEndpoint": false,
                        "identity": { "scope": "profile", "packageId": "maka.providers", "entryId": "maka.providers", "name": "modelbest" },
                        "label": "ModelBest / MiniCPM-o",
                        "authentication": [{ "label": "API key", "interactive": false }],
                        "realtime": ["minicpm"]
                    },
                    {
                        "customEndpoint": true,
                        "identity": { "scope": "profile", "packageId": "maka.providers", "entryId": "maka.providers", "name": "openai-compatible" },
                        "label": "Chat Completions",
                        "authentication": [{ "label": "API key", "interactive": false }],
                        "realtime": ["openai_realtime", "minicpm"]
                    },
                    {
                        "customEndpoint": false,
                        "identity": { "scope": "profile", "packageId": "maka.providers", "entryId": "maka.providers", "name": "openai" },
                        "label": "OpenAI",
                        "authentication": [{ "label": "API key", "interactive": false }],
                        "realtime": ["openai_live", "openai_realtime"]
                    }
                ],
                "next": null
            });
        }
        if endpoint == "authentication" && method == "provider" {
            let name = input["name"].as_str().unwrap_or("openai");
            let is_compat = name == "openai-compatible";
            let is_modelbest = name == "modelbest";
            return json!({
                "identity": input,
                "descriptor": {
                    "label": if is_modelbest { "ModelBest / MiniCPM-o" } else if is_compat { "Chat Completions" } else { "OpenAI" },
                    "customEndpoint": is_compat,
                    "anonymous": true,
                    "discovery": !is_modelbest,
                    "authentication": [{ "id": "api-key", "label": "API key", "interactive": false }],
                    "configurationSchema": {
                        "type": "object",
                        "properties": { "baseUrl": { "type": "string" } }
                    },
                    "configurationDefaults": {
                        "baseUrl": if is_modelbest { "https://api.modelbest.ai/v1" } else if is_compat { "" } else { "https://api.openai.com/v1" }
                    }
                }
            });
        }
        if endpoint == "settings" && method == "connection" {
            let id = input["connectionId"].as_str().unwrap_or("c1");
            let rows = self.connections.lock().unwrap();
            let row = rows
                .iter()
                .find(|r| r["basis"]["connectionId"] == id)
                .cloned()
                .unwrap();
            return json!({
                "kind": "ready",
                "name": row["name"],
                "enabled": true,
                "target": {
                    "connectionId": id,
                    "revision": 1,
                    "slug": row["slug"],
                    "provider": row["provider"],
                    "configuration": row["configuration"]
                },
                "editing": {
                    "enabledModelIds": [],
                    "discoveredModelIds": [],
                    "modelOverrides": {},
                    "requestBodyOverlay": null
                }
            });
        }
        if endpoint == "settings" && method == "credentialStatus" {
            return json!({ "kind": "status", "status": { "configured": false, "basis": null } });
        }
        if endpoint == "settings" && method == "pendingOperations" {
            return json!({ "operations": [] });
        }
        if endpoint == "settings" && method == "voiceAssetsStatus" {
            return json!({ "assets": [] });
        }
        json!({})
    }

    pub fn settings_mutation(
        &self,
        endpoint: String,
        method: String,
        input: Value,
        _secret: Option<String>,
    ) -> Result<Value, String> {
        let wrap = |op: &str, value: Value| {
            json!({
                "operationId": op,
                "reply": {
                    "receipt": {
                        "kind": "recorded",
                        "outcome": {
                            "kind": "returned",
                            "result": { "kind": "success", "value": value }
                        }
                    }
                }
            })
        };
        if endpoint == "settings" && method == "create" {
            let n = self
                .next_id
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                + 1;
            let id = format!("conn-{n}");
            let conn = &input["connection"];
            let is_modelbest = conn["provider"]["name"] == "modelbest";
            self.connections.lock().unwrap().push(json!({
                "editable": true,
                "basis": { "connectionId": id, "revision": 1 },
                "slug": conn["slug"],
                "name": conn["name"],
                "provider": conn["provider"],
                "enabled": true,
                "enabledModelCount": 0,
                "usageLimits": false,
                "discovery": !is_modelbest,
                "configuration": conn["configuration"]
            }));
            return Ok(wrap(
                "op-create",
                json!({
                    "kind": "committed",
                    "connection": { "connectionId": id, "revision": 1 }
                }),
            ));
        }
        if endpoint == "setup" && method == "discoverModels" {
            let provider = input["provider"]["name"].as_str().unwrap_or("").to_owned();
            self.discover_calls.lock().unwrap().push(provider);
            return Ok(wrap("op-discover", json!({ "kind": "empty" })));
        }
        Ok(wrap("op-fail", json!({ "kind": "failed" })))
    }
}

#[test]
fn connections_provider_filter_modelbest_base_url_and_calm_empty_discovery() {
    let discover_calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let connections = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let next_id = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixture = manifest_dir
        .join("tests/fixtures/realtime-connection-ux.tsx")
        .canonicalize()
        .unwrap();
    let mut registry = maka_workbench::bindings::ui_registry();
    let d_clone = discover_calls.clone();
    let c_clone = connections.clone();
    let n_clone = next_id.clone();
    registry.value("host", move || {
        Instance::new(ConnectionsUxHost {
            discover_calls: d_clone.clone(),
            connections: c_clone.clone(),
            next_id: n_clone.clone(),
        })
    });
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: fixture,
        minify: false,
        ui_sets: sets
            .iter()
            .flat_map(nsh_core::element::Registry::sets)
            .map(Into::into)
            .collect(),
        asset_root_from: Some(manifest_dir.join("../../..")),
        ..Default::default()
    })
    .unwrap();
    let config = nsh_engine::EngineConfig {
        viewport: Size::new(px(720.0), px(720.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    };
    let mut app = nsh_testing::Headless::start(config).unwrap();

    // 1. ProviderPicker prioritizes providers compatible with MiniCPM-o and hides incompatible ones until Show all.
    app.wait_for("text:Compatible with MiniCPM-o").unwrap();
    app.wait_for("text:ModelBest / MiniCPM-o").unwrap();
    app.wait_for("text:OpenAI Chat Completions").unwrap();
    assert!(!app.shows("Google Gemini"));

    // 2. Selecting ModelBest shows Base URL directly in main form, saves without API key, skips discovery & hides "No models added yet.".
    app.press("text:ModelBest / MiniCPM-o").unwrap();
    app.wait_for("label:Base URL").unwrap();
    app.clear("label:Base URL").unwrap();
    app.type_text("label:Base URL", "http://127.0.0.1:19095")
        .unwrap();
    app.press("role:button[Save connection]").unwrap();
    app.wait_for("text:saved:conn-1:new=true:provider=modelbest")
        .unwrap();
    assert!(discover_calls.lock().unwrap().is_empty());
    assert!(!app.shows("No models added yet."));
    assert!(!app.shows("Could not fetch models"));

    // 3. OpenAI-compatible saves without API key, triggers discovery, and shows calm non-warning empty note on SetupResult::Empty.
    app.send_host_event("fixture.newConnection", json!({}))
        .unwrap();
    app.wait_for("text:Compatible with MiniCPM-o").unwrap();
    app.press("text:OpenAI Chat Completions").unwrap();
    app.wait_for("label:Base URL").unwrap();
    assert!(!app.shows("/v1/realtime"));
    app.type_text("label:Base URL", "http://100.64.0.2:19095/v1")
        .unwrap();
    app.press("role:button[Save connection]").unwrap();
    app.wait_for("text:saved:conn-2:new=true:provider=openai-compatible")
        .unwrap();
    app.wait_for(
        "text:No models were discovered from this endpoint. You can add a model manually.",
    )
    .unwrap();
    assert_eq!(
        discover_calls.lock().unwrap().as_slice(),
        ["openai-compatible"]
    );

    // 4. Show all providers reveals incompatible providers, and standard OpenAI form has no realtime preview.
    app.send_host_event("fixture.newConnection", json!({}))
        .unwrap();
    app.wait_for("text:Show all providers").unwrap();
    app.press("text:Show all providers").unwrap();
    app.wait_for("text:Google Gemini").unwrap();
    app.wait_for("text:OpenAI").unwrap();
    app.press("text:OpenAI").unwrap();
    app.wait_for("label:API key").unwrap();
    assert!(!app.shows("/v1/realtime"));
    assert!(!app.shows("Realtime endpoint"));
}

#[nsh_core::element::class]
struct RealtimeModelSettingsE2eHost {
    connections: std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
    next_id: std::sync::Arc<std::sync::atomic::AtomicU64>,
    revision: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

#[nsh_core::element::class]
impl RealtimeModelSettingsE2eHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }

    #[getter]
    pub fn root_id(&self) -> String {
        "local-e2e".into()
    }

    pub fn refresh_directory(&self) {}

    pub fn list_roots(&self) -> Vec<maka_workbench::bindings::RootInfo> {
        Vec::new()
    }

    pub fn pending_settings(&self) -> Vec<Value> {
        Vec::new()
    }

    pub fn dictation_storage_prefix(&self) -> String {
        "test-realtime-e2e:".into()
    }

    pub fn resolve_realtime_endpoint(&self, input: Value) -> Result<String, String> {
        let base_url = input["baseUrl"].as_str().unwrap_or("");
        let backend: maka_agent_facts::duplex::RealtimeProtocol =
            serde_json::from_value(input["backend"].clone()).map_err(|e| e.to_string())?;
        let model = input["model"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| backend.default_model());
        let screen = input["screen"].as_bool().unwrap_or(false);
        let endpoint = input["endpoint"].as_str();
        maka_agent_facts::duplex::resolve_realtime_endpoint(
            base_url, backend, model, screen, endpoint,
        )
    }

    pub fn realtime_cascade_supported(&self) -> bool {
        true
    }

    pub fn realtime_tts_voices(&self) -> Vec<Value> {
        vec![json!({
            "id": "com.apple.voice.compact.zh-CN.Tingting",
            "name": "Tingting",
            "language": "zh-CN"
        })]
    }

    pub fn realtime_capabilities(&self) -> Value {
        json!({
            "openai_live": { "vision": true, "tools": true, "userText": false, "defaultModel": "gpt-live-1.2" },
            "openai_realtime": { "vision": false, "tools": true, "userText": true, "defaultModel": "gpt-realtime" },
            "gemini_live": { "vision": true, "tools": true, "userText": false, "defaultModel": "gemini-live-duplex-1" },
            "minicpm": { "vision": true, "tools": false, "userText": true, "defaultModel": "MiniCPM-o-5.5" }
        })
    }

    pub fn query(&self, endpoint: String, method: String, input: Value) -> Value {
        if endpoint == "agent" && method == "realtimeConnections" {
            let backend = input["backend"].as_str().unwrap_or("");
            let rows = self.connections.lock().unwrap();
            let matched: Vec<Value> = rows
                .iter()
                .filter(|r| {
                    let name = r["provider"]["name"].as_str().unwrap_or("");
                    match backend {
                        "minicpm" => name == "modelbest" || name == "openai-compatible",
                        "gemini_live" => name == "google",
                        _ => false,
                    }
                })
                .map(|r| {
                    json!({
                        "connectionId": r["basis"]["connectionId"],
                        "name": r["name"],
                        "baseUrl": r["configuration"]["baseUrl"]
                    })
                })
                .collect();
            return json!(matched);
        }
        if endpoint == "agent" && method == "bakaOutbox" {
            return json!({ "activeSessionId": "baka" });
        }
        if endpoint == "agent" && method == "observe" {
            return json!({
                "session": {
                    "id": "baka", "kind": "agent", "title": "Baka", "labels": ["work"], "revision": 4,
                    "backend": { "kind": "executor", "selection": { "executor": "external", "settings": { "runtime": "codex" } } },
                    "permissions": { "access": "danger_full_access", "requestPermissions": true },
                    "hostCapabilities": { "desktop": false, "browser": true }
                }
            });
        }
        if endpoint == "settings" && method == "connections" {
            let rows = self.connections.lock().unwrap().clone();
            let rev = self.revision.load(std::sync::atomic::Ordering::SeqCst);
            return json!({
                "kind": "ready",
                "revision": rev,
                "defaultTarget": null,
                "connections": rows,
                "next": null
            });
        }
        if endpoint == "settings" && method == "providers" {
            return json!({
                "providers": [
                    {
                        "customEndpoint": false,
                        "identity": { "scope": "profile", "packageId": "maka.providers", "entryId": "maka.providers", "name": "google" },
                        "label": "Google Gemini",
                        "authentication": [{ "label": "API key", "interactive": false }],
                        "realtime": ["gemini_live"]
                    },
                    {
                        "customEndpoint": false,
                        "identity": { "scope": "profile", "packageId": "maka.providers", "entryId": "maka.providers", "name": "modelbest" },
                        "label": "ModelBest / MiniCPM-o",
                        "authentication": [{ "label": "API key", "interactive": false }],
                        "realtime": ["minicpm"]
                    },
                    {
                        "customEndpoint": true,
                        "identity": { "scope": "profile", "packageId": "maka.providers", "entryId": "maka.providers", "name": "openai-compatible" },
                        "label": "Chat Completions",
                        "authentication": [{ "label": "API key", "interactive": false }],
                        "realtime": ["openai_realtime", "minicpm"]
                    }
                ],
                "next": null
            });
        }
        if endpoint == "authentication" && method == "provider" {
            let name = input["name"].as_str().unwrap_or("modelbest");
            let is_compat = name == "openai-compatible";
            let is_modelbest = name == "modelbest";
            return json!({
                "identity": input,
                "descriptor": {
                    "label": if is_modelbest { "ModelBest / MiniCPM-o" } else if is_compat { "Chat Completions" } else { "Google Gemini" },
                    "customEndpoint": is_compat,
                    "anonymous": true,
                    "discovery": !is_modelbest,
                    "authentication": [{ "id": "api-key", "label": "API key", "interactive": false }],
                    "configurationSchema": {
                        "type": "object",
                        "properties": { "baseUrl": { "type": "string" } }
                    },
                    "configurationDefaults": {
                        "baseUrl": if is_modelbest { "https://api.modelbest.ai/v1" } else if is_compat { "" } else { "https://generativelanguage.googleapis.com/v1beta" }
                    }
                }
            });
        }
        if endpoint == "settings" && method == "connection" {
            let id = input["connectionId"].as_str().unwrap_or("");
            let rows = self.connections.lock().unwrap();
            let row = rows
                .iter()
                .find(|r| r["basis"]["connectionId"] == id)
                .cloned()
                .unwrap();
            return json!({
                "kind": "ready",
                "name": row["name"],
                "enabled": row["enabled"],
                "target": {
                    "connectionId": id,
                    "revision": row["basis"]["revision"],
                    "slug": row["slug"],
                    "provider": row["provider"],
                    "configuration": row["configuration"]
                },
                "editing": {
                    "enabledModelIds": [],
                    "discoveredModelIds": [],
                    "modelOverrides": {},
                    "requestBodyOverlay": null
                }
            });
        }
        if endpoint == "settings" && method == "credentialStatus" {
            return json!({ "kind": "status", "status": { "configured": false, "basis": null } });
        }
        if endpoint == "settings" && method == "voiceAssetsStatus" {
            return json!({ "assets": [] });
        }
        if endpoint == "settings" && method == "externalRuntimes" {
            return json!({ "runtimes": [] });
        }
        if endpoint == "settings" && method == "modelShares" {
            return json!({ "sources": [], "sharedByMe": [] });
        }
        if endpoint == "settings" && (method == "preferences" || method == "assistantPreferences") {
            return json!({
                "revision": 1,
                "preferences": {},
                "imageGeneration": { "mode": "auto" },
                "imageGenerationChoices": [],
                "imageGenerationResolved": null
            });
        }
        if endpoint == "management" && method == "read" {
            return json!({
                "source": {
                    "reference": { "id": "local", "revision": 1 },
                    "document": { "instances": {} }
                },
                "instances": []
            });
        }
        if endpoint == "settings" && method == "models" {
            let rows = self.connections.lock().unwrap();
            let mut choices = Vec::new();
            for row in rows.iter() {
                let conn_id = row["basis"]["connectionId"].as_str().unwrap_or("");
                let conn_name = row["name"].as_str().unwrap_or("Connection");
                let provider_name = row["provider"]["name"].as_str().unwrap_or("openai");
                choices.push(json!({
                    "selection": { "connectionId": conn_id, "modelId": "model-alpha" },
                    "label": "Model Alpha",
                    "connectionName": conn_name,
                    "providerId": provider_name
                }));
                choices.push(json!({
                    "selection": { "connectionId": conn_id, "modelId": "model-beta" },
                    "label": "Model Beta",
                    "connectionName": conn_name,
                    "providerId": provider_name
                }));
            }
            return json!({
                "kind": "ready",
                "revision": self.revision.load(std::sync::atomic::Ordering::SeqCst),
                "defaultModel": null,
                "choices": choices,
                "next": null
            });
        }
        json!({})
    }

    pub fn settings_mutation(
        &self,
        endpoint: String,
        method: String,
        input: Value,
        _secret: Option<String>,
    ) -> Result<Value, String> {
        let wrap = |op: &str, value: Value| {
            json!({
                "operationId": op,
                "reply": {
                    "receipt": {
                        "kind": "recorded",
                        "outcome": {
                            "kind": "returned",
                            "result": { "kind": "success", "value": value }
                        }
                    }
                }
            })
        };
        if endpoint == "settings" && method == "create" {
            let n = self
                .next_id
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                + 1;
            let rev = self
                .revision
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                + 1;
            let id = format!("conn-{n}");
            let conn = &input["connection"];
            let is_modelbest = conn["provider"]["name"] == "modelbest";
            self.connections.lock().unwrap().push(json!({
                "editable": true,
                "basis": { "connectionId": id, "revision": rev },
                "slug": conn["slug"],
                "name": conn["name"],
                "provider": conn["provider"],
                "enabled": true,
                "enabledModelCount": 0,
                "usageLimits": false,
                "discovery": !is_modelbest,
                "configuration": conn["configuration"]
            }));
            return Ok(wrap(
                "op-create",
                json!({
                    "kind": "committed",
                    "connection": { "connectionId": id, "revision": rev }
                }),
            ));
        }
        if endpoint == "settings" && method == "update" {
            let expected_id = input["expected"]["connectionId"].as_str().unwrap_or("");
            let rev = self
                .revision
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                + 1;
            let mut rows = self.connections.lock().unwrap();
            if let Some(row) = rows
                .iter_mut()
                .find(|r| r["basis"]["connectionId"] == expected_id)
            {
                if let Some(name) = input["changes"]["name"].as_str() {
                    row["name"] = json!(name);
                }
                if let Some(cfg) = input["changes"].get("configuration") {
                    row["configuration"] = cfg.clone();
                }
                row["basis"]["revision"] = json!(rev);
            }
            return Ok(wrap(
                "op-update",
                json!({
                    "kind": "committed",
                    "connection": { "connectionId": expected_id, "revision": rev }
                }),
            ));
        }
        if endpoint == "setup" && method == "discoverModels" {
            return Ok(wrap("op-discover", json!({ "kind": "empty" })));
        }
        Ok(wrap("op-fail", json!({ "kind": "failed" })))
    }
}

#[test]
fn realtime_settings_e2e_jump_filter_auto_return_and_cancel_clears_intent() {
    let connections = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let next_id = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let revision = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1));
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixture = manifest_dir
        .join("tests/fixtures/realtime-model-settings-e2e.tsx")
        .canonicalize()
        .unwrap();
    let mut registry = maka_workbench::bindings::ui_registry();
    let c_clone = connections.clone();
    let n_clone = next_id.clone();
    let r_clone = revision.clone();
    registry.value("host", move || {
        Instance::new(RealtimeModelSettingsE2eHost {
            connections: c_clone.clone(),
            next_id: n_clone.clone(),
            revision: r_clone.clone(),
        })
    });
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: fixture,
        minify: false,
        ui_sets: sets
            .iter()
            .flat_map(nsh_core::element::Registry::sets)
            .map(Into::into)
            .collect(),
        asset_root_from: Some(manifest_dir.join("../../..")),
        ..Default::default()
    })
    .unwrap();
    let config = nsh_engine::EngineConfig {
        viewport: Size::new(px(960.0), px(760.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    };
    let mut app = nsh_testing::Headless::start(config).unwrap();

    // 1. Start in real ModelSettings on BakaRealtimeSettings -> enable Live interaction -> Add a connection.
    app.wait_for("text:Quick typing").unwrap();
    app.press("text:Live interaction").unwrap();
    app.wait_for("text:No matching connections.").unwrap();
    app.press("text:Add a connection").unwrap();

    // 2. Real Connections page opens ProviderPicker filtered to MiniCPM-o.
    app.wait_for("text:Compatible with MiniCPM-o").unwrap();
    app.wait_for("text:ModelBest / MiniCPM-o").unwrap();
    assert!(!app.shows("Google Gemini"));

    // 3. Create ModelBest connection with local Base URL -> auto-returns to BakaRealtimeSettings after run() settles, auto-selects it, and shows ws://127.0.0.1:19095/backend.
    app.press("text:ModelBest / MiniCPM-o").unwrap();
    app.wait_for("label:Base URL").unwrap();
    app.clear("label:Base URL").unwrap();
    app.type_text("label:Base URL", "http://127.0.0.1:19095")
        .unwrap();
    app.press("role:button[Save connection]").unwrap();
    app.wait_for("text:ws://127.0.0.1:19095/backend").unwrap();
    app.wait_for("text:Manage connections").unwrap();

    // 4. Manage connections -> editing the existing connection and saving does NOT auto-return to BakaRealtimeSettings.
    app.press("text:Manage connections").unwrap();
    app.wait_for("text:ModelBest / MiniCPM-o").unwrap();
    app.press("text:ModelBest / MiniCPM-o").unwrap();
    app.wait_for("label:Base URL").unwrap();
    app.clear("label:Base URL").unwrap();
    app.type_text("label:Base URL", "http://127.0.0.1:19096")
        .unwrap();
    app.press("role:button[Save connection]").unwrap();
    app.wait_for_gone(
        "role:button[Save connection]",
        std::time::Duration::from_secs(5),
    )
    .unwrap();
    assert!(app.shows("Delete connection"));
    assert!(!app.shows("Test connection and microphone"));
    assert_eq!(
        connections.lock().unwrap()[0]["configuration"]["baseUrl"],
        "http://127.0.0.1:19096"
    );

    // 5. Returning to Connections root clears the realtime intent, so subsequent Add connection shows all providers including Google Gemini.
    app.press("role:button[Back from connection settings]")
        .unwrap();
    app.wait_for("text:Add connection").unwrap();
    app.press("text:Add connection").unwrap();
    app.wait_for("text:Google Gemini").unwrap();
    assert!(!app.shows("Compatible with MiniCPM-o"));

    // 6. Cancelling from a filtered ProviderPicker also clears the intent.
    app.press("role:button[Back from connection settings]")
        .unwrap();
    app.wait_for("text:Add connection").unwrap();
    app.press("text:Baka realtime").unwrap();
    app.wait_for("text:Manage connections").unwrap();
    app.press("text:Manage connections").unwrap();
    app.wait_for("text:Add connection").unwrap();
    app.press("text:Add connection").unwrap();
    app.wait_for("text:Compatible with MiniCPM-o").unwrap();
    assert!(!app.shows("Google Gemini"));
    app.press("role:button[Back from connection settings]")
        .unwrap();
    app.wait_for("text:Add connection").unwrap();
    app.press("text:Add connection").unwrap();
    app.wait_for("text:Google Gemini").unwrap();
    assert!(!app.shows("Compatible with MiniCPM-o"));
}

#[test]
fn local_voice_pipeline_switches_controls_opens_general_connections_and_starts_with_voice_locale() {
    let (mut app, started_calls) = baka_realtime_settings_app_cascade(false, true);
    app.wait_for("text:Quick typing").unwrap();
    app.press("text:Live interaction").unwrap();

    // Default mode is Realtime voice model: Protocol + screen/desktop controls are shown.
    app.wait_for("text:Voice mode").unwrap();
    app.wait_for("text:Realtime voice model").unwrap();
    app.wait_for("text:Local voice pipeline").unwrap();
    app.wait_for("text:Allow screen access during live calls")
        .unwrap();
    app.wait_for("text:Allow desktop control during live calls")
        .unwrap();

    // Switch to Local voice pipeline: hide realtime protocol/test/screen/desktop controls and show only 3 controls.
    app.press("text:Local voice pipeline").unwrap();
    app.wait_for("text:Text model").unwrap();
    app.wait_for("text:Local speech recognition").unwrap();
    app.wait_for("text:Ready").unwrap();
    app.wait_for("text:Voice").unwrap();
    app.wait_for("text:System default").unwrap();
    assert!(!app.shows("Allow screen access during live calls"));
    assert!(!app.shows("Allow desktop control during live calls"));
    assert!(!app.shows("Test connection and microphone"));
    assert!(!app.shows("Protocol"));

    // Manage connections opens general text connections without realtimeBackend filter.
    app.press("text:Manage connections").unwrap();
    app.wait_for("text:connections opened:list:none").unwrap();
    app.send_host_event(
        "fixture.completeConnection",
        json!({ "connectionId": "anthropic-main" }),
    )
    .unwrap();
    app.wait_for("text:mode:cascade|cascade:anthropic-main/claude-sonnet-4|voice:default")
        .unwrap();

    // Select an OS TTS voice from the Voice selector.
    app.press("text:System default").unwrap();
    app.wait_for("text:Tingting").unwrap();
    app.press("text:Tingting").unwrap();
    app.wait_for(
        "text:mode:cascade|cascade:anthropic-main/claude-sonnet-4|voice:com.apple.voice.compact.zh-CN.Tingting",
    )
    .unwrap();

    // Set UI locale to zh-CN and start a call -> verify startRealtime receives mode, model, voice, locale.
    app.send_host_event("fixture.setLocale", json!({ "locale": "zh-CN" }))
        .unwrap();
    app.send_host_event("fixture.startCall", json!({})).unwrap();
    app.settle();
    let calls = started_calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0]["config"],
        json!({
            "mode": "cascade",
            "connectionId": "anthropic-main",
            "model": "claude-sonnet-4",
            "voice": "com.apple.voice.compact.zh-CN.Tingting",
            "locale": "zh-CN",
            "screen": false,
            "test": false
        })
    );
    drop(calls);

    // Locale switched live to zh-CN: switching back to Realtime restores screen controls; returning keeps choices.
    app.press("text:实时语音模型").unwrap();
    app.wait_for("text:允许通话时看屏幕").unwrap();
    app.press("text:本地语音管线").unwrap();
    app.wait_for("text:Claude Sonnet 4").unwrap();
    app.wait_for("text:Tingting").unwrap();
}

#[test]
fn local_voice_pipeline_shows_download_entry_when_asr_assets_are_missing() {
    let (mut app, _) = baka_realtime_settings_app_cascade(false, false);
    app.wait_for("text:Quick typing").unwrap();
    app.press("text:Live interaction").unwrap();
    app.press("text:Local voice pipeline").unwrap();
    app.wait_for("text:Local speech recognition").unwrap();
    app.wait_for("text:Download").unwrap();
    assert!(!app.shows("Ready"));
}

#[test]
fn cascade_connections_e2e_unmount_remount_auto_selects_new_and_preserves_edited_model() {
    let connections = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let next_id = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let revision = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1));
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixture = manifest_dir
        .join("tests/fixtures/realtime-model-settings-e2e.tsx")
        .canonicalize()
        .unwrap();
    let mut registry = maka_workbench::bindings::ui_registry();
    let c_clone = connections.clone();
    let n_clone = next_id.clone();
    let r_clone = revision.clone();
    registry.value("host", move || {
        Instance::new(RealtimeModelSettingsE2eHost {
            connections: c_clone.clone(),
            next_id: n_clone.clone(),
            revision: r_clone.clone(),
        })
    });
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: fixture,
        minify: false,
        ui_sets: sets
            .iter()
            .flat_map(nsh_core::element::Registry::sets)
            .map(Into::into)
            .collect(),
        asset_root_from: Some(manifest_dir.join("../../..")),
        ..Default::default()
    })
    .unwrap();
    let config = nsh_engine::EngineConfig {
        viewport: Size::new(px(960.0), px(760.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    };
    let mut app = nsh_testing::Headless::start(config).unwrap();

    // 1. Open Local voice pipeline with empty connections -> click Add a connection (unmounts BakaRealtimeSettings).
    app.wait_for("text:Quick typing").unwrap();
    app.press("text:Live interaction").unwrap();
    app.press("text:Local voice pipeline").unwrap();
    app.wait_for("text:No text models available.").unwrap();
    app.press("text:Add a connection").unwrap();

    // 2. Real Connections ProviderPicker opens unfiltered (all providers visible, including Google Gemini).
    app.wait_for("text:Google Gemini").unwrap();
    assert!(!app.shows("Compatible with MiniCPM-o"));
    app.press("text:OpenAI Chat Completions").unwrap();
    app.wait_for("label:Base URL").unwrap();
    app.clear("label:Base URL").unwrap();
    app.type_text("label:Base URL", "http://127.0.0.1:8080/v1")
        .unwrap();
    app.press("role:button[Save connection]").unwrap();

    // 3. Auto-returns and REMOUNTS BakaRealtimeSettings -> consumes pendingCascadeConnection and auto-selects Model Alpha.
    app.wait_for("text:Model Alpha").unwrap();
    app.wait_for("text:Manage connections").unwrap();

    // 4. Switch to second model (Model Beta), then jump via Manage connections to edit the existing connection.
    app.press("text:Model Alpha").unwrap();
    app.wait_for("text:Model Beta").unwrap();
    app.press("text:Model Beta").unwrap();
    app.wait_for_gone("text:Model Alpha", std::time::Duration::from_secs(2))
        .unwrap();

    app.press("text:Manage connections").unwrap();
    app.wait_for("text:Chat Completions").unwrap();
    app.press("text:Chat Completions").unwrap();
    app.wait_for("label:Base URL").unwrap();
    app.clear("label:Base URL").unwrap();
    app.type_text("label:Base URL", "http://127.0.0.1:8081/v1")
        .unwrap();
    app.press("role:button[Save connection]").unwrap();
    app.wait_for_gone(
        "role:button[Save connection]",
        std::time::Duration::from_secs(5),
    )
    .unwrap();

    // 5. Return to Baka realtime (remounts) -> Model Beta must be preserved (never reset to Model Alpha).
    app.press("role:button[Back from connection settings]")
        .unwrap();
    app.wait_for("text:Baka realtime").unwrap();
    app.press("text:Baka realtime").unwrap();
    app.wait_for("text:Model Beta").unwrap();
    assert!(!app.shows("Model Alpha"));
}

#[test]
fn windows_hides_local_voice_pipeline_and_falls_back_stored_cascade_to_realtime() {
    let stored = json!({
        "enabled": true,
        "callMode": "cascade",
        "backend": "minicpm",
        "connectionId": "local",
        "cascadeConnectionId": "openai-main",
        "cascadeModel": "gpt-4.1",
        "screen": false,
        "typing": "ctrl+alt+shift+b",
        "hold": null,
        "call": null
    })
    .to_string();
    let (mut app, started_calls) =
        baka_realtime_settings_app_custom(false, true, Os::Windows, false, Some(stored));
    app.wait_for("text:Quick typing").unwrap();
    app.wait_for("text:ModelBest").unwrap();
    app.wait_for("text:Allow screen access during live calls")
        .unwrap();
    assert!(!app.shows("Voice mode"));
    assert!(!app.shows("Local voice pipeline"));

    app.send_host_event("fixture.startCall", json!({})).unwrap();
    app.settle();
    let calls = started_calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["config"]["backend"], json!("minicpm"));
    assert_eq!(calls[0]["config"]["connectionId"], json!("local"));
    assert!(calls[0]["config"].get("mode").is_none());
}
