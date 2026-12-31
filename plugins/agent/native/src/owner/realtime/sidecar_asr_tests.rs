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
use crate::owner::{
    baka::SEND_USER,
    realtime::{
        driver,
        sidecar_asr::{SidecarConfig, SidecarInput, UserTranscriptCapability},
    },
    settings_test_support::{Boundary, ExtraService, Script, mock_ai, reply},
};
use maka_agent_facts::durable::{CallSpeaker, UnixMillis};
use maka_host_runtime::application::{
    Context, Handler, HandlerResult, HandlerValue, NativeRequest,
};
use maka_model::duplex::{
    ActionRequest, Context as DuplexContext, ContextSupport, Event, Input, RealtimeProtocol,
    TranscriptEvent, adapter,
};
use maka_plugin_core::contract::{Contract, Interface, Method, MethodMode, Transport};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::{mpsc, watch};

#[derive(Clone)]
struct TranscribeReply {
    delay: Duration,
    result: Result<String, String>,
}

struct MockSettings {
    status: Mutex<Value>,
    status_calls: AtomicUsize,
    transcribe_calls: AtomicUsize,
    replies: Mutex<VecDeque<TranscribeReply>>,
}

impl MockSettings {
    fn new(status: Value, replies: Vec<TranscribeReply>) -> Arc<Self> {
        Arc::new(Self {
            status: Mutex::new(status),
            status_calls: AtomicUsize::new(0),
            transcribe_calls: AtomicUsize::new(0),
            replies: Mutex::new(replies.into()),
        })
    }
}

impl Handler for MockSettings {
    fn call(
        &self,
        method: String,
        _input: Value,
        _ctx: Context,
    ) -> futures_util::future::BoxFuture<'static, HandlerResult> {
        match method.as_str() {
            "dictationStatus" => {
                self.status_calls.fetch_add(1, Ordering::SeqCst);
                let status = self.status.lock().unwrap().clone();
                Box::pin(async move { Ok(HandlerValue::Json(status)) })
            }
            "transcribeDictation" => {
                self.transcribe_calls.fetch_add(1, Ordering::SeqCst);
                let reply = self
                    .replies
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or(TranscribeReply {
                        delay: Duration::ZERO,
                        result: Err("unexpected transcribe call".into()),
                    });
                Box::pin(async move {
                    if !reply.delay.is_zero() {
                        tokio::time::sleep(reply.delay).await;
                    }
                    reply
                        .result
                        .map(|text| HandlerValue::Json(Value::String(text)))
                        .map_err(Into::into)
                })
            }
            other => {
                let err = format!("unexpected_settings_method:{other}");
                Box::pin(async move { Err(err.into()) })
            }
        }
    }
}

fn mock_settings_service(handler: Arc<MockSettings>) -> ExtraService {
    let query_method = || Method {
        mode: MethodMode::Query,
        input: json!({"type": "object"}).into(),
        output: json!({}).into(),
        resources: BTreeMap::new(),
        progress: None,
    };
    ExtraService {
        import_name: "settings".into(),
        contract: Contract {
            name: "maka.settings.Settings".into(),
            version: 1,
            transport: Transport::Remote,
            interface: Interface::Service {
                methods: BTreeMap::from([
                    ("dictationStatus".into(), query_method()),
                    ("transcribeDictation".into(), query_method()),
                ]),
            },
        },
        handler,
        tools: vec![],
    }
}

fn ready_local_dictation_status() -> Value {
    json!({
        "revision": 1,
        "policy": {
            "target": { "kind": "local_native", "modelId": "qwen3-asr-0.6b-q8" },
            "language": "zh"
        },
        "localNative": {
            "modelId": "qwen3-asr-0.6b-q8",
            "ready": true
        }
    })
}

fn unconfigured_dictation_status() -> Value {
    json!({
        "revision": 1,
        "policy": { "target": null },
        "choices": [],
        "resolved": null
    })
}

async fn setup_fixture(settings: Arc<MockSettings>) -> (Boundary, String) {
    let script = Arc::new(Script::default());
    let mock = mock_ai(script, |_script, _req, _n| async move { reply("ok") }).await;
    let mut fx = Boundary::open(mock, true).await;
    fx.reactivate_with_extra_service(mock_settings_service(settings))
        .await;
    let opened = fx
        .mutate(
            "openBaka",
            json!({ "workspace": { "kind": "directory", "path": fx.ws_path } }),
        )
        .await;
    assert_eq!(opened["kind"], "opened", "{opened}");
    let session: String = opened["sessionId"].as_str().expect("baka session").into();
    let sent = fx
        .send(
            &session,
            json!({ "message": "init", "backend": fx.backend() }),
        )
        .await;
    fx.wait_done(&session, &sent).await;
    (fx, session)
}

