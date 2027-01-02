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

use std::{
    collections::VecDeque,
    path::Path,
    sync::{Arc, Mutex},
};

use nsh_core::{
    Size,
    element::Instance,
    platform::{Environment, Idiom, Os},
    prelude::px,
};
use serde_json::{Value, json};
use tokio::sync::Notify;

#[derive(Default)]
struct CallTestState {
    snapshots: VecDeque<Value>,
    realtime_texts: Vec<String>,
    main_chat_sends: Vec<String>,
    draft_text: String,
    draft_rev: u64,
    pending_id: u64,
    finish_tx: Option<tokio::sync::oneshot::Sender<String>>,
}

#[nsh_core::element::class]
struct BakaRealtimeCallTextHost {
    state: Arc<Mutex<CallTestState>>,
    notify: Arc<Notify>,
}

#[nsh_core::element::class]
impl BakaRealtimeCallTextHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }

    #[getter]
    pub fn root_id(&self) -> String {
        "local".into()
    }

    pub fn dictation_storage_prefix(&self) -> String {
        "test-baka-call-text:".into()
    }

    pub fn realtime_capabilities(&self) -> Value {
        json!({
            "minicpm": { "vision": true, "tools": true, "userText": true, "defaultModel": "MiniCPM-o-5.5" },
            "openai_live": { "vision": false, "tools": false, "userText": false, "defaultModel": "gpt-live-1.2" },
            "openai_realtime": { "vision": false, "tools": true, "userText": true, "defaultModel": "gpt-realtime" },
            "gemini_live": { "vision": true, "tools": true, "userText": false, "defaultModel": "gemini-live-duplex-1" },
        })
    }

    pub fn realtime_cascade_supported(&self) -> bool {
        true
    }

    pub async fn start_realtime(this: Instance<Self>, input: Value) -> Result<(), String> {
        let (state, notify) = this.with(|host| (host.state.clone(), host.notify.clone()));
        let is_cascade = input["config"]["mode"].as_str() == Some("cascade");
        let backend = input["config"]["backend"].as_str().unwrap_or("");
        let user_text = is_cascade || backend != "gemini_live";
        if is_cascade {
            state.lock().unwrap().snapshots.push_back(json!({
                "phase": "connecting",
                "level": 0.0,
                "latencyMs": null,
                "screen": false,
                "userText": false,
                "caption": "",
                "error": null
            }));
        } else {
            state.lock().unwrap().snapshots.push_back(json!({
                "phase": "speaking",
                "level": 0.2,
                "latencyMs": 28,
                "screen": false,
                "userText": user_text,
                "caption": "Live model caption stays visible while muted",
                "error": null
            }));
        }
        notify.notify_waiters();
        Ok(())
    }

    pub async fn stop_realtime(this: Instance<Self>) -> Result<(), String> {
        let (state, notify) = this.with(|host| (host.state.clone(), host.notify.clone()));
        state.lock().unwrap().snapshots.push_back(json!({
            "phase": "idle",
            "level": 0.0,
            "latencyMs": null,
            "screen": false,
            "userText": false,
            "caption": "",
            "error": null
        }));
        notify.notify_waiters();
        Ok(())
    }

    pub fn mute_realtime(&self, _muted: bool) -> Result<(), String> {
        Ok(())
    }

    pub async fn send_realtime_text(this: Instance<Self>, text: String) -> Result<(), String> {
        let state = this.with(|host| host.state.clone());
        state.lock().unwrap().realtime_texts.push(text);
        Ok(())
    }

    pub async fn next_realtime(this: Instance<Self>) -> Result<Value, String> {
        let (state, notify) = this.with(|host| (host.state.clone(), host.notify.clone()));
        loop {
            let notified = notify.notified();
            if let Some(next) = state.lock().unwrap().snapshots.pop_front() {
                return Ok(next);
            }
            notified.await;
        }
    }

    pub fn dictation_microphone_status(&self) -> String {
        "granted".into()
    }

    pub fn legacy_dictation_key(&self) -> bool {
        false
    }

    pub fn message_dictation(&self) -> Instance<MockMessageDictation> {
        Instance::new(MockMessageDictation {
            state: self.state.clone(),
        })
    }

    pub fn query(&self, endpoint: String, method: String, _input: Value) -> Value {
        if endpoint == "settings" && method == "dictationStatus" {
            return json!({
                "revision": 1,
                "policy": {
                    "target": {
                        "kind": "connection",
                        "connectionId": "conn-ds",
                        "protocol": "deepseek_tools_asr",
                        "model": null
                    },
                    "allowLoopback": false,
                    "language": null,
                    "prompt": null
                },
                "choices": [{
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
                }],
                "resolved": {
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
                }
            });
        }
        if endpoint == "agent" && method == "observe" {
            return json!({
                "session": { "id": "baka", "backend": { "kind": "model" } },
                "run": null,
                "rememberedBackend": null
            });
        }
        json!({})
    }

    pub fn session(
        &self,
        _session_id: String,
        _draft_slot: Option<String>,
    ) -> Instance<MockScopedHost> {
        Instance::new(MockScopedHost {
            state: self.state.clone(),
        })
    }
}

