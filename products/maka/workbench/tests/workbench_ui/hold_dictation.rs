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
    cancels: AtomicUsize,
    quick_launcher_calls: Mutex<Vec<Option<bool>>>,
    finish_gate: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    stream_events: Mutex<VecDeque<Value>>,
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
        quick_launcher: Option<bool>,
    ) -> Result<bool, String> {
        let state = this.with(|d| Arc::clone(&d.state));
        state.starts.fetch_add(1, Ordering::SeqCst);
        state
            .quick_launcher_calls
            .lock()
            .unwrap()
            .push(quick_launcher);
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

    pub async fn next_event(this: Instance<Self>) -> Result<Option<Value>, String> {
        let next = this.with(|d| d.state.stream_events.lock().unwrap().pop_front());
        Ok(next)
    }

    pub fn cancel(&self) {
        self.state.cancels.fetch_add(1, Ordering::SeqCst);
    }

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

    pub async fn dictation_microphones(this: Instance<Self>) -> Vec<Value> {
        drop(this);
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

fn test_state(prefix: &str, transcript: &str, defer_finish: bool) -> Arc<HoldDictationHostState> {
    Arc::new(HoldDictationHostState {
        prefix: prefix.into(),
        transcript: transcript.into(),
        starts: AtomicUsize::new(0),
        cancels: AtomicUsize::new(0),
        quick_launcher_calls: Mutex::new(Vec::new()),
        finish_gate: Mutex::new(None),
        stream_events: Mutex::new(VecDeque::new()),
        defer_finish,
    })
}

#[test]
fn rich_input_non_empty_draft_moved_caret_inserts_at_live_caret() {
    let state = test_state("rich-moved:", "Maka ", false);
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
    assert_eq!(
        *state.quick_launcher_calls.lock().unwrap(),
        vec![Some(false)]
    );
}

#[test]
fn rich_input_edit_during_transcription_aborts_and_warns_without_overwriting() {
    let state = test_state("rich-inflight:", "Maka ", true);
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
    let revealed_state = test_state("secret-revealed:", "nope", false);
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
    let optout_state = test_state("optout-plain:", "nope", false);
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
    let state = test_state("plain-inflight:", "Voice", true);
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

#[test]
fn quick_launcher_hold_passes_quick_launcher_flag_to_native_start() {
    let state = test_state("quick-flag:", "tools", false);
    let mut app = start_hold_dictation_app(Arc::clone(&state));
    app.wait_for("text:fixture-ready").unwrap();
    app.wait_for("text:quick-draft:Quick ").unwrap();

    app.drag_and_hold(
        "id:quick-target",
        point(px(0.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait(Duration::from_millis(500)).unwrap();
    app.wait_for("text:hold-phase:recording").unwrap();
    app.drop_held().unwrap();

    app.wait_for("text:hold-phase:idle").unwrap();
    assert_eq!(state.starts.load(Ordering::SeqCst), 1);
    assert_eq!(
        *state.quick_launcher_calls.lock().unwrap(),
        vec![Some(true)]
    );
}

#[test]
fn becoming_readonly_or_disabled_mid_hold_cancels_active_recording() {
    let state = test_state("rich-midhold:", "unused", false);
    let mut app = start_hold_dictation_app(Arc::clone(&state));
    app.wait_for("text:fixture-ready").unwrap();
    app.wait_for("text:rich-focused:true").unwrap();

    // 1. RichInput becomes readonly while finger is still held during recording.
    app.drag_and_hold(
        "id:rich-target",
        point(px(0.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait(Duration::from_millis(500)).unwrap();
    app.wait_for("text:hold-phase:recording").unwrap();
    app.press_key("f6").unwrap();
    app.wait_for("text:hold-phase:idle").unwrap();
    app.drop_held().unwrap();
    assert_eq!(state.cancels.load(Ordering::SeqCst), 1);

    // 2. WorkbenchInput becomes disabled while finger is still held during recording.
    app.drag_and_hold(
        "id:plain-target",
        point(px(0.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait(Duration::from_millis(500)).unwrap();
    app.wait_for("text:hold-phase:recording").unwrap();
    app.press_key("f7").unwrap();
    app.wait_for("text:hold-phase:idle").unwrap();
    app.drop_held().unwrap();
    assert_eq!(state.cancels.load(Ordering::SeqCst), 2);
}

#[test]
fn rich_input_blur_during_transcription_aborts_and_warns_without_inserting() {
    let state = test_state("rich-blur:", "Maka ", true);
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

    // Blur RichInput without editing its text by focusing another input.
    app.press("label:Focus plain input").unwrap();
    app.wait_for("text:rich-focused:false").unwrap();
    assert!(app.shows("rich-draft:Hello world"));

    if let Some(tx) = state.finish_gate.lock().unwrap().take() {
        let _ = tx.send(());
    }
    app.wait_for("text:Draft changed. Dictation: Maka ")
        .unwrap();
    assert!(app.shows("rich-draft:Hello world"));
}

#[test]
fn hold_dictation_streams_live_preview_commits_final_and_rolls_back_on_escape() {
    let state = test_state("rich-stream:", "今天天气不错，我们出发吧。", false);
    {
        let mut events = state.stream_events.lock().unwrap();
        events.push_back(json!({
            "seq": 1,
            "type": "session_started",
            "engineId": "whisper-base-int8",
            "tier": "fast_cpu",
            "vadBackend": "silero_v5",
            "vadFallbackReason": null
        }));
        events.push_back(json!({
            "seq": 2,
            "type": "endpoint",
            "utteranceId": 1,
            "text": "今天天气不错，",
            "refined": false,
            "startMs": 100,
            "endMs": 1600
        }));
        events.push_back(json!({
            "seq": 3,
            "type": "partial",
            "stablePrefix": "我们",
            "unstableTail": "出发吧",
            "partialSeq": 1
        }));
    }

    let mut app = start_hold_dictation_app(Arc::clone(&state));
    app.wait_for("text:fixture-ready").unwrap();
    app.wait_for("text:rich-focused:true").unwrap();

    // 1. Live streaming preview shows stable prefix + unstable tail, then commits final on release.
    app.drag_and_hold(
        "id:rich-target",
        point(px(0.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait(Duration::from_millis(500)).unwrap();
    app.wait_for("text:hold-phase:recording").unwrap();
    app.wait_for("text:hold-preview:今天天气不错，我们|出发吧")
        .unwrap();
    app.drop_held().unwrap();

    app.wait_for("text:hold-phase:idle").unwrap();
    app.wait_for("text:hold-preview:|").unwrap();
    app.wait_for("text:rich-draft:Hello world今天天气不错，我们出发吧。")
        .unwrap();

    // 2. Escape mid-stream rolls back preview cleanly without polluting the draft.
    {
        let mut events = state.stream_events.lock().unwrap();
        events.push_back(json!({
            "seq": 1,
            "type": "partial",
            "stablePrefix": "草稿",
            "unstableTail": "待取消",
            "partialSeq": 1
        }));
    }
    app.drag_and_hold(
        "id:rich-target",
        point(px(0.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait(Duration::from_millis(500)).unwrap();
    app.wait_for("text:hold-phase:recording").unwrap();
    app.wait_for("text:hold-preview:草稿|待取消").unwrap();
    app.press_key("escape").unwrap();
    app.wait_for("text:hold-phase:idle").unwrap();
    app.drop_held().unwrap();

    app.wait_for("text:hold-preview:|").unwrap();
    assert!(app.shows("rich-draft:Hello world今天天气不错，我们出发吧。"));
    assert_eq!(state.cancels.load(Ordering::SeqCst), 1);
}

#[test]
fn hold_dictation_capsule_wraps_long_locales_without_horizontal_overflow() {
    let state = test_state("rich-locale-wrap:", "Final text", false);
    {
        let mut events = state.stream_events.lock().unwrap();
        events.push_back(json!({
            "seq": 1,
            "type": "partial",
            "stablePrefix": "Longer live transcript preview to activate the fixed 420px capsule",
            "unstableTail": " and verify bottom bar wrapping",
            "partialSeq": 1
        }));
    }

    let mut app = start_hold_dictation_app(Arc::clone(&state));
    app.wait_for("text:fixture-ready").unwrap();
    app.wait_for("text:rich-focused:true").unwrap();

    app.drag_and_hold(
        "id:rich-target",
        point(px(0.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait(Duration::from_millis(500)).unwrap();
    app.wait_for("text:hold-phase:recording").unwrap();
    app.wait_for("id:hold-dictation-live-preview").unwrap();

    // Check en, then cycle fr -> de -> it -> zh-CN via f8.
    let locales = ["en", "fr", "de", "it", "zh-CN"];
    for (idx, locale) in locales.iter().enumerate() {
        if idx > 0 {
            app.press_key("f8").unwrap();
        }
        app.wait_for(&format!("text:hold-locale:{locale}")).unwrap();
        app.wait(Duration::from_millis(40)).unwrap();

        let screen = app.screen();
        let capsule = screen
            .layout("id:hold-dictation-capsule")
            .unwrap()
            .expect("capsule layout")
            .bounds;
        let status_bar = screen
            .layout("id:hold-dictation-status-bar")
            .unwrap()
            .expect("status bar layout")
            .bounds;
        let waveform = screen
            .layout("id:hold-dictation-waveform")
            .unwrap()
            .expect("waveform layout")
            .bounds;
        let hint = screen
            .layout("id:hold-dictation-hint")
            .unwrap()
            .expect("hint layout")
            .bounds;

        let capsule_right = capsule.origin.x.0 + capsule.size.width.0;
        let capsule_bottom = capsule.origin.y.0 + capsule.size.height.0;
        let bar_right = status_bar.origin.x.0 + status_bar.size.width.0;
        let wave_right = waveform.origin.x.0 + waveform.size.width.0;
        let hint_right = hint.origin.x.0 + hint.size.width.0;
        let hint_bottom = hint.origin.y.0 + hint.size.height.0;

        assert!(
            (capsule.size.width.0 - 420.0).abs() <= 0.5,
            "[{locale}] expected fixed 420px capsule width, got {}",
            capsule.size.width.0
        );
        assert!(
            bar_right <= capsule_right - 11.5,
            "[{locale}] status bar overflowed capsule inner width: bar_right={bar_right}, capsule_right={capsule_right}"
        );
        assert!(
            wave_right <= capsule_right - 11.5,
            "[{locale}] 16-bar waveform overflowed capsule: wave_right={wave_right}, capsule_right={capsule_right}"
        );
        assert!(
            hint_right <= capsule_right - 11.5,
            "[{locale}] action hint overflowed 396px inner width: hint_right={hint_right}, capsule_right={capsule_right}"
        );
        assert!(
            hint_bottom <= capsule_bottom - 7.5,
            "[{locale}] action hint clipped vertically: hint_bottom={hint_bottom}, capsule_bottom={capsule_bottom}"
        );
    }

    app.press_key("escape").unwrap();
    app.wait_for("text:hold-phase:idle").unwrap();
    app.drop_held().unwrap();
}