async fn post_choice_card(call: &mut super::Call, fx: &Boundary, id: &str) -> (u64, i64) {
    let (status, output) = call
        .tool(
            &format!("confirm-{id}"),
            SEND_USER.into(),
            json!({
                "messageId": format!("msg-{id}"),
                "messages": [{
                    "choices": {
                        "id": id,
                        "prompt": "Continue with deployment?",
                        "options": [
                            {"id": "yes", "label": "Continue"},
                            {"id": "no", "label": "Cancel"}
                        ]
                    }
                }]
            }),
        )
        .await
        .unwrap();
    assert_eq!(
        status,
        maka_agent_facts::tool_call::ToolSettlement::Returned,
        "{output}"
    );
    let page = fx.query("bakaOutbox", json!({"tail": true})).await;
    let open = page["openChoices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["choices"]["id"] == id)
        .expect("choice card in outbox");
    (
        open["sequence"].as_u64().unwrap(),
        open["at"].as_i64().unwrap(),
    )
}

fn tool_result_payload(item: Input) -> (String, String, bool) {
    let Input::Context(DuplexContext::ToolResult {
        id, text, is_error, ..
    }) = item
    else {
        panic!("expected ToolResult context");
    };
    (id, text, is_error)
}

fn owner_request(fx: &Boundary) -> NativeRequest {
    fx.owner
        .services
        .request(
            maka_capabilities::call::Identity::Native,
            tokio_util::sync::CancellationToken::new(),
        )
        .expect("owner request")
}

async fn timestamp_after(shown_at: i64) -> UnixMillis {
    loop {
        let current = crate::owner::now() as i64;
        if current > shown_at {
            return UnixMillis(current);
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

fn parse_tool_error_json(text: &str) -> Value {
    let raw = text.strip_prefix("Tool error: ").unwrap_or(text);
    serde_json::from_str(raw).unwrap_or_else(|err| panic!("expected JSON error ({err}): {text}"))
}

#[tokio::test]
async fn protocol_native_user_transcript_skips_sidecar_and_allows_voice_choices() {
    let settings = MockSettings::new(ready_local_dictation_status(), vec![]);
    let (fx, _session) = setup_fixture(settings.clone()).await;
    let request = owner_request(&fx);

    let caps = adapter(RealtimeProtocol::GeminiLive, false).capabilities();
    assert!(caps.emits_user_transcript);
    let resolved = UserTranscriptCapability::resolve(caps.emits_user_transcript, &request).await;
    assert_eq!(resolved, UserTranscriptCapability::ProtocolNative);
    assert!(resolved.allows_voice_choices());
    assert!(!resolved.uses_sidecar());
    assert_eq!(settings.status_calls.load(Ordering::SeqCst), 0);

    let (mut call, setup) = driver::open(
        &fx.owner,
        &request,
        RealtimeProtocol::GeminiLive,
        "gemini-live".into(),
        false,
        resolved.allows_voice_choices(),
        None,
        Default::default(),
    )
    .await
    .unwrap();
    assert!(setup.tools.iter().any(|t| t.name == "RespondBakaChoice"));

    let (seq, shown_at) = post_choice_card(&mut call, &fx, "native-choice").await;
    let spoken_at = timestamp_after(shown_at).await;
    let (events_tx, events_rx) = mpsc::channel(8);
    let (input_tx, mut input_rx) = mpsc::channel(8);
    events_tx
        .send(Event::Transcript(TranscriptEvent::Finalized {
            id: "u1".into(),
            speaker: CallSpeaker::User,
            start_ms: Some(0),
            text: "Yes, continue".into(),
            interrupted: false,
        }))
        .await
        .unwrap();
    events_tx
        .send(Event::Action(ActionRequest::ToolCall {
            interrupt: 0,
            id: "tc-native".into(),
            name: "RespondBakaChoice".into(),
            arguments: json!({
                "sequence": seq,
                "choiceId": "native-choice",
                "selectedOptionIds": ["yes"]
            }),
        }))
        .await
        .unwrap();
    drop(events_tx);

    driver::drive(
        call,
        &request,
        events_rx,
        mpsc::channel(1).1,
        None,
        input_tx,
        watch::channel(0).1,
        spoken_at,
        ContextSupport::ToolResultOnly,
        None,
    )
    .await
    .unwrap();

    let (id, text, is_error) = tool_result_payload(input_rx.recv().await.unwrap());
    assert_eq!(id, "tc-native");
    assert!(!is_error, "{text}");
    assert_eq!(settings.transcribe_calls.load(Ordering::SeqCst), 0);

    request.finish().await.unwrap();
    fx.shutdown().await;
}

#[tokio::test]
async fn minicpm_without_configured_asr_does_not_offer_respond_baka_choice() {
    let settings = MockSettings::new(unconfigured_dictation_status(), vec![]);
    let (fx, _session) = setup_fixture(settings.clone()).await;
    let request = owner_request(&fx);

    let caps = adapter(RealtimeProtocol::Minicpm, false).capabilities();
    assert!(!caps.emits_user_transcript);
    let resolved = UserTranscriptCapability::resolve(caps.emits_user_transcript, &request).await;
    assert_eq!(resolved, UserTranscriptCapability::Unavailable);
    assert!(!resolved.allows_voice_choices());
    assert!(!resolved.uses_sidecar());
    assert_eq!(settings.status_calls.load(Ordering::SeqCst), 1);

    let (call, setup) = driver::open(
        &fx.owner,
        &request,
        RealtimeProtocol::Minicpm,
        "MiniCPM-o-5.5".into(),
        false,
        resolved.allows_voice_choices(),
        None,
        Default::default(),
    )
    .await
    .unwrap();
    assert!(!setup.tools.iter().any(|t| t.name == "RespondBakaChoice"));
    assert!(setup.tools.iter().any(|t| t.name == "DelegateToMainModel"));
    assert!(setup.system.contains("cannot submit choice cards by voice"));

    call.close().await.unwrap();
    request.finish().await.unwrap();
    fx.shutdown().await;
}

#[tokio::test]
async fn minicpm_with_asr_waits_for_inflight_transcript_and_binds_current_utterance() {
    let settings = MockSettings::new(
        ready_local_dictation_status(),
        vec![TranscribeReply {
            delay: Duration::from_millis(70),
            result: Ok("继续吧，选第一个".into()),
        }],
    );
    let (fx, session) = setup_fixture(settings.clone()).await;
    let request = owner_request(&fx);

    let caps = adapter(RealtimeProtocol::Minicpm, false).capabilities();
    let resolved = UserTranscriptCapability::resolve(caps.emits_user_transcript, &request).await;
    assert!(resolved.allows_voice_choices());
    assert!(resolved.uses_sidecar());
    let target = resolved.into_sidecar_target().expect("sidecar target");

    let (mut call, setup) = driver::open(
        &fx.owner,
        &request,
        RealtimeProtocol::Minicpm,
        "MiniCPM-o-5.5".into(),
        false,
        true,
        None,
        Default::default(),
    )
    .await
    .unwrap();
    assert!(setup.tools.iter().any(|t| t.name == "RespondBakaChoice"));

    let (seq, shown_at) = post_choice_card(&mut call, &fx, "sidecar-choice").await;
    let (events_tx, events_rx) = mpsc::channel(8);
    let (input_tx, mut input_rx) = mpsc::channel(8);
    let (sidecar_tx, sidecar_rx) = mpsc::channel(8);
    let sidecar = SidecarConfig {
        target,
        input_rx: sidecar_rx,
        dropped_turn: Arc::new(AtomicU64::new(0)),
        wait_timeout: Duration::from_secs(2),
        request_timeout: Duration::from_secs(2),
    };

    let drive = tokio::spawn(async move {
        let result = driver::drive(
            call,
            &request,
            events_rx,
            mpsc::channel(1).1,
            None,
            input_tx,
            watch::channel(0).1,
            UnixMillis(shown_at),
            ContextSupport::StandaloneEvent,
            Some(sidecar),
        )
        .await;
        request.finish().await.unwrap();
        result
    });

    // User starts speaking after card is shown; model preemptively invokes RespondBakaChoice while ASR is still InFlight.
    let utterance_at = timestamp_after(shown_at).await;
    sidecar_tx
        .send(SidecarInput::Started {
            turn_id: 1,
            occurred_at: utterance_at,
        })
        .await
        .unwrap();
    events_tx
        .send(Event::Action(ActionRequest::ToolCall {
            interrupt: 0,
            id: "tc-preemptive".into(),
            name: "RespondBakaChoice".into(),
            arguments: json!({
                "sequence": seq,
                "choiceId": "sidecar-choice",
                "selectedOptionIds": ["yes"]
            }),
        }))
        .await
        .unwrap();

    // Audio arrives slightly after the model's tool call, then ASR completes after 70ms.
    tokio::time::sleep(Duration::from_millis(25)).await;
    sidecar_tx
        .send(SidecarInput::Audio {
            turn_id: 1,
            audio: "UklGRg==".into(),
        })
        .await
        .unwrap();

    let (id, text, is_error) = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let item = input_rx.recv().await.unwrap();
            if matches!(item, Input::Context(DuplexContext::ToolResult { .. })) {
                break tool_result_payload(item);
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(id, "tc-preemptive");
    assert!(!is_error, "expected smooth resolution, got: {text}");
    let reply: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(reply["kind"], "resolved", "{reply}");
    assert!(reply["resolution"]["utteranceId"].as_str().is_some());

    // Verify CallSpeaker::User utterance was persisted in durable facts and card is resolved.
    let run_id = {
        let outbox = fx.query("bakaOutbox", json!({"tail": true})).await;
        assert!(
            outbox
                .get("openChoices")
                .and_then(Value::as_array)
                .is_none_or(Vec::is_empty),
            "expected no open choices after resolution: {outbox}"
        );
        fx.owner
            .durable
            .recent_utterances(fx.owner.run_owner(), session.clone(), 0, 10)
            .await
            .unwrap()
    };
    assert!(
        run_id
            .iter()
            .any(|(_, u)| u.speaker == CallSpeaker::User && u.text == "继续吧，选第一个"),
        "expected persisted user utterance: {run_id:?}"
    );

    drop(events_tx);
    drop(sidecar_tx);
    drive.await.unwrap().unwrap();
    fx.shutdown().await;
}

#[tokio::test]
async fn new_user_turn_clears_old_evidence_and_never_reuses_previous_utterance_id() {
    let settings = MockSettings::new(
        ready_local_dictation_status(),
        vec![
            TranscribeReply {
                delay: Duration::ZERO,
                result: Ok("第一轮确认".into()),
            },
            TranscribeReply {
                delay: Duration::ZERO,
                result: Err("Local voice model not loaded".into()),
            },
        ],
    );
    let (fx, _session) = setup_fixture(settings).await;
    let request = owner_request(&fx);

    let target = UserTranscriptCapability::resolve(false, &request)
        .await
        .into_sidecar_target()
        .unwrap();
    let (mut call, _) = driver::open(
        &fx.owner,
        &request,
        RealtimeProtocol::Minicpm,
        "MiniCPM-o-5.5".into(),
        false,
        true,
        None,
        Default::default(),
    )
    .await
    .unwrap();
    let (seq, shown_at) = post_choice_card(&mut call, &fx, "stale-guard").await;

    let (events_tx, events_rx) = mpsc::channel(8);
    let (input_tx, mut input_rx) = mpsc::channel(8);
    let (sidecar_tx, sidecar_rx) = mpsc::channel(8);
    let sidecar = SidecarConfig {
        target,
        input_rx: sidecar_rx,
        dropped_turn: Arc::new(AtomicU64::new(0)),
        wait_timeout: Duration::from_secs(2),
        request_timeout: Duration::from_secs(2),
    };

    let drive = tokio::spawn(async move {
        let result = driver::drive(
            call,
            &request,
            events_rx,
            mpsc::channel(1).1,
            None,
            input_tx,
            watch::channel(0).1,
            UnixMillis(shown_at),
            ContextSupport::StandaloneEvent,
            Some(sidecar),
        )
        .await;
        request.finish().await.unwrap();
        result
    });

    // Turn 1 succeeds and establishes Ready(f1).
    let t1 = timestamp_after(shown_at).await;
    sidecar_tx
        .send(SidecarInput::Started {
            turn_id: 1,
            occurred_at: t1,
        })
        .await
        .unwrap();
    sidecar_tx
        .send(SidecarInput::Audio {
            turn_id: 1,
            audio: "UklGRg==".into(),
        })
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(40)).await;

    // Turn 2 starts -> MUST clear turn 1's evidence immediately. Turn 2 fails ASR.
    let t2 = timestamp_after(t1.0).await;
    sidecar_tx
        .send(SidecarInput::Started {
            turn_id: 2,
            occurred_at: t2,
        })
        .await
        .unwrap();
    sidecar_tx
        .send(SidecarInput::Audio {
            turn_id: 2,
            audio: "UklGRg==".into(),
        })
        .await
        .unwrap();
    events_tx
        .send(Event::Action(ActionRequest::ToolCall {
            interrupt: 0,
            id: "tc-turn2".into(),
            name: "RespondBakaChoice".into(),
            arguments: json!({
                "sequence": seq,
                "choiceId": "stale-guard",
                "selectedOptionIds": ["yes"]
            }),
        }))
        .await
        .unwrap();

    let (id, text, is_error) = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let item = input_rx.recv().await.unwrap();
            if matches!(item, Input::Context(DuplexContext::ToolResult { .. })) {
                break tool_result_payload(item);
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(id, "tc-turn2");
    assert!(is_error, "must reject instead of binding turn 1: {text}");
    let err = parse_tool_error_json(&text);
    assert_eq!(err["error"], "sidecar_asr_failed");
    assert!(
        err["reason"]
            .as_str()
            .unwrap()
            .contains("Local voice model not loaded")
    );
    assert_eq!(err["retryable"], false);

    // Card must remain unresolved in outbox.
    let outbox = fx.query("bakaOutbox", json!({"tail": true})).await;
    assert_eq!(outbox["openChoices"].as_array().unwrap().len(), 1);

    drop(events_tx);
    drop(sidecar_tx);
    drive.await.unwrap().unwrap();
    fx.shutdown().await;
}

#[tokio::test]
async fn sidecar_asr_error_timeout_and_empty_keep_call_alive_with_actionable_ax() {
    let settings = MockSettings::new(
        ready_local_dictation_status(),
        vec![
            // Turn 1: service failure
            TranscribeReply {
                delay: Duration::ZERO,
                result: Err("Transcription authentication failed".into()),
            },
            // Turn 2: slow beyond wait_timeout -> sidecar_asr_timeout
            TranscribeReply {
                delay: Duration::from_millis(300),
                result: Ok("迟到的文本".into()),
            },
            // Turn 3: empty transcript -> empty_user_transcript
            TranscribeReply {
                delay: Duration::ZERO,
                result: Ok("   ".into()),
            },
            // Turn 4: recovers cleanly on next utterance -> resolves card!
            TranscribeReply {
                delay: Duration::ZERO,
                result: Ok("确认继续".into()),
            },
        ],
    );
    let (fx, _session) = setup_fixture(settings).await;
    let request = owner_request(&fx);

    let target = UserTranscriptCapability::resolve(false, &request)
        .await
        .into_sidecar_target()
        .unwrap();
    let (mut call, _) = driver::open(
        &fx.owner,
        &request,
        RealtimeProtocol::Minicpm,
        "MiniCPM-o-5.5".into(),
        false,
        true,
        None,
        Default::default(),
    )
    .await
    .unwrap();
    let (seq, shown_at) = post_choice_card(&mut call, &fx, "ax-matrix").await;

    let (events_tx, events_rx) = mpsc::channel(16);
    let (input_tx, mut input_rx) = mpsc::channel(16);
    let (sidecar_tx, sidecar_rx) = mpsc::channel(16);
    let sidecar = SidecarConfig {
        target,
        input_rx: sidecar_rx,
        dropped_turn: Arc::new(AtomicU64::new(0)),
        wait_timeout: Duration::from_millis(80),
        request_timeout: Duration::from_secs(2),
    };

    let drive = tokio::spawn(async move {
        let result = driver::drive(
            call,
            &request,
            events_rx,
            mpsc::channel(1).1,
            None,
            input_tx,
            watch::channel(0).1,
            UnixMillis(shown_at),
            ContextSupport::StandaloneEvent,
            Some(sidecar),
        )
        .await;
        request.finish().await.unwrap();
        result
    });

    async fn next_tool_result(rx: &mut mpsc::Receiver<Input>) -> (String, String, bool) {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let item = rx.recv().await.unwrap();
                if matches!(item, Input::Context(DuplexContext::ToolResult { .. })) {
                    break tool_result_payload(item);
                }
            }
        })
        .await
        .unwrap()
    }

    // 1) Service failure -> sidecar_asr_failed
    let ts1 = timestamp_after(shown_at).await;
    sidecar_tx
        .send(SidecarInput::Started {
            turn_id: 1,
            occurred_at: ts1,
        })
        .await
        .unwrap();
    sidecar_tx
        .send(SidecarInput::Audio {
            turn_id: 1,
            audio: "UklGRg==".into(),
        })
        .await
        .unwrap();
    events_tx
        .send(Event::Action(ActionRequest::ToolCall {
            interrupt: 0,
            id: "tc-err".into(),
            name: "RespondBakaChoice".into(),
            arguments: json!({"sequence": seq, "choiceId": "ax-matrix", "selectedOptionIds": ["yes"]}),
        }))
        .await
        .unwrap();
    let (id, text, is_error) = next_tool_result(&mut input_rx).await;
    assert_eq!(id, "tc-err");
    assert!(is_error);
    let err1 = parse_tool_error_json(&text);
    assert_eq!(err1["error"], "sidecar_asr_failed");
    assert!(
        err1["reason"]
            .as_str()
            .unwrap()
            .contains("authentication failed")
    );
    assert!(err1["action"].as_str().unwrap().contains("UI"));
    assert_eq!(err1["retryable"], false);

    // 2) Timeout while waiting on slow ASR -> sidecar_asr_timeout (call stays alive!)
    let ts2 = timestamp_after(ts1.0).await;
    sidecar_tx
        .send(SidecarInput::Started {
            turn_id: 2,
            occurred_at: ts2,
        })
        .await
        .unwrap();
    sidecar_tx
        .send(SidecarInput::Audio {
            turn_id: 2,
            audio: "UklGRg==".into(),
        })
        .await
        .unwrap();
    events_tx
        .send(Event::Action(ActionRequest::ToolCall {
            interrupt: 0,
            id: "tc-timeout".into(),
            name: "RespondBakaChoice".into(),
            arguments: json!({"sequence": seq, "choiceId": "ax-matrix", "selectedOptionIds": ["yes"]}),
        }))
        .await
        .unwrap();
    let (id, text, is_error) = next_tool_result(&mut input_rx).await;
    assert_eq!(id, "tc-timeout");
    assert!(is_error);
    let err2 = parse_tool_error_json(&text);
    assert_eq!(err2["error"], "sidecar_asr_timeout");
    assert!(err2["action"].as_str().unwrap().contains("UI"));
    assert_eq!(err2["retryable"], false);

    // 3) Empty transcript -> empty_user_transcript
    let ts3 = timestamp_after(ts2.0).await;
    sidecar_tx
        .send(SidecarInput::Started {
            turn_id: 3,
            occurred_at: ts3,
        })
        .await
        .unwrap();
    sidecar_tx
        .send(SidecarInput::Audio {
            turn_id: 3,
            audio: "UklGRg==".into(),
        })
        .await
        .unwrap();
    events_tx
        .send(Event::Action(ActionRequest::ToolCall {
            interrupt: 0,
            id: "tc-empty".into(),
            name: "RespondBakaChoice".into(),
            arguments: json!({"sequence": seq, "choiceId": "ax-matrix", "selectedOptionIds": ["yes"]}),
        }))
        .await
        .unwrap();
    let (id, text, is_error) = next_tool_result(&mut input_rx).await;
    assert_eq!(id, "tc-empty");
    assert!(is_error);
    let err3 = parse_tool_error_json(&text);
    assert_eq!(err3["error"], "empty_user_transcript");
    assert!(err3["action"].as_str().unwrap().contains("UI"));
    assert_eq!(err3["retryable"], false);

    // 4) Call is still alive and recovers cleanly on the next valid utterance!
    let ts4 = timestamp_after(ts3.0).await;
    sidecar_tx
        .send(SidecarInput::Started {
            turn_id: 4,
            occurred_at: ts4,
        })
        .await
        .unwrap();
    sidecar_tx
        .send(SidecarInput::Audio {
            turn_id: 4,
            audio: "UklGRg==".into(),
        })
        .await
        .unwrap();
    events_tx
        .send(Event::Action(ActionRequest::ToolCall {
            interrupt: 0,
            id: "tc-recover".into(),
            name: "RespondBakaChoice".into(),
            arguments: json!({"sequence": seq, "choiceId": "ax-matrix", "selectedOptionIds": ["yes"]}),
        }))
        .await
        .unwrap();
    let (id, text, is_error) = next_tool_result(&mut input_rx).await;
    assert_eq!(id, "tc-recover");
    assert!(
        !is_error,
        "expected recovery after transient failures: {text}"
    );
    let ok: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(ok["kind"], "resolved", "{ok}");

    drop(events_tx);
    drop(sidecar_tx);
    drive.await.unwrap().unwrap();
    fx.shutdown().await;
}

#[tokio::test]
async fn minicpm_with_implicit_cloud_resolved_but_no_explicit_policy_target_disables_sidecar() {
    let implicit_cloud = json!({
        "revision": 2,
        "policy": { "target": null },
        "resolved": {
            "connectionId": "openai-chat",
            "basis": { "connectionId": "openai-chat", "revision": 3 },
            "protocol": "openai_audio_transcriptions",
            "model": "whisper-1",
            "ready": true
        }
    });
    let settings = MockSettings::new(implicit_cloud, vec![]);
    let (fx, _session) = setup_fixture(settings.clone()).await;
    let request = owner_request(&fx);

    let caps = adapter(RealtimeProtocol::Minicpm, false).capabilities();
    let resolved = UserTranscriptCapability::resolve(caps.emits_user_transcript, &request).await;
    assert_eq!(resolved, UserTranscriptCapability::Unavailable);
    assert!(!resolved.allows_voice_choices());
    assert!(!resolved.uses_sidecar());
    assert_eq!(settings.status_calls.load(Ordering::SeqCst), 1);

    let (call, setup) = driver::open(
        &fx.owner,
        &request,
        RealtimeProtocol::Minicpm,
        "MiniCPM-o-5.5".into(),
        false,
        resolved.allows_voice_choices(),
        None,
        Default::default(),
    )
    .await
    .unwrap();
    assert!(!setup.tools.iter().any(|t| t.name == "RespondBakaChoice"));
    call.close().await.unwrap();
    request.finish().await.unwrap();
    fx.shutdown().await;
}

#[tokio::test]
async fn waiting_for_turn_1_rejects_old_choice_when_turn_2_preempts_and_finishes() {
    let settings = MockSettings::new(
        ready_local_dictation_status(),
        vec![
            // Turn 1 takes longer while Turn 2 arrives and completes fast.
            TranscribeReply {
                delay: Duration::from_millis(250),
                result: Ok("选第一个".into()),
            },
            TranscribeReply {
                delay: Duration::from_millis(10),
                result: Ok("等等，取消吧".into()),
            },
        ],
    );
    let (fx, _session) = setup_fixture(settings).await;
    let request = owner_request(&fx);

    let target = UserTranscriptCapability::resolve(false, &request)
        .await
        .into_sidecar_target()
        .unwrap();
    let (mut call, _) = driver::open(
        &fx.owner,
        &request,
        RealtimeProtocol::Minicpm,
        "MiniCPM-o-5.5".into(),
        false,
        true,
        None,
        Default::default(),
    )
    .await
    .unwrap();
    let (seq, shown_at) = post_choice_card(&mut call, &fx, "superseded-guard").await;

    let (events_tx, events_rx) = mpsc::channel(8);
    let (input_tx, mut input_rx) = mpsc::channel(8);
    let (sidecar_tx, sidecar_rx) = mpsc::channel(8);
    let sidecar = SidecarConfig {
        target,
        input_rx: sidecar_rx,
        dropped_turn: Arc::new(AtomicU64::new(0)),
        wait_timeout: Duration::from_secs(2),
        request_timeout: Duration::from_secs(2),
    };

    let drive = tokio::spawn(async move {
        let result = driver::drive(
            call,
            &request,
            events_rx,
            mpsc::channel(1).1,
            None,
            input_tx,
            watch::channel(0).1,
            UnixMillis(shown_at),
            ContextSupport::StandaloneEvent,
            Some(sidecar),
        )
        .await;
        request.finish().await.unwrap();
        result
    });

    // Turn 1 starts & model preemptively invokes RespondBakaChoice for turn 1.
    let t1 = timestamp_after(shown_at).await;
    sidecar_tx
        .send(SidecarInput::Started {
            turn_id: 1,
            occurred_at: t1,
        })
        .await
        .unwrap();
    sidecar_tx
        .send(SidecarInput::Audio {
            turn_id: 1,
            audio: "UklGRg==".into(),
        })
        .await
        .unwrap();
    events_tx
        .send(Event::Action(ActionRequest::ToolCall {
            interrupt: 0,
            id: "tc-turn1".into(),
            name: "RespondBakaChoice".into(),
            arguments: json!({
                "sequence": seq,
                "choiceId": "superseded-guard",
                "selectedOptionIds": ["yes"]
            }),
        }))
        .await
        .unwrap();

    // While waiting on turn 1, user interrupts with turn 2 which finishes quickly.
    tokio::time::sleep(Duration::from_millis(20)).await;
    let t2 = timestamp_after(t1.0).await;
    sidecar_tx
        .send(SidecarInput::Started {
            turn_id: 2,
            occurred_at: t2,
        })
        .await
        .unwrap();
    sidecar_tx
        .send(SidecarInput::Audio {
            turn_id: 2,
            audio: "UklGRg==".into(),
        })
        .await
        .unwrap();

    let (id, text, is_error) = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let item = input_rx.recv().await.unwrap();
            if matches!(item, Input::Context(DuplexContext::ToolResult { .. })) {
                break tool_result_payload(item);
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(id, "tc-turn1");
    assert!(is_error, "must reject superseded turn 1 call: {text}");
    let err = parse_tool_error_json(&text);
    assert_eq!(err["error"], "user_utterance_superseded");
    assert_eq!(err["retryable"], false);

    // Choice card must NOT have been submitted using turn 2's utterance.
    let outbox = fx.query("bakaOutbox", json!({"tail": true})).await;
    assert_eq!(outbox["openChoices"].as_array().unwrap().len(), 1);

    drop(events_tx);
    drop(sidecar_tx);
    drive.await.unwrap().unwrap();
    fx.shutdown().await;
}

#[tokio::test]
async fn missing_start_dropped_turn_and_closed_channel_fail_safely_without_reusing_stale_evidence()
{
    let settings = MockSettings::new(
        ready_local_dictation_status(),
        vec![TranscribeReply {
            delay: Duration::ZERO,
            result: Ok("第一轮确认".into()),
        }],
    );
    let (fx, _session) = setup_fixture(settings).await;
    let request = owner_request(&fx);

    let target = UserTranscriptCapability::resolve(false, &request)
        .await
        .into_sidecar_target()
        .unwrap();
    let (mut call, _) = driver::open(
        &fx.owner,
        &request,
        RealtimeProtocol::Minicpm,
        "MiniCPM-o-5.5".into(),
        false,
        true,
        None,
        Default::default(),
    )
    .await
    .unwrap();
    let (seq, shown_at) = post_choice_card(&mut call, &fx, "transport-safety").await;

    let (events_tx, events_rx) = mpsc::channel(16);
    let (input_tx, mut input_rx) = mpsc::channel(16);
    let (sidecar_tx, sidecar_rx) = mpsc::channel(16);
    let dropped_turn = Arc::new(AtomicU64::new(0));
    let sidecar = SidecarConfig {
        target,
        input_rx: sidecar_rx,
        dropped_turn: dropped_turn.clone(),
        wait_timeout: Duration::from_secs(2),
        request_timeout: Duration::from_secs(2),
    };

    let drive = tokio::spawn(async move {
        let result = driver::drive(
            call,
            &request,
            events_rx,
            mpsc::channel(1).1,
            None,
            input_tx,
            watch::channel(0).1,
            UnixMillis(shown_at),
            ContextSupport::StandaloneEvent,
            Some(sidecar),
        )
        .await;
        request.finish().await.unwrap();
        result
    });

    async fn next_result(rx: &mut mpsc::Receiver<Input>) -> (String, String, bool) {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let item = rx.recv().await.unwrap();
                if matches!(item, Input::Context(DuplexContext::ToolResult { .. })) {
                    break tool_result_payload(item);
                }
            }
        })
        .await
        .unwrap()
    }

    // 1) Turn 1 succeeds and produces Ready(f1).
    let t1 = timestamp_after(shown_at).await;
    sidecar_tx
        .send(SidecarInput::Started {
            turn_id: 1,
            occurred_at: t1,
        })
        .await
        .unwrap();
    sidecar_tx
        .send(SidecarInput::Audio {
            turn_id: 1,
            audio: "UklGRg==".into(),
        })
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(40)).await;

    // 2) Turn 2 start was dropped (queue overflow): dropped_turn=2 must invalidate turn 1 Ready.
    dropped_turn.store(2, Ordering::Release);
    events_tx
        .send(Event::Action(ActionRequest::ToolCall {
            interrupt: 0,
            id: "tc-dropped".into(),
            name: "RespondBakaChoice".into(),
            arguments: json!({
                "sequence": seq,
                "choiceId": "transport-safety",
                "selectedOptionIds": ["yes"]
            }),
        }))
        .await
        .unwrap();
    let (id, text, is_error) = next_result(&mut input_rx).await;
    assert_eq!(id, "tc-dropped");
    assert!(is_error);
    assert_eq!(parse_tool_error_json(&text)["error"], "sidecar_asr_failed");

    // 3) Turn 3 Audio arrives without Started -> must NOT fabricate occurred_at; returns sidecar_asr_failed.
    sidecar_tx
        .send(SidecarInput::Audio {
            turn_id: 3,
            audio: "UklGRg==".into(),
        })
        .await
        .unwrap();
    events_tx
        .send(Event::Action(ActionRequest::ToolCall {
            interrupt: 0,
            id: "tc-no-start".into(),
            name: "RespondBakaChoice".into(),
            arguments: json!({
                "sequence": seq,
                "choiceId": "transport-safety",
                "selectedOptionIds": ["yes"]
            }),
        }))
        .await
        .unwrap();
    let (id, text, is_error) = next_result(&mut input_rx).await;
    assert_eq!(id, "tc-no-start");
    assert!(is_error);
    let err3 = parse_tool_error_json(&text);
    assert_eq!(err3["error"], "sidecar_asr_failed");
    assert!(err3["reason"].as_str().unwrap().contains("start timestamp"));

    // 4) Turn 4 starts, then sidecar channel closes unexpectedly -> must report sidecar_asr_failed (not empty_user_transcript).
    let t4 = timestamp_after(t1.0).await;
    sidecar_tx
        .send(SidecarInput::Started {
            turn_id: 4,
            occurred_at: t4,
        })
        .await
        .unwrap();
    drop(sidecar_tx);
    events_tx
        .send(Event::Action(ActionRequest::ToolCall {
            interrupt: 0,
            id: "tc-closed".into(),
            name: "RespondBakaChoice".into(),
            arguments: json!({
                "sequence": seq,
                "choiceId": "transport-safety",
                "selectedOptionIds": ["yes"]
            }),
        }))
        .await
        .unwrap();
    let (id, text, is_error) = next_result(&mut input_rx).await;
    assert_eq!(id, "tc-closed");
    assert!(is_error);
    let err4 = parse_tool_error_json(&text);
    assert_eq!(err4["error"], "sidecar_asr_failed");
    assert!(err4["reason"].as_str().unwrap().contains("channel closed"));

    drop(events_tx);
    drive.await.unwrap().unwrap();
    fx.shutdown().await;
}