#[nsh_core::element::class]
struct MockMessageDictation {
    state: Arc<Mutex<CallTestState>>,
}

#[nsh_core::element::class]
impl MockMessageDictation {
    pub async fn start(
        this: Instance<Self>,
        _connection: Option<Value>,
        _preserve: Option<bool>,
    ) -> Result<bool, String> {
        let _ = this;
        Ok(true)
    }

    pub async fn finish(this: Instance<Self>) -> Result<String, String> {
        let state = this.with(|d| d.state.clone());
        let (tx, rx) = tokio::sync::oneshot::channel();
        state.lock().unwrap().finish_tx = Some(tx);
        rx.await.map_err(|_| "dictation cancelled".to_string())
    }

    pub fn cancel(&self) {}
}

#[nsh_core::element::class]
struct MockScopedHost {
    state: Arc<Mutex<CallTestState>>,
}

#[nsh_core::element::class]
impl MockScopedHost {
    pub fn load_draft(&self) -> Value {
        let state = self.state.lock().unwrap();
        json!({ "revision": state.draft_rev, "text": state.draft_text })
    }

    pub fn save_draft(&self, _expected_revision: u64, edit: Value) -> Value {
        let mut state = self.state.lock().unwrap();
        state.draft_rev += 1;
        state.draft_text = edit["text"].as_str().unwrap_or("").to_owned();
        json!({ "revision": state.draft_rev, "text": state.draft_text })
    }

    pub fn pending(&self) -> Value {
        json!([])
    }

    pub fn reserve_send(&self, _expected_revision: u64, _selection: Value) -> String {
        let mut state = self.state.lock().unwrap();
        state.pending_id += 1;
        format!("send-{}", state.pending_id)
    }

    pub fn confirm_send(&self, _id: String) -> Value {
        let mut state = self.state.lock().unwrap();
        let text = state.draft_text.clone();
        state.main_chat_sends.push(text);
        json!({
            "operationId": "op-relay",
            "reply": {
                "receipt": {
                    "kind": "recorded",
                    "outcome": {
                        "kind": "returned",
                        "result": {
                            "kind": "success",
                            "value": { "kind": "started", "runId": "run-1", "messageId": "msg-1" }
                        }
                    }
                }
            }
        })
    }

    pub fn dismiss_send(&self, _id: String) {}
}

