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
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use nsh_core::{
    Size,
    element::Instance,
    geometry::point,
    platform::{Environment, Idiom, Os},
    prelude::px,
};
use nsh_testing::DragOptions;
use serde_json::{Value, json};

struct HoldDictationHostState {
    prefix: String,
    transcript: String,
    starts: AtomicUsize,
    finish_gate: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    defer_finish: bool,
}

#[nsh_core::element::class]
struct FakeMessageDictation {
    state: Arc<HoldDictationHostState>,
    rx: Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
}

#[nsh_core::element::class]
impl FakeMessageDictation {
    pub async fn start(
        this: Instance<Self>,
        _connection: Option<Value>,
        _quick_launcher: Option<bool>,
    ) -> Result<bool, String> {
        let state = this.with(|d| Arc::clone(&d.state));
        state.starts.fetch_add(1, Ordering::SeqCst);
        if state.defer_finish {
            let (tx, rx) = tokio::sync::oneshot::channel();
            *state.finish_gate.lock().unwrap() = Some(tx);
            this.with(|d| *d.rx.lock().unwrap() = Some(rx));
        }
        Ok(true)
    }

    pub async fn level(this: Instance<Self>) -> Result<f64, String> {
        let _ = this;
        Ok(0.5)
    }

    pub fn cancel(&self) {}

    pub async fn finish(this: Instance<Self>) -> Result<String, String> {
        let rx = this.with(|d| d.rx.lock().unwrap().take());
        if let Some(rx) = rx {
            let _ = rx.await;
        }
        Ok(this.with(|d| d.state.transcript.clone()))
    }
}

#[nsh_core::element::class]
struct HoldDictationTestHost {
    state: Arc<HoldDictationHostState>,
}

#[nsh_core::element::class]
impl HoldDictationTestHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }

    #[getter]
    pub fn root_id(&self) -> String {
        "local".into()
    }

    pub fn dictation_storage_prefix(&self) -> String {
        self.state.prefix.clone()
    }

    pub fn dictation_microphones(&self) -> Vec<Value> {
        vec![json!({ "id": "built-in-mic", "name": "MacBook Pro Microphone" })]
    }

    pub fn dictation_microphone_status(&self) -> String {
        "granted".into()
    }

    pub fn legacy_dictation_key(&self) -> bool {
        false
    }

    pub fn message_dictation(&self) -> Instance<FakeMessageDictation> {
        Instance::new(FakeMessageDictation {
            state: Arc::clone(&self.state),
            rx: Mutex::new(None),
        })
    }

    pub fn query(&self, endpoint: String, method: String, _input: Value) -> Result<Value, String> {
        if endpoint == "settings" && method == "dictationStatus" {
            return Ok(json!({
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
            }));
        }
        Ok(Value::Null)
    }
}