#[tokio::test]
async fn sidecar_speech_and_typed_text_interleave_preserves_evidence_attribution() {
    use maka_agent_api::contract::BakaOutboxRead;
    use tokio::sync::oneshot;

    let settings = MockSettings::new(
        ready_local_dictation_status(),
        vec![
            // Turn 1 sidecar ASR (after initial typed message)
            TranscribeReply {
                delay: Duration::from_millis(20),
                result: Ok("confirm by voice".into()),
            },
            // Turn 2 sidecar ASR (slow, superseded by a newer typed message while in flight)
            TranscribeReply {
                delay: Duration::from_millis(160),
                result: Ok("earlier spoken turn".into()),
            },
        ],
    );
    let (fx, session) = setup_fixture(settings).await;
    let request = owner_request(&fx);

    let caps = adapter(RealtimeProtocol::Minicpm, false).capabilities();
    let resolved = UserTranscriptCapability::resolve(caps.emits_user_transcript, &request).await;
    assert!(resolved.allows_voice_choices());
    let target = resolved.into_sidecar_target().expect("sidecar target");

    let (mut call, _) = driver::open(
        &fx.owner,
        &request,
        RealtimeProtocol::Minicpm,
        "MiniCPM-o-5.5".into(),
        false,
        true,
        None,
        Default::default(),
    )
    .await
    .unwrap();
    let call_id = call.execution().run_id;

    let (seq1, shown1) = post_choice_card(&mut call, &fx, "typed-first").await;
    let (seq2, _) = post_choice_card(&mut call, &fx, "speech-after-type").await;
    let (seq3, _) = post_choice_card(&mut call, &fx, "typed-over-inflight").await;

    let (events_tx, events_rx) = mpsc::channel(16);
    let (typed_tx, typed_rx) = mpsc::channel(16);
    let (input_tx, mut input_rx) = mpsc::channel(16);
    let (sidecar_tx, sidecar_rx) = mpsc::channel(16);
    let sidecar = SidecarConfig {
        target,
        input_rx: sidecar_rx,
        dropped_turn: Arc::new(AtomicU64::new(0)),
        wait_timeout: Duration::from_secs(2),
        request_timeout: Duration::from_secs(2),
    };

    let drive = tokio::spawn(async move {
        let result = driver::drive(
            call,
            &request,
            events_rx,
            mpsc::channel(1).1,
            Some(typed_rx),
            input_tx,
            watch::channel(0).1,
            UnixMillis(shown1),
            ContextSupport::StandaloneEvent,
            Some(sidecar),
        )
        .await;
        request.finish().await.unwrap();
        result
    });

    // Helper to wait for the next ToolResult while ignoring Background / UserText context frames.
    async fn next_tool_result(rx: &mut mpsc::Receiver<Input>) -> (String, String, bool) {
        loop {
            match tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .expect("timed out waiting for tool result")
                .expect("input channel closed")
            {
                Input::Context(DuplexContext::ToolResult {
                    id, text, is_error, ..
                }) => {
                    return (id, text, is_error);
                }
                _ => continue,
            }
        }
    }

    // 1. User types FIRST before any sidecar speech. Must NOT advance sidecar turn_id.
    let (reply1, outcome1) = oneshot::channel();
    typed_tx
        .send(driver::TypedText {
            text: "confirm option A".into(),
            reply: reply1,
        })
        .await
        .unwrap();
    outcome1.await.unwrap().unwrap();

    events_tx
        .send(Event::Action(ActionRequest::ToolCall {
            interrupt: 0,
            id: "tc-1".into(),
            name: "RespondBakaChoice".into(),
            arguments: json!({
                "sequence": seq1,
                "choiceId": "typed-first",
                "selectedOptionIds": ["yes"]
            }),
        }))
        .await
        .unwrap();
    let (id1, text1, err1) = next_tool_result(&mut input_rx).await;
    assert_eq!(id1, "tc-1");
    assert!(
        !err1,
        "expected typed text evidence to confirm card 1: {text1}"
    );
    let res1: Value = serde_json::from_str(&text1).unwrap();
    assert_eq!(res1["kind"], "resolved");
    let utt1 = res1["resolution"]["utteranceId"]
        .as_str()
        .unwrap()
        .to_owned();

    // 2. Subsequent sidecar speech turn_id=1 must be accepted (not rejected as stale) and confirm card 2.
    let t1 = timestamp_after(shown1).await;
    sidecar_tx
        .send(SidecarInput::Started {
            turn_id: 1,
            occurred_at: t1,
        })
        .await
        .unwrap();
    sidecar_tx
        .send(SidecarInput::Audio {
            turn_id: 1,
            audio: "UklGRg==".into(),
        })
        .await
        .unwrap();
    events_tx
        .send(Event::Action(ActionRequest::ToolCall {
            interrupt: 0,
            id: "tc-2".into(),
            name: "RespondBakaChoice".into(),
            arguments: json!({
                "sequence": seq2,
                "choiceId": "speech-after-type",
                "selectedOptionIds": ["yes"]
            }),
        }))
        .await
        .unwrap();
    let (id2, text2, err2) = next_tool_result(&mut input_rx).await;
    assert_eq!(id2, "tc-2");
    assert!(!err2, "expected sidecar turn 1 to confirm card 2: {text2}");
    let res2: Value = serde_json::from_str(&text2).unwrap();
    assert_eq!(res2["kind"], "resolved");
    let utt2 = res2["resolution"]["utteranceId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(utt2, utt1);

    // 3. Sidecar speech turn_id=2 starts (slow ASR), then user types before ASR finishes.
    //    Card 3 must resolve using the newer typed evidence (not turn 2).
    let t2 = timestamp_after(t1.0).await;
    sidecar_tx
        .send(SidecarInput::Started {
            turn_id: 2,
            occurred_at: t2,
        })
        .await
        .unwrap();
    sidecar_tx
        .send(SidecarInput::Audio {
            turn_id: 2,
            audio: "UklGRg==".into(),
        })
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    let (reply2, outcome2) = oneshot::channel();
    typed_tx
        .send(driver::TypedText {
            text: "actually confirm typed".into(),
            reply: reply2,
        })
        .await
        .unwrap();
    outcome2.await.unwrap().unwrap();

    events_tx
        .send(Event::Action(ActionRequest::ToolCall {
            interrupt: 0,
            id: "tc-3".into(),
            name: "RespondBakaChoice".into(),
            arguments: json!({
                "sequence": seq3,
                "choiceId": "typed-over-inflight",
                "selectedOptionIds": ["no"]
            }),
        }))
        .await
        .unwrap();
    let (id3, text3, err3) = next_tool_result(&mut input_rx).await;
    assert_eq!(id3, "tc-3");
    assert!(
        !err3,
        "expected newer typed text to confirm card 3: {text3}"
    );
    let res3: Value = serde_json::from_str(&text3).unwrap();
    assert_eq!(res3["kind"], "resolved");
    let utt3 = res3["resolution"]["utteranceId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(utt3, utt2);
    assert_ne!(utt3, utt1);

    // Wait for late turn 2 ASR to finish and close cleanly; verify all utterances persisted.
    tokio::time::sleep(Duration::from_millis(220)).await;
    drop(sidecar_tx);
    drop(typed_tx);
    drop(events_tx);
    drive.await.unwrap().unwrap();

    let outbox = fx
        .owner
        .baka_outbox(&BakaOutboxRead {
            session_id: Some(session),
            call_id: Some(call_id),
            after: 0,
            before: None,
            tail: false,
            limit: 20,
        })
        .await
        .unwrap();
    let texts: Vec<&str> = outbox
        .utterances
        .iter()
        .filter(|u| u.speaker == CallSpeaker::User)
        .map(|u| u.text.as_str())
        .collect();
    assert!(texts.contains(&"confirm option A"), "{texts:?}");
    assert!(texts.contains(&"confirm by voice"), "{texts:?}");
    assert!(texts.contains(&"actually confirm typed"), "{texts:?}");
    assert!(texts.contains(&"earlier spoken turn"), "{texts:?}");
    fx.shutdown().await;
}