fn build_app() -> (nsh_testing::Headless, Arc<Mutex<CallTestState>>) {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let state = Arc::new(Mutex::new(CallTestState::default()));
    let notify = Arc::new(Notify::new());
    let host_state = state.clone();
    let host_notify = notify.clone();
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.class::<MockMessageDictation>();
    registry.value("host", move || {
        Instance::new(BakaRealtimeCallTextHost {
            state: host_state.clone(),
            notify: host_notify.clone(),
        })
    });
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/baka-realtime-call-text.tsx")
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
        viewport: Size::new(px(480.0), px(360.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    };
    (nsh_testing::Headless::start(config).unwrap(), state)
}

#[test]
fn muted_capsule_keeps_live_caption_and_routes_relay_bar_by_user_text_capability() {
    let (mut app, state) = build_app();
    app.wait_for("text:fixture-ready:yes").unwrap();

    // 1. Supported backend (OpenAI Realtime): caption stays visible when muted,
    //    keyboard button opens RelayBar with live-call prompt and submits via sendRealtimeText.
    app.press("role:button[Start supported call]").unwrap();
    app.wait_for("text:call-state:call:live:text-on").unwrap();
    app.wait_for("text:Live model caption stays visible while muted")
        .unwrap();

    app.press("role:button[Mute microphone]").unwrap();
    app.wait_for("text:call-state:call:muted:text-on").unwrap();
    assert!(app.shows("Muted"));
    assert!(
        app.shows("Live model caption stays visible while muted"),
        "muted microphone must not hide live model caption"
    );

    app.press("role:button[Type in live call]").unwrap();
    app.wait_for("text:editor-open:call").unwrap();
    app.wait_for("text:Message live call").unwrap();
    app.type_text("text:Message live call", "check build logs")
        .unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:editor-open:closed").unwrap();

    assert_eq!(
        state.lock().unwrap().realtime_texts,
        vec!["check build logs".to_string()]
    );
    assert!(state.lock().unwrap().main_chat_sends.is_empty());

    // 1b. If the call disconnects while a call editor draft is open, the call editor closes
    //     immediately and never silently reroutes the draft to the main Baka session.
    app.press("role:button[Type in live call]").unwrap();
    app.wait_for("text:editor-open:call").unwrap();
    app.type_text("text:Message live call", "call only draft")
        .unwrap();
    app.press("role:button[End live call]").unwrap();
    app.wait_for("text:call-state:none:live:text-off").unwrap();
    app.wait_for("text:editor-open:closed").unwrap();
    app.press_key("enter").unwrap();

    assert_eq!(
        state.lock().unwrap().realtime_texts,
        vec!["check build logs".to_string()]
    );
    assert!(
        state.lock().unwrap().main_chat_sends.is_empty(),
        "call editor draft must never be rerouted to main chat on call disconnect"
    );

    // 2. Unsupported backend (Gemini Live): no keyboard button; RelayBar keeps main-Baka routing.
    app.press("role:button[Start unsupported call]").unwrap();
    app.wait_for("text:call-state:call:live:text-off").unwrap();
    assert!(
        app.press("role:button[Type in live call]").is_err(),
        "keyboard button must not appear when user_text is false"
    );

    app.press("role:button[Open relay bar]").unwrap();
    app.wait_for("text:editor-open:quick").unwrap();
    app.wait_for("text:Quick reply").unwrap();
    app.type_text("text:Quick reply", "send to main baka")
        .unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:editor-open:closed").unwrap();

    assert_eq!(
        state.lock().unwrap().realtime_texts,
        vec!["check build logs".to_string()]
    );
    assert_eq!(
        state.lock().unwrap().main_chat_sends,
        vec!["send to main baka".to_string()]
    );
}

#[test]
fn cascade_call_hides_screen_share_keeps_realtime_screen_pref_and_shows_typing_while_connecting() {
    let (mut app, _state) = build_app();
    app.wait_for("text:fixture-ready:yes").unwrap();

    // Start Cascade call while Realtime prefs hold gemini_live (vision=true, userText=false) and screen=true.
    app.press("role:button[Start cascade call]").unwrap();
    app.wait_for("text:call-state:call:live:text-off").unwrap();
    app.wait_for("text:pref-screen:on").unwrap();

    // Screen share button must be completely hidden in Cascade mode so Realtime's screen pref cannot be mutated.
    assert!(
        app.screen()
            .accessibility_state("role:button[Share screen]")
            .is_err(),
        "Share screen button must be hidden during Cascade calls"
    );
    assert!(
        app.screen()
            .accessibility_state("role:button[Stop sharing screen]")
            .is_err(),
        "Stop sharing screen button must be hidden during Cascade calls"
    );

    // Even during connecting (and even though Realtime backend is gemini_live with userText=false),
    // Cascade shows the disabled Type in live call button instead of consulting backend caps.
    let type_btn = app
        .screen()
        .accessibility_state("role:button[Type in live call]")
        .expect("Type in live call button should appear while connecting in Cascade mode");
    assert!(type_btn.disabled);

    // Realtime screen preference remains untouched.
    assert!(app.shows("pref-screen:on"));
}

#[test]
fn relay_bar_dictation_preview_cancel_disarms_auto_send() {
    let (mut app, state) = build_app();
    app.wait_for("text:fixture-ready:yes").unwrap();

    // Dictation preview enters preview state with editor === null and a 1500ms auto-send timer.
    // Clicking Cancel must invoke relay.cancel() and disarm the timer so nothing is auto-sent.
    app.press("role:button[Show collapsed relay]").unwrap();
    app.wait_for("text:editor-open:closed").unwrap();
    app.press("role:button[Dictate a message]").unwrap();
    app.wait_for("text:Recording").unwrap();
    app.press("role:button[Finish and transcribe]").unwrap();
    app.wait_for("text:Transcribing…").unwrap();
    let finish_tx = state
        .lock()
        .unwrap()
        .finish_tx
        .take()
        .expect("dictation finish waiter");
    finish_tx.send("check the logs".into()).unwrap();
    app.wait_for("role:button[Send now]").unwrap();
    assert!(app.shows("editor-open:closed"));

    app.press("role:button[Cancel]").unwrap();
    app.wait_for("text:Quick reply").unwrap();
    assert!(app.press("role:button[Send now]").is_err());
    app.wait(std::time::Duration::from_millis(1800)).unwrap();
    assert!(
        state.lock().unwrap().main_chat_sends.is_empty(),
        "cancelling dictation preview must disarm the 1500ms auto-send timer"
    );
}