fn start_hold_dictation_app(state: Arc<HoldDictationHostState>) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    let host_state = Arc::clone(&state);
    registry.class::<FakeMessageDictation>();
    registry.value("host", move || {
        Instance::new(HoldDictationTestHost {
            state: Arc::clone(&host_state),
        })
    });
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/hold-dictation.tsx")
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
        viewport: Size::new(px(720.0), px(480.0)),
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
fn rich_input_non_empty_draft_moved_caret_inserts_at_live_caret() {
    let state = Arc::new(HoldDictationHostState {
        prefix: "rich-moved:".into(),
        transcript: "Maka ".into(),
        starts: AtomicUsize::new(0),
        finish_gate: Mutex::new(None),
        defer_finish: false,
    });
    let mut app = start_hold_dictation_app(Arc::clone(&state));
    app.wait_for("text:fixture-ready").unwrap();
    app.wait_for("text:rich-draft:Hello world").unwrap();
    app.wait_for("text:rich-focused:true").unwrap();
    app.wait_for("text:rich-sel:11:11").unwrap();

    // Move caret into the middle of the non-empty draft ("Hello |world").
    for expected in (6..11).rev() {
        app.press_key("left").unwrap();
        app.wait_for(&format!("text:rich-sel:{expected}:{expected}"))
            .unwrap();
    }

    // Hold stationary on RichInput past 400ms, then release to transcribe and insert.
    app.drag_and_hold(
        "id:rich-target",
        point(px(0.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait(Duration::from_millis(500)).unwrap();
    app.wait_for("text:hold-phase:recording").unwrap();
    app.drop_held().unwrap();

    app.wait_for("text:rich-draft:Hello Maka world").unwrap();
    assert_eq!(state.starts.load(Ordering::SeqCst), 1);
}

#[test]
fn rich_input_edit_during_transcription_aborts_and_warns_without_overwriting() {
    let state = Arc::new(HoldDictationHostState {
        prefix: "rich-inflight:".into(),
        transcript: "Maka ".into(),
        starts: AtomicUsize::new(0),
        finish_gate: Mutex::new(None),
        defer_finish: true,
    });
    let mut app = start_hold_dictation_app(Arc::clone(&state));
    app.wait_for("text:fixture-ready").unwrap();
    app.wait_for("text:rich-focused:true").unwrap();
    app.wait_for("text:rich-sel:11:11").unwrap();

    for expected in (6..11).rev() {
        app.press_key("left").unwrap();
        app.wait_for(&format!("text:rich-sel:{expected}:{expected}"))
            .unwrap();
    }

    app.drag_and_hold(
        "id:rich-target",
        point(px(0.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait(Duration::from_millis(500)).unwrap();
    app.wait_for("text:hold-phase:recording").unwrap();
    app.drop_held().unwrap();
    app.wait_for("text:hold-phase:transcribing").unwrap();

    // Edit draft while transcription is in flight.
    app.press("label:Edit rich draft externally").unwrap();
    app.wait_for("text:rich-draft:Hello Xworld").unwrap();

    // Resolve transcription: must not overwrite edited draft; warning toast preserves text.
    if let Some(tx) = state.finish_gate.lock().unwrap().take() {
        let _ = tx.send(());
    }
    app.wait_for("text:Draft changed. Dictation: Maka ")
        .unwrap();
    assert!(app.shows("rich-draft:Hello Xworld"));
}

#[test]
fn revealed_secret_input_and_opt_out_never_trigger_hold_dictation() {
    // 1. Even when holdToDictate is enabled and masked is false (revealed), holdToDictate={false} blocks recording.
    let revealed_state = Arc::new(HoldDictationHostState {
        prefix: "secret-revealed:".into(),
        transcript: "nope".into(),
        starts: AtomicUsize::new(0),
        finish_gate: Mutex::new(None),
        defer_finish: false,
    });
    let mut app = start_hold_dictation_app(Arc::clone(&revealed_state));
    app.wait_for("text:fixture-ready").unwrap();
    app.drag_and_hold(
        "id:secret-target",
        point(px(0.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait(Duration::from_millis(550)).unwrap();
    app.drop_held().unwrap();
    assert_eq!(revealed_state.starts.load(Ordering::SeqCst), 0);

    // 2. When holdToDictate setting is off (default), ordinary WorkbenchInput never triggers recording.
    let optout_state = Arc::new(HoldDictationHostState {
        prefix: "optout-plain:".into(),
        transcript: "nope".into(),
        starts: AtomicUsize::new(0),
        finish_gate: Mutex::new(None),
        defer_finish: false,
    });
    let mut optout_app = start_hold_dictation_app(Arc::clone(&optout_state));
    optout_app.wait_for("text:fixture-ready").unwrap();
    optout_app
        .drag_and_hold(
            "id:plain-target",
            point(px(0.0), px(0.0)),
            DragOptions::default(),
        )
        .unwrap();
    optout_app.wait(Duration::from_millis(550)).unwrap();
    optout_app.drop_held().unwrap();
    assert_eq!(optout_state.starts.load(Ordering::SeqCst), 0);
}

#[test]
fn workbench_input_edit_during_transcription_aborts_and_warns_without_overwriting() {
    let state = Arc::new(HoldDictationHostState {
        prefix: "plain-inflight:".into(),
        transcript: "Voice".into(),
        starts: AtomicUsize::new(0),
        finish_gate: Mutex::new(None),
        defer_finish: true,
    });
    let mut app = start_hold_dictation_app(Arc::clone(&state));
    app.wait_for("text:fixture-ready").unwrap();
    app.wait_for("text:plain-draft:Plain text").unwrap();

    app.drag_and_hold(
        "id:plain-target",
        point(px(0.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait(Duration::from_millis(500)).unwrap();
    app.wait_for("text:hold-phase:recording").unwrap();
    app.drop_held().unwrap();
    app.wait_for("text:hold-phase:transcribing").unwrap();

    // Edit plain draft while transcription is still in flight.
    app.press("label:Edit plain draft externally").unwrap();
    app.wait_for("text:plain-draft:Plain edited").unwrap();

    if let Some(tx) = state.finish_gate.lock().unwrap().take() {
        let _ = tx.send(());
    }
    app.wait_for("text:Draft changed. Dictation: Voice")
        .unwrap();
    assert!(app.shows("plain-draft:Plain edited"));
}
