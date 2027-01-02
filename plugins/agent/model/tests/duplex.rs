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
use base64::{Engine as _, engine::general_purpose::STANDARD};
use maka_model::{
    ToolDefinition,
    duplex::{gemini_live::GeminiLive, minicpm_omni_fc::MiniCpmOmniFc, openai_live::OpenAiLive, *},
};
use serde_json::{Value, json};

fn setup() -> Setup {
    let tools = ["z", "add"]
        .into_iter()
        .map(|name| ToolDefinition {
            provider: None,
            name: name.into(),
            description: "tool".into(),
            input_schema: json!({"type":"object"}),
            freeform: None,
            output_schema: None,
        })
        .collect();
    Setup {
        interrupt: Default::default(),
        model: "live".into(),
        system: "voice".into(),
        tools,
        bootstrap: Bootstrap {
            pinned: "dynamic".into(),
            ..Default::default()
        },
    }
}
fn media() -> Media {
    Media {
        audio: vec![0; 64000],
        jpeg: Some(vec![255, 216, 255, 217]),
        force_listen: true,
    }
}
fn result(id: &str) -> Context {
    Context::ToolResult {
        id: id.into(),
        text: "计算结果为十五。".into(),
        is_error: false,
        background: None,
    }
}

#[test]
fn fc_commit_barrier_late_audio_and_static_prefix() {
    let mut a = MiniCpmOmniFc::default();
    let head = a.open(setup()).unwrap();
    assert_eq!(
        head["payload"]["system"]["tools"][0]["function"]["name"],
        "add"
    );
    assert!(!head.to_string().contains("dynamic"));
    let mut second = setup();
    second.bootstrap.pinned = "other".into();
    second.tools.reverse();
    assert_eq!(head, MiniCpmOmniFc::default().open(second).unwrap());
    assert!(a.push_media(media()).is_err());
    let dynamic = a.receive(json!({"type":"session.created"})).unwrap();
    assert_eq!(dynamic.send[0]["type"], "input.standalone_event");
    assert_eq!(dynamic.send[0]["content"], "dynamic");
    let mut initial = media();
    initial.force_listen = false;
    let frame = a.push_media(initial).unwrap();
    let input = &frame.send[0]["input"];
    assert_eq!(input["video_frames"].as_array().unwrap().len(), 1);
    assert_eq!(
        STANDARD
            .decode(input["audio_base64"].as_str().unwrap())
            .unwrap()
            .len(),
        64000
    );
    a.receive(json!({"type":"response.unit.started","input_id":"u0","unit_index":0}))
        .unwrap();
    let done = json!({"type":"response.tool_call.done","unit_index":0,"tool_call_id":"tc_000001","call":{"name":"add","arguments":{"a":7,"b":8}}});
    assert!(a.receive(done.clone()).unwrap().events.is_empty());
    assert!(a.append_context(result("tc_000001")).is_err());
    let committed = a
        .receive(json!({"type":"response.unit.committed","unit_index":0}))
        .unwrap();
    assert_eq!(
        committed.events,
        [Event::Action(ActionRequest::ToolCall {
            interrupt: 0,
            id: "tc_000001".into(),
            name: "add".into(),
            arguments: json!({"a":7,"b":8})
        })]
    );
    let late = json!({"type":"response.spoken.delta","unit_index":0,"audio":"AACAPw==","sample_rate":24000});
    assert_eq!(
        a.receive(late.clone()).unwrap().events,
        [Event::BakaAudio {
            output: Output::Fc {
                generation: 0,
                unit: 0
            },
            bytes: 1f32.to_le_bytes().to_vec()
        }]
    );
    assert_eq!(
        a.append_context(result("tc_000001")).unwrap().send,
        [
            json!({"type":"input.tool_result","tool_call_id":"tc_000001","content":"计算结果为十五。"})
        ]
    );
    assert!(a.append_context(result("tc_000001")).is_err());
    assert!(a.receive(done.clone()).unwrap().events.is_empty());
    assert_eq!(
        a.report_playout(Playout {
            output: Output::Fc {
                generation: 0,
                unit: 0
            },
            transcript_id: None,
            from_ms: 0,
            through_ms: 100,
            state: Playback::Interrupted,
            aligned_prefix: None,
        })
        .events,
        [Event::StopAudio]
    );
    for _ in 0..2 {
        assert_eq!(
            a.push_media(media()).unwrap().send[0]["input"]["force_listen"],
            true
        );
    }
    let ack=a.receive(json!({"type":"response.unit.started","input_id":"u1","unit_index":1,"tool_events":[{"type":"tool_result","tool_call_id":"tc_000001"}]})).unwrap();
    assert!(
        matches!(&ack.events[0],Event::ActivityHint(ActivityHint::UnitStarted{unit:1,tool_events,..}) if tool_events[0]["tool_call_id"]=="tc_000001")
    );
    assert!(a.receive(late).unwrap().events.is_empty());
    // Begin drain while units 1 and 2 are still uncommitted: must wait for commits before session.close.
    let draining = a.begin_drain().unwrap();
    assert!(draining.send.is_empty());
    assert!(draining.signals.is_empty());
    assert!(a.push_media(media()).is_err());
    let u1 = a
        .receive(json!({"type":"response.unit.committed","unit_index":1}))
        .unwrap();
    assert!(u1.signals.is_empty());
    let u2 = a
        .receive(json!({"type":"response.unit.committed","unit_index":2}))
        .unwrap();
    assert_eq!(u2.send, [json!({"type":"session.close"})]);
    assert!(u2.signals.is_empty());

    let mut fresh = setup();
    fresh.bootstrap = Bootstrap {
        digest: "new".into(),
        ..Default::default()
    };
    assert_eq!(a.open(fresh).unwrap(), head);
    let next = a.receive(json!({"type":"session.created"})).unwrap();
    assert!(next.send[0]["content"].as_str().unwrap().contains("new"));
    a.push_media(media()).unwrap();
    a.receive(done).unwrap();
    let next = a
        .receive(json!({"type":"response.unit.committed","unit_index":0}))
        .unwrap();
    assert!(
        matches!(&next.events[0],Event::Action(ActionRequest::ToolCall{id,..}) if id=="tc_000001")
    );
    assert_eq!(
        a.append_context(result("tc_000001")).unwrap().send[0]["tool_call_id"],
        "tc_000001"
    );
}

#[test]
fn client_delegation_and_provable_playout() {
    let mut a = OpenAiLive::default();
    let start = a.open(setup()).unwrap();
    assert_eq!(start["session"]["delegation"]["type"], "client");
    a.receive(json!({"type":"session.started"})).unwrap();
    a.receive(
        json!({"type":"session.input_transcript.delta","delta":"查一下","start_ms":0,"end_ms":890}),
    )
    .unwrap();
    let batch=a.receive(json!({"type":"session.delegation.created","offset_ms":900,"delegation":{"id":"d","target":"client"}})).unwrap();
    assert_eq!(
        batch.events,
        [
            Event::Transcript(TranscriptEvent::Finalized {
                id: "user:0".into(),
                start_ms: Some(0),
                speaker: CallSpeaker::User,
                text: "查一下".into(),
                interrupted: false
            }),
            Event::Action(ActionRequest::Delegation {
                id: "d".into(),
                offset_ms: 900,
                message: Some("查一下".into()),
            })
        ]
    );
    for (c, kind) in [
        (
            Context::Thinking {
                id: "d".into(),
                text: "查".into(),
            },
            "session.thinking.append",
        ),
        (
            Context::Commentary {
                id: "d".into(),
                text: "好".into(),
            },
            "session.commentary.append",
        ),
    ] {
        let b = a.append_context(c).unwrap();
        assert_eq!(b.send[0]["type"], kind);
        assert_eq!(b.send[0]["delegation_id"], "d");
    }
    for (start, end, text) in [(900, 1100, "前半句"), (1100, 1800, "不应该听到")] {
        a.receive(json!({"type":"session.output_transcript.delta","start_ms":start,"end_ms":end,"delta":text})).unwrap();
    }
    assert_eq!(
        a.report_playout(Playout {
            output: Output::Stream("baka:0".into()),
            transcript_id: None,
            from_ms: 900,
            through_ms: 1120,
            state: Playback::Interrupted,
            aligned_prefix: None,
        })
        .events,
        [
            Event::StopAudio,
            Event::Transcript(TranscriptEvent::Finalized {
                id: "baka:0".into(),
                start_ms: Some(900),
                speaker: CallSpeaker::Baka,
                text: "前半句".into(),
                interrupted: true
            })
        ]
    );
}

#[test]
fn gemini_reconnect_and_results() {
    let mut a = GeminiLive::default();
    let create = a.open(setup()).unwrap();
    assert_eq!(create["input_mode"], "silent");
    assert_eq!(a.capabilities().context, ContextSupport::ToolResultOnly);
    a.receive(json!({"event_type":"interaction.created","interaction_id":"abc"}))
        .unwrap();
    assert!(
        a.append_context(Context::Background("context".into()))
            .is_err()
    );
    a.receive(
        json!({"event_type":"output.transcript.start","source":"user","transcript_id":"user"}),
    )
    .unwrap();
    for (kind, text) in [("interim", "不"), ("final", "继续")] {
        a.receive(json!({"event_type":"output.transcript.delta","transcript_id":"user","transcription_type":kind,"text":text})).unwrap();
    }
    let line = a
        .receive(json!({"event_type":"output.transcript.stop","transcript_id":"user"}))
        .unwrap();
    assert_eq!(
        line.events,
        [Event::Transcript(TranscriptEvent::Finalized {
            id: "user".into(),
            start_ms: None,
            speaker: CallSpeaker::User,
            text: "继续".into(),
            interrupted: false
        })]
    );
    let call = a
        .receive(json!({"event_type":"function_call","call_id":"one","name":"add","arguments":{}}))
        .unwrap();
    assert_eq!(
        call.events,
        [Event::Action(ActionRequest::ToolCall {
            interrupt: 0,
            id: "one".into(),
            name: "add".into(),
            arguments: json!({})
        })]
    );
    let old = a
        .receive(json!({"event_type":"output.audio.append","stream_id":"same","data":"AQA="}))
        .unwrap();
    let [
        Event::BakaAudio {
            output: old_output, ..
        },
    ] = old.events.as_slice()
    else {
        panic!("expected old output")
    };
    let reconnect = a
        .receive(json!({"event_type":"interaction.requires_reconnection"}))
        .unwrap();
    assert_eq!(
        reconnect.signals,
        [LifecycleSignal::Draining {
            recovery: RecoveryMode::Reattach,
        }]
    );
    let drain = a.begin_drain().unwrap();
    assert_eq!(drain.send, [json!({"event_type":"interaction.disconnect"})]);
    assert!(drain.signals.is_empty());
    assert_eq!(
        a.reattach().unwrap(),
        Some(json!({"event_type":"interaction.connect","id":"abc"}))
    );
    assert!(a.append_context(result("one")).is_err());
    a.receive(json!({"event_type":"interaction.connected"}))
        .unwrap();
    let current = a
        .receive(json!({"event_type":"output.audio.append","stream_id":"next","data":"AQA="}))
        .unwrap();
    let [Event::BakaAudio { output, .. }] = current.events.as_slice() else {
        panic!("expected current output")
    };
    assert!(
        a.report_playout(playback(old_output.clone(), Playback::Interrupted))
            .events
            .is_empty()
    );
    assert_eq!(
        a.report_playout(playback(output.clone(), Playback::Interrupted))
            .events,
        [Event::StopAudio]
    );
    assert_eq!(
        a.append_context(result("one")).unwrap().send,
        [
            json!({"event_type":"function_result","name":"add","call_id":"one","result":{"text":"计算结果为十五。"},"is_error":false})
        ]
    );
}

fn gemini_frame(event: Value) -> tokio_tungstenite::tungstenite::Message {
    tokio_tungstenite::tungstenite::Message::Binary(serde_json::to_vec(&event).unwrap().into())
}

#[tokio::test]
async fn gemini_silence_over_real_websocket() {
    use futures_util::{SinkExt, StreamExt};
    use maka_agent_ports::model::Connect;
    use tokio::sync::mpsc;
    use tokio_tungstenite::tungstenite::Message;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let connect = Connect {
        url: format!(
            "ws://{}/v1beta/interactions/live",
            listener.local_addr().unwrap()
        ),
        headers: vec![],
    };

    let (_tx, rx) = mpsc::channel(1);
    let (out, mut events) = mpsc::channel(4);
    let task = tokio::spawn(async move {
        executor()
            .run_realtime(
                &maka_network::Policy::default(),
                allow(),
                Session {
                    connect,
                    adapter: Box::new(GeminiLive::default()),
                    setup: setup(),
                    input: rx,
                    events: out,
                    configured_limit_tokens: None,
                    continuity: None,
                },
                Default::default(),
            )
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let (conn, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(conn).await.unwrap();
        let decode =
            |frame: Message| serde_json::from_str::<Value>(frame.to_text().unwrap()).unwrap();
        assert_eq!(
            decode(ws.next().await.unwrap().unwrap())["event_type"],
            "interaction.create"
        );
        ws.send(gemini_frame(
            json!({"event_type":"interaction.created","interaction_id":"abc"}),
        ))
        .await
        .unwrap();
        assert_eq!(
            events.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );
        let frame = decode(ws.next().await.unwrap().unwrap());
        assert_eq!(frame["event_type"], "input.audio.append");
        assert_eq!(
            STANDARD.decode(frame["data"].as_str().unwrap()).unwrap(),
            vec![0; 3200]
        );
        ws.send(gemini_frame(
            json!({"event_type":"interaction.requires_reconnection"}),
        ))
        .await
        .unwrap();
        let disconnect = decode(ws.next().await.unwrap().unwrap());
        assert_eq!(disconnect["event_type"], "interaction.disconnect");
        assert_eq!(events.recv().await, Some(Event::StopAudio));
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(100), listener.accept())
                .await
                .is_err()
        );
        ws.close(None).await.unwrap();
        let (conn, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(conn).await.unwrap();
        assert_eq!(
            decode(ws.next().await.unwrap().unwrap()),
            json!({"event_type":"interaction.connect","id":"abc"})
        );
        ws.send(gemini_frame(json!({"event_type":"interaction.connected"})))
            .await
            .unwrap();
        assert_eq!(
            events.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );
        ws.send(gemini_frame(
            json!({"event_type":"output.audio.append","data":"AQA="}),
        ))
        .await
        .unwrap();
        assert_eq!(
            events.recv().await,
            Some(Event::BakaAudio {
                bytes: vec![1, 0],
                output: Output::Stream("e1:gemini:".into())
            })
        );
        ws.send(gemini_frame(json!({"event_type":"interaction.completed"})))
            .await
            .unwrap();
        assert_eq!(
            events.recv().await,
            Some(Event::Closed("interaction.completed".into()))
        );
        ws.close(None).await.unwrap();
        task.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}

fn executor() -> maka_model::ModelExecutor {
    maka_model::ModelExecutor::new(std::time::Duration::from_secs(10)).unwrap()
}
fn allow() -> maka_model::SendAuthorization {
    std::sync::Arc::new(|| Box::pin(async { Ok(()) }))
}
fn playback(output: Output, state: Playback) -> Playout {
    Playout {
        output,
        from_ms: 0,
        through_ms: 200,
        transcript_id: None,
        state,
        aligned_prefix: None,
    }
}

#[test]
fn fc_only_seals_played_units_and_ignores_bad_calls() {
    use maka_model::duplex::minicpm_omni_fc::InputMode;
    let mut fc = MiniCpmOmniFc::new(InputMode::Audio);
    assert_eq!(fc.open(setup()).unwrap()["payload"]["input_mode"], "audio");
    fc.receive(json!({"type":"session.created"})).unwrap();
    for frame in [
        json!({"type":"response.warning","code":"late"}),
        json!({"type":"response.tool_call.done","error":"bad arguments"}),
    ] {
        assert!(matches!(
            fc.receive(frame).unwrap().events.as_slice(),
            [Event::ActivityHint(ActivityHint::Status(_))]
        ));
    }
    for (unit, part) in [(0, "听到"), (1, "未播")] {
        let sent = fc
            .push_media(Media {
                force_listen: false,
                jpeg: None,
                ..media()
            })
            .unwrap();
        assert!(sent.send[0]["input"].get("video_frames").is_none());
        assert!(
            fc.receive(
                json!({"type":"response.spoken.delta","unit_index":unit,"steps":[{"kind":"think"}]})
            )
            .unwrap()
            .events
            .is_empty()
        );
        for (delta, current) in [(part, part.to_owned()), ("。", format!("{part}。"))] {
            assert_eq!(fc.receive(json!({"type":"response.spoken.delta","unit_index":unit,"steps":[{"kind":"text","text":delta}]})).unwrap().events,
            [Event::Transcript(TranscriptEvent::Updated{id:format!("fc:{unit}"),speaker:CallSpeaker::Baka,text:current})]);
        }
        fc.receive(json!({"type":"response.spoken.end","reason":if unit==1{"turn_eos"}else{"slot_eos"},"unit_index":unit})).unwrap();
        let committed = fc
            .receive(json!({"type":"response.unit.committed","unit_index":unit}))
            .unwrap();
        assert_eq!(
            committed.events,
            [Event::ActivityHint(ActivityHint::AwaitPlayout {
                id: format!("fc:{unit}"),
                output: Output::Fc {
                    generation: 0,
                    unit
                }
            })]
        );
    }
    assert!(
        fc.report_playout(playback(
            Output::Fc {
                unit: 0,
                generation: 0
            },
            Playback::Complete
        ))
        .events
        .is_empty()
    );
    assert!(
        matches!(fc.report_playout(playback(Output::Fc{unit:1,generation:0},Playback::Interrupted)).events.as_slice(),[Event::StopAudio,Event::Transcript(TranscriptEvent::Finalized{interrupted:true,text,..})] if text=="听到。")
    );
}

#[test]
fn overlapping_openai_caption_is_not_a_user_endpoint() {
    let mut a = OpenAiLive::default();
    a.open(setup()).unwrap();
    a.receive(json!({"type":"session.started"})).unwrap();
    let bg = a
        .append_context(Context::Background("note".into()))
        .unwrap();
    assert_eq!(
        bg.send,
        [json!({"type":"session.instructions.append","content":"note"})]
    );
    for (speaker, delta, current, start) in [
        ("input", "先", "先", 0),
        ("output", "嗯", "嗯", 20),
        ("input", "继续", "先继续", 40),
    ] {
        let updates=a.receive(json!({"type":format!("session.{speaker}_transcript.delta"),"delta":delta,"start_ms":start,"end_ms":start+20})).unwrap();
        assert!(
            matches!(updates.events.as_slice(),[Event::Transcript(TranscriptEvent::Updated{text,..})] if text==current)
        );
    }
    assert!(
        matches!(a.append_context(Context::UserEndpoint{through_ms:60}).unwrap().events.as_slice(),[Event::Transcript(TranscriptEvent::Finalized{text,..})] if text=="先继续")
    );
}

#[test]
fn gemini_requires_playback_and_forgets_interrupted_streams() {
    for interrupted in [true, false] {
        let mut a = GeminiLive::default();
        assert_eq!(a.open(setup()).unwrap()["store"], false);
        for frame in [
            json!({"event_type":"interaction.created","interaction_id":"a"}),
            json!({"event_type":"output.transcript.start","transcript_id":"t","source":"model","stream_id":"s"}),
            json!({"event_type":"output.audio.start","stream_id":"s"}),
        ] {
            a.receive(frame).unwrap();
        }
        for (delta, current) in [("听", "听"), ("见", "听见")] {
            assert!(
                matches!(a.receive(json!({"event_type":"output.transcript.delta","transcript_id":"t","text":delta,"transcription_type":"final"})).unwrap().events.as_slice(),[Event::Transcript(TranscriptEvent::Updated{text,..})] if text==current)
            );
        }
        let batch = a
            .receive(json!({"event_type":"output.transcript.stop","transcript_id":"t"}))
            .unwrap();
        let [Event::ActivityHint(ActivityHint::AwaitPlayout { id, output })] =
            batch.events.as_slice()
        else {
            panic!("unplayed Gemini transcript")
        };
        if interrupted {
            assert_eq!(
                a.receive(json!({"event_type":"output.interrupted"}))
                    .unwrap()
                    .events,
                [Event::StopAudio]
            );
        }
        assert_eq!(*output, Output::Stream("gemini:s".into()));
        let mut report = playback(output.clone(), Playback::Complete);
        report.transcript_id = Some(id.clone());
        let final_events = a.report_playout(report).events;
        if interrupted {
            assert!(final_events.is_empty())
        } else {
            assert!(
                matches!(final_events.as_slice(),[Event::Transcript(TranscriptEvent::Finalized{text,interrupted:false,..})] if text=="听见")
            )
        }
    }
}

#[tokio::test]
async fn refused_authorization_opens_no_socket() {
    use tokio::sync::mpsc;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let connect = maka_agent_ports::model::Connect {
        url: format!("ws://{}/", listener.local_addr().unwrap()),
        headers: vec![],
    };
    let denied: maka_model::SendAuthorization = std::sync::Arc::new(|| {
        Box::pin(async { Err(maka_model::ModelError::Adapter("denied".into())) })
    });
    let (_tx, input) = mpsc::channel(1);
    let (events, _rx) = mpsc::channel(4);
    let session = Session {
        connect,
        input,
        events,
        adapter: Box::new(GeminiLive::default()),
        setup: setup(),
        configured_limit_tokens: None,
        continuity: None,
    };
    let policy = maka_network::Policy::default();
    let executor = executor();
    tokio::select! {
        biased;
        _=listener.accept()=>panic!("connected before authorization"),
        result=executor.run_realtime(&policy,denied,session,Default::default())=>assert!(result.unwrap_err().contains("denied")),
    }
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(20), listener.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn saturated_output_does_not_block_interrupt_silence_or_shutdown() {
    use futures_util::{SinkExt, StreamExt};
    use tokio::sync::mpsc;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let connect = maka_agent_ports::model::Connect {
        url: format!("ws://{}/", listener.local_addr().unwrap()),
        headers: vec![],
    };
    let (tx, input) = mpsc::channel(1);
    let (events, mut output) = mpsc::channel(1);
    let session = Session {
        connect,
        input,
        events,
        adapter: Box::new(GeminiLive::default()),
        setup: setup(),
        configured_limit_tokens: None,
        continuity: None,
    };
    let task = tokio::spawn(async move {
        executor()
            .run_realtime(
                &maka_network::Policy::default(),
                allow(),
                session,
                Default::default(),
            )
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let (conn, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(conn).await.unwrap();
        ws.next().await.unwrap().unwrap();
        for event in [
            json!({"event_type":"interaction.created","interaction_id":"i"}),
            json!({"event_type":"output.transcript.start","source":"user","transcript_id":"t"}),
            json!({"event_type":"output.transcript.delta","transcript_id":"t","transcription_type":"interim","text":"partial"}),
            json!({"event_type":"output.transcript.delta","transcript_id":"t","transcription_type":"final","text":"latest"}),
            json!({"event_type":"interaction.status_update","status":"in_progress"}),
            json!({"event_type":"interaction.status_update","status":"idle"}),
            json!({"event_type":"output.audio.append","data":"AQA="}),
            json!({"event_type":"output.interrupted"}),
        ] {
            ws.send(gemini_frame(event)).await.unwrap();
        }
        let silence = ws.next().await.unwrap().unwrap();
        assert!(silence.to_text().unwrap().contains("input.audio.append"));
        assert_eq!(
            output.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );
        assert_eq!(output.recv().await, Some(Event::StopAudio));
        assert!(matches!(output.recv().await,Some(Event::Transcript(TranscriptEvent::Updated{text,..})) if text=="latest"));
        assert_eq!(output.recv().await,Some(Event::ActivityHint(ActivityHint::Status("idle".into()))));
        tx.send(Input::Context(Context::Background("invalid".into())))
            .await
            .unwrap();
        tx.send(Input::Media(Media {
            audio: vec![1],
            jpeg: None,
            force_listen: false,
        }))
        .await
        .unwrap();
        for _ in 0..2 {
            assert!(matches!(
                output.recv().await,
                Some(Event::ActivityHint(ActivityHint::Rejected(_)))
            ));
        }
        drop(tx);
        while !ws
            .next()
            .await
            .unwrap()
            .unwrap()
            .to_text()
            .unwrap()
            .contains("interaction.complete")
        {}
        ws.close(None).await.unwrap();
        assert_eq!(output.recv().await, Some(Event::Closed("closed".into())));
        task.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}

#[test]
fn user_text_capabilities_and_frames_across_all_adapters() {
    use maka_model::duplex::{minicpm_omni_fc::InputMode, openai_realtime::OpenAiRealtime};

    assert!(OpenAiRealtime::default().capabilities().user_text);
    assert!(
        MiniCpmOmniFc::new(InputMode::Audio)
            .capabilities()
            .user_text
    );
    assert!(MiniCpmOmniFc::new(InputMode::Omni).capabilities().user_text);
    assert!(!OpenAiLive::default().capabilities().user_text);
    assert!(!GeminiLive::default().capabilities().user_text);

    // 1. OpenAI Realtime: idle, active interruption, and pending tool call queue
    let mut rt = OpenAiRealtime::default();
    rt.open(setup()).unwrap();
    assert!(
        rt.append_context(Context::UserText("early".into()))
            .is_err()
    );
    rt.receive(
        json!({"type":"session.updated","session":{"turn_detection":{"type":"server_vad"}}}),
    )
    .unwrap();

    let idle = rt
        .append_context(Context::UserText("check the logs".into()))
        .unwrap();
    assert!(idle.events.is_empty());
    assert_eq!(idle.send.len(), 2);
    assert_eq!(
        idle.send[0],
        json!({
            "type": "conversation.item.create",
            "item": {
                "type": "message",
                "role": "user",
                "content": [{"type": "input_text", "text": "check the logs"}]
            }
        })
    );
    assert_eq!(idle.send[1], json!({"type": "response.create"}));

    rt.receive(json!({"type":"response.created","response":{"id":"r1"}}))
        .unwrap();
    let interrupted = rt
        .append_context(Context::UserText("stop and run tests".into()))
        .unwrap();
    assert_eq!(interrupted.events, vec![Event::StopAudio]);
    assert_eq!(interrupted.send.len(), 3);
    assert_eq!(
        interrupted.send[0],
        json!({"type":"response.cancel","response_id":"r1"})
    );
    assert_eq!(interrupted.send[1]["type"], "conversation.item.create");
    assert_eq!(
        interrupted.send[1]["item"]["content"][0]["text"],
        "stop and run tests"
    );
    assert_eq!(interrupted.send[2], json!({"type":"response.create"}));

    rt.receive(json!({"type":"response.created","response":{"id":"r2"}}))
        .unwrap();
    rt.receive(json!({
        "type":"response.output_item.done",
        "item":{"type":"function_call","call_id":"c1","status":"completed","name":"add","arguments":"{}"}
    })).unwrap();
    rt.receive(json!({"type":"response.done","response":{"id":"r2","status":"completed"}}))
        .unwrap();
    let queued = rt
        .append_context(Context::UserText("also check readme".into()))
        .unwrap();
    assert_eq!(queued.send.len(), 1);
    assert_eq!(queued.send[0]["type"], "conversation.item.create");
    assert_eq!(
        queued.send[0]["item"]["content"][0]["text"],
        "also check readme"
    );
    let after_tool = rt.append_context(result("c1")).unwrap();
    assert_eq!(after_tool.send.len(), 2);
    assert_eq!(after_tool.send[0]["type"], "conversation.item.create");
    assert_eq!(after_tool.send[1], json!({"type":"response.create"}));

    // 2. MiniCPM-o 5.5 FC: input.standalone_event with explicit User (typed) prefix
    let mut fc = MiniCpmOmniFc::new(InputMode::Audio);
    fc.open(setup()).unwrap();
    fc.receive(json!({"type":"session.created"})).unwrap();
    let fc_batch = fc
        .append_context(Context::UserText("check the logs".into()))
        .unwrap();
    assert_eq!(fc_batch.send.len(), 1);
    assert_eq!(fc_batch.send[0]["type"], "input.standalone_event");
    assert!(
        fc_batch.send[0]["event_id"]
            .as_str()
            .is_some_and(|id| !id.is_empty())
    );
    assert_eq!(fc_batch.send[0]["content"], "User (typed): check the logs");

    // 3. OpenAI Live: unsupported (session.instructions.append is persistent developer instructions)
    let mut live = OpenAiLive::default();
    live.open(setup()).unwrap();
    live.receive(json!({"type":"session.started"})).unwrap();
    assert!(
        live.append_context(Context::UserText("check the logs".into()))
            .is_err()
    );

    // 4. Gemini Live: unsupported
    let mut gemini = GeminiLive::default();
    gemini.open(setup()).unwrap();
    gemini
        .receive(json!({"event_type":"interaction.created","interaction_id":"g1"}))
        .unwrap();
    assert!(
        gemini
            .append_context(Context::UserText("check the logs".into()))
            .is_err()
    );
}

#[test]
fn openai_realtime_user_text_never_sends_duplicate_response_create_in_flight() {
    use maka_model::duplex::openai_realtime::OpenAiRealtime;

    let mut rt = OpenAiRealtime::default();
    rt.open(setup()).unwrap();
    rt.receive(
        json!({"type":"session.updated","session":{"turn_detection":{"type":"server_vad"}}}),
    )
    .unwrap();

    // Case A: ToolResult triggers resume() -> response.create is in flight (no response.created yet),
    // then queued UserText arrives immediately in driver order. Must NOT emit a second response.create.
    rt.receive(json!({"type":"response.created","response":{"id":"r1"}}))
        .unwrap();
    rt.receive(json!({
        "type":"response.output_item.done",
        "item":{"type":"function_call","call_id":"c1","status":"completed","name":"add","arguments":"{}"}
    }))
    .unwrap();
    rt.receive(json!({"type":"response.done","response":{"id":"r1","status":"completed"}}))
        .unwrap();

    let tool_out = rt.append_context(result("c1")).unwrap();
    assert_eq!(tool_out.send.len(), 2);
    assert_eq!(tool_out.send[0]["type"], "conversation.item.create");
    assert_eq!(tool_out.send[1], json!({"type":"response.create"}));

    let queued_text = rt
        .append_context(Context::UserText("follow up while response pending".into()))
        .unwrap();
    assert_eq!(queued_text.send.len(), 1);
    assert_eq!(queued_text.send[0]["type"], "conversation.item.create");
    assert_eq!(
        queued_text.send[0]["item"]["content"][0]["text"],
        "follow up while response pending"
    );

    // Once r2 starts and finishes, resume() emits the single deferred response.create.
    rt.receive(json!({"type":"response.created","response":{"id":"r2"}}))
        .unwrap();
    let after_r2 = rt
        .receive(json!({"type":"response.done","response":{"id":"r2","status":"completed"}}))
        .unwrap();
    assert_eq!(after_r2.send, vec![json!({"type":"response.create"})]);

    // Finish r3 so Case B starts from idle.
    rt.receive(json!({"type":"response.created","response":{"id":"r3"}}))
        .unwrap();
    rt.receive(json!({"type":"response.done","response":{"id":"r3","status":"completed"}}))
        .unwrap();

    // Case B: Two rapid UserText messages within 1 RTT before response.created arrives.
    let first = rt
        .append_context(Context::UserText("first line".into()))
        .unwrap();
    assert_eq!(first.send.len(), 2);
    assert_eq!(first.send[0]["type"], "conversation.item.create");
    assert_eq!(first.send[1], json!({"type":"response.create"}));

    let second = rt
        .append_context(Context::UserText("second line".into()))
        .unwrap();
    assert_eq!(second.send.len(), 1);
    assert_eq!(second.send[0]["type"], "conversation.item.create");
    assert_eq!(second.send[0]["item"]["content"][0]["text"], "second line");

    rt.receive(json!({"type":"response.created","response":{"id":"r4"}}))
        .unwrap();
    let after_r4 = rt
        .receive(json!({"type":"response.done","response":{"id":"r4","status":"completed"}}))
        .unwrap();
    assert_eq!(after_r4.send, vec![json!({"type":"response.create"})]);
}

#[test]
fn openai_realtime_user_text_stops_trailing_playout_after_response_done() {
    use maka_model::duplex::openai_realtime::OpenAiRealtime;

    let mut rt = OpenAiRealtime::default();
    rt.open(setup()).unwrap();
    rt.receive(
        json!({"type":"session.updated","session":{"turn_detection":{"type":"server_vad"}}}),
    )
    .unwrap();

    rt.receive(json!({"type":"response.created","response":{"id":"r1"}}))
        .unwrap();
    rt.receive(json!({
        "type":"response.output_audio.delta",
        "response_id":"r1",
        "item_id":"item_1",
        "delta": STANDARD.encode([1u8, 0, 2, 0])
    }))
    .unwrap();
    rt.receive(json!({
        "type":"response.output_audio_transcript.delta",
        "response_id":"r1",
        "delta":"Still speaking on speaker"
    }))
    .unwrap();
    let done = rt
        .receive(json!({"type":"response.done","response":{"id":"r1","status":"completed"}}))
        .unwrap();
    assert!(done.events.iter().any(|e| matches!(
        e,
        Event::ActivityHint(ActivityHint::AwaitPlayout { id, .. }) if id == "r1"
    )));

    // Generation finished (self.response is None), but speaker playout for r1 is still draining.
    let typed = rt
        .append_context(Context::UserText("interrupt trailing audio".into()))
        .unwrap();
    assert_eq!(typed.events, vec![Event::StopAudio]);
    assert!(
        !typed.send.iter().any(|f| f["type"] == "response.cancel"),
        "completed response must not emit response.cancel"
    );
    assert_eq!(typed.send.len(), 2);
    assert_eq!(typed.send[0]["type"], "conversation.item.create");
    assert_eq!(typed.send[1], json!({"type":"response.create"}));

    // Local playback stops and reports Interrupted -> adapter truncates item_1 cleanly.
    let truncated = rt.report_playout(Playout {
        output: Output::Stream("r1".into()),
        from_ms: 0,
        through_ms: 350,
        transcript_id: None,
        state: Playback::Interrupted,
        aligned_prefix: None,
    });
    assert_eq!(
        truncated.send,
        vec![json!({
            "type": "conversation.item.truncate",
            "item_id": "item_1",
            "content_index": 0,
            "audio_end_ms": 350
        })]
    );
}

#[tokio::test]
async fn cancellation_during_handshake() {
    use tokio::sync::mpsc;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let connect = maka_agent_ports::model::Connect {
        url: format!("ws://{}/", listener.local_addr().unwrap()),
        headers: vec![],
    };
    let (_tx, input) = mpsc::channel(1);
    let (events, _rx) = mpsc::channel(2);
    let session = Session {
        connect,
        input,
        events,
        adapter: Box::new(GeminiLive::default()),
        setup: setup(),
        configured_limit_tokens: None,
        continuity: None,
    };
    let stop = tokio_util::sync::CancellationToken::new();
    let token = stop.clone();
    let task = tokio::spawn(async move {
        executor()
            .run_realtime(&maka_network::Policy::default(), allow(), session, token)
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        let (_socket, _) = listener.accept().await.unwrap();
        stop.cancel();
        task.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn fc_roll_waits_for_single_slot_release() {
    use futures_util::{SinkExt, StreamExt};
    use tokio::sync::mpsc;
    use tokio_tungstenite::tungstenite::Message;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let connect = maka_agent_ports::model::Connect {
        url: format!("ws://{}/backend", listener.local_addr().unwrap()),
        headers: vec![],
    };
    let (tx, input) = mpsc::channel(1);
    let (events, mut output) = mpsc::channel(2);
    let session = Session {
        connect,
        input,
        events,
        adapter: Box::new(MiniCpmOmniFc::default()),
        setup: setup(),
        configured_limit_tokens: Some(10_000),
        continuity: None,
    };
    let task = tokio::spawn(async move {
        executor()
            .run_realtime(
                &maka_network::Policy::default(),
                allow(),
                session,
                Default::default(),
            )
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let (conn, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(conn).await.unwrap();
        let init = ws.next().await.unwrap().unwrap();
        ws.send(Message::text(json!({"type":"session.created"}).to_string()))
            .await
            .unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );
        assert!(
            ws.next()
                .await
                .unwrap()
                .unwrap()
                .to_text()
                .unwrap()
                .contains("standalone_event")
        );
        // Reaching 80% in a silent gap triggers clean proactive drain and rebuild.
        ws.send(Message::text(
            json!({"type":"response.unit.metrics","kv_cache_length":8000}).to_string(),
        ))
        .await
        .unwrap();
        assert!(
            ws.next()
                .await
                .unwrap()
                .unwrap()
                .to_text()
                .unwrap()
                .contains("session.close")
        );
        ws.send(Message::text(json!({"type":"session.closed"}).to_string()))
            .await
            .unwrap();
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), listener.accept())
                .await
                .is_err()
        );
        ws.close(None).await.unwrap();
        let (conn, _) = listener.accept().await.unwrap();
        let mut next = tokio_tungstenite::accept_async(conn).await.unwrap();
        assert_eq!(next.next().await.unwrap().unwrap(), init);
        next.send(Message::text(
            json!({"type":"session.closed","reason":"done"}).to_string(),
        ))
        .await
        .unwrap();
        assert_eq!(output.recv().await, Some(Event::Closed("done".into())));
        let _ = tx;
        task.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}

#[test]
fn fc_turn_ends_on_played_audio_only_tail() {
    use maka_model::duplex::minicpm_omni_fc::InputMode;
    for (early, cut) in [(false, false), (false, true), (true, false)] {
        let mut fc = MiniCpmOmniFc::new(InputMode::Audio);
        fc.open(setup()).unwrap();
        fc.receive(json!({"type":"session.created"})).unwrap();
        for _ in 0..=6 {
            fc.push_media(Media {
                force_listen: false,
                jpeg: None,
                ..media()
            })
            .unwrap();
        }
        let pcm = |unit: u64, samples: usize| json!({"type":"response.spoken.delta","unit_index":unit,"sample_rate":24000,"audio":STANDARD.encode(vec![0;4*samples])});
        let end =
            json!({"type":"response.spoken.end","reason":"turn_eos","unit_index":6,"full_text":""});
        let report = |unit, state| Playout {
            through_ms: if unit == 5 {
                1000
            } else if state == Playback::Interrupted {
                140
            } else {
                480
            },
            ..playback(
                Output::Fc {
                    generation: 0,
                    unit,
                },
                state,
            )
        };
        let mut events = Vec::new();
        for frame in [
            json!({"type":"response.spoken.delta","unit_index":5,"steps":[{"kind":"text","text":"是六九。"}]}),
            json!({"type":"response.spoken.end","unit_index":5,"reason":"slot_eos"}),
            pcm(5, 24000),
            json!({"type":"response.unit.committed","unit_index":5}),
        ] {
            events.extend(fc.receive(frame).unwrap().events);
        }
        if !early {
            events.extend(fc.receive(end.clone()).unwrap().events);
        }
        events.extend(fc.report_playout(report(5, Playback::Complete)).events);
        events.extend(fc.receive(pcm(6, 11520)).unwrap().events);
        if !early {
            events.extend(
                fc.receive(json!({"type":"response.unit.committed","unit_index":6}))
                    .unwrap()
                    .events,
            );
            assert!(events.iter().any(|e| matches!(
                e,
                Event::ActivityHint(ActivityHint::AwaitPlayout {
                    output: Output::Fc { unit: 6, .. },
                    ..
                })
            )));
        }
        let played = fc.report_playout(report(
            6,
            if cut {
                Playback::Interrupted
            } else {
                Playback::Complete
            },
        ));
        let final_batch = if early {
            events.extend(played.events);
            fc.receive(end).unwrap()
        } else {
            played
        };
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, Event::Transcript(TranscriptEvent::Finalized { .. })))
        );
        let lines = final_batch
            .events
            .iter()
            .filter(|e| matches!(e, Event::Transcript(_)))
            .collect::<Vec<_>>();
        assert!(
            matches!(lines.as_slice(),[Event::Transcript(TranscriptEvent::Finalized{interrupted,text,..})] if *interrupted==cut && text=="是六九。")
        );
    }
}

#[tokio::test]
async fn full_controls_pause_reads_and_preserve_silence_and_cancellation() {
    use futures_util::{SinkExt, StreamExt};
    use tokio::sync::mpsc;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let connect = maka_agent_ports::model::Connect {
        url: format!("ws://{}/", listener.local_addr().unwrap()),
        headers: vec![],
    };
    let (_tx, input) = mpsc::channel(1);
    let (events, mut output) = mpsc::channel(1);
    let session = Session {
        connect,
        input,
        events,
        adapter: Box::new(GeminiLive::default()),
        setup: setup(),
        configured_limit_tokens: None,
        continuity: None,
    };
    let stop = tokio_util::sync::CancellationToken::new();
    let token = stop.clone();
    let task = tokio::spawn(async move {
        executor()
            .run_realtime(&maka_network::Policy::default(), allow(), session, token)
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5),async{
        let (conn,_)=listener.accept().await.unwrap();
        let mut ws=tokio_tungstenite::accept_async(conn).await.unwrap();
        ws.next().await.unwrap().unwrap();
        ws.send(gemini_frame(json!({"event_type":"interaction.created","interaction_id":"i"}))).await.unwrap();
        for round in 0..2{
            for n in 0..96{
                ws.feed(gemini_frame(json!({"event_type":"function_call","call_id":format!("{round}-{n}"),"name":"add","arguments":{}}))).await.unwrap();
            }
            ws.send(gemini_frame(json!({"event_type":"output.interrupted"}))).await.unwrap();
            let silence=ws.next().await.unwrap().unwrap();
            assert!(silence.to_text().unwrap().contains("input.audio.append"));
            if round==1{break}
            assert_eq!(output.recv().await,Some(Event::ActivityHint(ActivityHint::Ready)));
            let mut received=0;
            let mut stopped=false;
            while received<96 || !stopped {
                match output.recv().await{
                    Some(Event::Action(ActionRequest::ToolCall{id,..}))=>{
                        assert_eq!(id,format!("0-{received}"));
                        received+=1;
                    }
                    Some(Event::StopAudio)=>{assert!(received>0);stopped=true;}
                    event=>panic!("unexpected event {event:?}"),
                }
            }
        }
        stop.cancel();
        task.await.unwrap().unwrap();
    }).await.unwrap();
}

#[tokio::test]
async fn session_close_is_bounded_even_when_the_peer_keeps_pinging() {
    use futures_util::{SinkExt, StreamExt};
    use tokio::{
        net::TcpListener,
        sync::mpsc,
        time::{Duration, timeout},
    };
    use tokio_tungstenite::tungstenite::Message;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (tx, input) = mpsc::channel(2);
    let (events, mut output) = mpsc::channel(2);
    let session = Session {
        connect: maka_agent_ports::model::Connect {
            url: format!("ws://{}/", listener.local_addr().unwrap()),
            headers: vec![],
        },
        adapter: Box::new(OpenAiLive::default()),
        setup: setup(),
        input,
        events,
        configured_limit_tokens: None,
        continuity: None,
    };
    let task = tokio::spawn(async move {
        executor()
            .run_realtime(
                &maka_network::Policy::default(),
                allow(),
                session,
                Default::default(),
            )
            .await
    });
    timeout(Duration::from_secs(6), async {
        let (conn, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(conn).await.unwrap();
        ws.next().await.unwrap().unwrap();
        ws.send(Message::text(r#"{"type":"session.started"}"#))
            .await
            .unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );
        tx.send(Input::Close).await.unwrap();
        assert!(
            ws.next()
                .await
                .unwrap()
                .unwrap()
                .to_text()
                .unwrap()
                .contains("session.close")
        );
        let peer = async {
            loop {
                if ws.send(Message::Ping(Default::default())).await.is_err() {
                    break;
                }
                if !matches!(ws.next().await, Some(Ok(Message::Pong(_)))) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        let (result, ()) = tokio::join!(task, peer);
        assert!(
            result
                .unwrap()
                .unwrap_err()
                .contains("acknowledge session close")
        );
    })
    .await
    .unwrap();
}

#[test]
fn late_openai_input_does_not_merge_with_the_next_utterance() {
    let mut live = OpenAiLive::default();
    live.open(setup()).unwrap();
    live.receive(json!({"type":"session.started"})).unwrap();
    live.append_context(Context::UserEndpoint { through_ms: 400 })
        .unwrap();
    for (delta, start) in [("one", 0), (" more", 120)] {
        live.receive(json!({"type":"session.input_transcript.delta","delta":delta,"start_ms":start,"end_ms":start+80})).unwrap();
    }
    let next=live.receive(json!({"type":"session.input_transcript.delta","delta":"two","start_ms":600,"end_ms":800})).unwrap();
    assert!(matches!(next.events.as_slice(), [
        Event::Transcript(TranscriptEvent::Finalized {text:first, start_ms:Some(0),..}),
        Event::Transcript(TranscriptEvent::Updated {text:second,..})
    ] if first=="one more" && second=="two"));
    let end = live
        .append_context(Context::UserEndpoint { through_ms: 960 })
        .unwrap();
    assert!(
        matches!(end.events.as_slice(), [Event::Transcript(TranscriptEvent::Finalized {text, start_ms:Some(600),..})] if text=="two")
    );
}

#[test]
fn a_fully_late_turn_never_reuses_an_earlier_delegation_prefix() {
    let mut live = OpenAiLive::default();
    live.open(setup()).unwrap();
    live.receive(json!({"type":"session.started"})).unwrap();
    live.receive(json!({"type":"session.input_transcript.delta","delta":"previous","start_ms":0,"end_ms":300})).unwrap();
    for through_ms in [400, 960] {
        live.append_context(Context::UserEndpoint { through_ms })
            .unwrap();
    }
    live.receive(
        json!({"type":"session.input_transcript.delta","delta":"next","start_ms":600,"end_ms":800}),
    )
    .unwrap();
    for (id, expected) in [("a", Some("next")), ("b", None)] {
        let batch = live.receive(json!({"type":"session.delegation.created","offset_ms":960,"delegation":{"id":id,"target":"client"}})).unwrap();
        let Some(Event::Action(ActionRequest::Delegation { message, .. })) = batch.events.last()
        else {
            panic!("missing delegation")
        };
        assert_eq!(message.as_deref(), expected);
    }
}

#[test]
fn consecutive_late_openai_turns_delegate_only_the_latest_utterance() {
    let mut live = OpenAiLive::default();
    live.open(setup()).unwrap();
    live.receive(json!({"type":"session.started"})).unwrap();
    live.append_context(Context::UserEndpoint { through_ms: 400 })
        .unwrap();
    live.receive(json!({
        "type":"session.input_transcript.delta", "delta":"previous", "start_ms":0, "end_ms":300
    }))
    .unwrap();
    let boundary = live
        .append_context(Context::UserEndpoint { through_ms: 960 })
        .unwrap();
    live.receive(json!({
        "type":"session.input_transcript.delta", "delta":"next", "start_ms":600, "end_ms":800
    }))
    .unwrap();
    let batch = live.receive(json!({
        "type":"session.delegation.created", "offset_ms":960, "delegation":{"id":"d","target":"client"}
    })).unwrap();
    let Some(Event::Action(ActionRequest::Delegation { message, .. })) = batch.events.last() else {
        panic!("missing delegation")
    };
    assert_eq!(message.as_deref(), Some("next"));
    assert!(matches!(boundary.events.as_slice(), [
        Event::Transcript(TranscriptEvent::Finalized { text, start_ms: Some(0), .. })
    ] if text == "previous"));
}

#[tokio::test]
async fn realtime_websocket_turns_tools_and_interruption() {
    use futures_util::{SinkExt, StreamExt};
    use maka_agent_ports::model::Connect;
    use tokio::sync::mpsc;
    use tokio_tungstenite::tungstenite::Message;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let connect = Connect {
        url: format!(
            "ws://{}/v1/realtime?model=live",
            listener.local_addr().unwrap()
        ),
        headers: vec![],
    };
    let (input, rx) = mpsc::channel(8);
    let (tx, mut events) = mpsc::channel(16);
    let task = tokio::spawn(async move {
        executor()
            .run_realtime(
                &maka_network::Policy::default(),
                allow(),
                Session {
                    connect,
                    adapter: adapter(RealtimeProtocol::OpenaiRealtime, false),
                    setup: setup(),
                    input: rx,
                    events: tx,
                    configured_limit_tokens: None,
                    continuity: None,
                },
                Default::default(),
            )
            .await
    });
    let exchange = async {
        let (conn, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(conn).await.unwrap();
        let decode =
            |frame: Message| serde_json::from_str::<Value>(frame.to_text().unwrap()).unwrap();
        let frame = |v: Value| Message::text(v.to_string());
        let start = decode(ws.next().await.unwrap().unwrap());
        assert_eq!(start["type"], "session.update");
        let session = &start["session"];
        assert_eq!(session["instructions"], "voice\ndynamic");
        assert_eq!(session["tools"][1]["name"], "add");
        assert_eq!(
            session["audio"]["input"]["format"],
            json!({"type":"audio/pcm","rate":24000})
        );
        assert_eq!(
            session["audio"]["input"]["turn_detection"]["type"],
            "server_vad"
        );
        ws.send(frame(json!({"type":"session.updated","session":session})))
            .await
            .unwrap();
        assert_eq!(
            events.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );
        input
            .send(Input::Media(Media {
                audio: vec![1, 0],
                jpeg: None,
                force_listen: false,
            }))
            .await
            .unwrap();
        assert_eq!(
            decode(ws.next().await.unwrap().unwrap()),
            json!({"type":"input_audio_buffer.append","audio":"AQA="})
        );
        input
            .send(Input::Context(Context::UserEndpoint { through_ms: 100 }))
            .await
            .unwrap();
        for v in [
            json!({"type":"conversation.item.input_audio_transcription.completed","item_id":"u","transcript":"add"}),
            json!({"type":"response.created","response":{"id":"r0"}}),
            json!({"type":"response.function_call_arguments.done","call_id":"tc","name":"add","arguments":"{\"n\":15}"}),
            json!({"type":"response.output_item.done","response_id":"r0","item":{
                "type":"function_call","status":"completed","call_id":"tc"
            }}),
            json!({"type":"response.done","response":{"id":"r0","status":"completed"}}),
        ] {
            ws.send(frame(v)).await.unwrap();
        }
        assert_eq!(
            events.recv().await,
            Some(Event::Transcript(TranscriptEvent::Finalized {
                id: "u".into(),
                speaker: CallSpeaker::User,
                text: "add".into(),
                start_ms: None,
                interrupted: false
            }))
        );
        assert_eq!(
            events.recv().await,
            Some(Event::Action(ActionRequest::ToolCall {
                interrupt: 0,
                id: "tc".into(),
                name: "add".into(),
                arguments: json!({"n":15})
            }))
        );
        input.send(Input::Context(result("tc"))).await.unwrap();
        assert_eq!(
            decode(ws.next().await.unwrap().unwrap()),
            json!({
                "type": "conversation.item.create",
                "item": {"type": "function_call_output", "call_id": "tc", "output": "计算结果为十五。"}
            })
        );
        assert_eq!(
            decode(ws.next().await.unwrap().unwrap()),
            json!({"type":"response.create"})
        );
        for (id, prefix) in [("ga", "output_audio"), ("beta", "audio")] {
            for v in [
                json!({"type":"response.created","response":{"id":id}}),
                json!({"type":format!("response.{prefix}.delta"),"response_id":id,"delta":"AQA="}),
                json!({"type":format!("response.{prefix}_transcript.delta"),"response_id":id,"delta":"15"}),
            ] {
                ws.send(frame(v)).await.unwrap();
            }
            let output = Output::Stream(id.into());
            assert_eq!(
                events.recv().await,
                Some(Event::BakaAudio {
                    bytes: vec![1, 0],
                    output: output.clone()
                })
            );
            assert_eq!(
                events.recv().await,
                Some(Event::Transcript(TranscriptEvent::Updated {
                    id: id.into(),
                    speaker: CallSpeaker::Baka,
                    text: "15".into()
                }))
            );
            if id == "ga" {
                ws.send(frame(
                    json!({"type":"response.done","response":{"id":id,"status":"completed"}}),
                ))
                .await
                .unwrap();
                let sealed = ActivityHint::AwaitPlayout {
                    id: id.into(),
                    output: output.clone(),
                };
                assert_eq!(events.recv().await, Some(Event::ActivityHint(sealed)));
                input
                    .send(Input::Playout(playback(output, Playback::Complete)))
                    .await
                    .unwrap();
                assert_eq!(
                    events.recv().await,
                    Some(Event::Transcript(TranscriptEvent::Finalized {
                        id: id.into(),
                        speaker: CallSpeaker::Baka,
                        text: "15".into(),
                        start_ms: None,
                        interrupted: false
                    }))
                );
            } else {
                ws.send(frame(json!({"type":"input_audio_buffer.speech_started"})))
                    .await
                    .unwrap();
                assert_eq!(
                    decode(ws.next().await.unwrap().unwrap()),
                    json!({"type":"response.cancel","response_id":"beta"})
                );
                assert_eq!(events.recv().await, Some(Event::StopAudio));
                ws.send(frame(
                    json!({"type":"response.audio.delta","response_id":id,"delta":"AgA="}),
                ))
                .await
                .unwrap();
            }
        }
        ws.send(frame(json!({
            "type": "conversation.item.input_audio_transcription.completed",
            "item_id": "next", "transcript": "stop"
        })))
        .await
        .unwrap();
        assert_eq!(
            events.recv().await,
            Some(Event::Transcript(TranscriptEvent::Finalized {
                id: "next".into(),
                speaker: CallSpeaker::User,
                text: "stop".into(),
                start_ms: None,
                interrupted: false
            }))
        );
        input.send(Input::Close).await.unwrap();
        task.await.unwrap().unwrap();
        assert_eq!(events.recv().await, None);
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), exchange)
        .await
        .unwrap();
}

#[test]
fn realtime_client_vad_commits_when_server_turn_detection_is_off() {
    let mut a = adapter(RealtimeProtocol::OpenaiRealtime, false);
    a.open(setup()).unwrap();
    a.receive(json!({"type":"session.updated","session":{"turn_detection":null}}))
        .unwrap();
    let turn = a
        .append_context(Context::UserEndpoint { through_ms: 400 })
        .unwrap();
    assert_eq!(
        turn.send,
        [
            json!({"type":"input_audio_buffer.commit"}),
            json!({"type":"response.create"})
        ]
    );
}

#[test]
fn realtime_truncates_only_the_unplayed_tail_even_after_generation_ends() {
    for end in ["local", "server", "done"] {
        let mut a = adapter(RealtimeProtocol::OpenaiRealtime, false);
        a.open(setup()).unwrap();
        a.receive(json!({"type":"response.created","response":{"id":"r"}}))
            .unwrap();
        let audio = a.receive(json!({
            "type":"response.output_audio.delta","response_id":"r","item_id":"msg","delta":"AQA="
        })).unwrap();
        let [Event::BakaAudio { output, .. }] = audio.events.as_slice() else {
            panic!("missing audio")
        };
        if end == "server" {
            let barge_in = a
                .receive(json!({"type":"input_audio_buffer.speech_started"}))
                .unwrap();
            assert_eq!(
                barge_in.send,
                [json!({"type":"response.cancel","response_id":"r"})]
            );
            assert_eq!(barge_in.events, [Event::StopAudio]);
        }
        if end != "local" {
            let status = if end == "done" {
                "completed"
            } else {
                "cancelled"
            };
            a.receive(json!({"type":"response.done","response":{"id":"r","status":status}}))
                .unwrap();
        }
        let mut cut = playback(output.clone(), Playback::Interrupted);
        cut.through_ms = 37;
        let mut expected = vec![];
        if end == "local" {
            expected.push(json!({"type":"response.cancel","response_id":"r"}));
        }
        expected.push(json!({
            "type":"conversation.item.truncate","item_id":"msg","content_index":0,"audio_end_ms":37
        }));
        assert_eq!(a.report_playout(cut).send, expected, "{end}");
    }
}

#[test]
fn realtime_dispatches_only_completed_items_and_accepts_beta_names() {
    let mut a = adapter(RealtimeProtocol::OpenaiRealtime, false);
    a.open(setup()).unwrap();
    for status in ["incomplete", "cancelled", "completed"] {
        let arguments = if status == "completed" {
            r#"{"n":3}"#
        } else {
            "{"
        };
        for frame in [
            json!({"type":"response.output_item.added","item":{"type":"function_call","call_id":status,"name":"add"}}),
            json!({"type":"response.function_call_arguments.done","call_id":status,"arguments":arguments}),
        ] {
            assert!(a.receive(frame).unwrap().events.is_empty());
        }
        let batch = a
            .receive(json!({"type":"response.output_item.done","item":{
                "type":"function_call","call_id":status,"status":status
            }}))
            .unwrap();
        if status == "completed" {
            assert_eq!(
                batch.events,
                [Event::Action(ActionRequest::ToolCall {
                    interrupt: 0,
                    id: "completed".into(),
                    name: "add".into(),
                    arguments: json!({"n":3})
                })]
            );
        } else {
            assert!(batch.events.is_empty());
        }
    }
    assert_eq!(
        a.append_context(result("completed")).unwrap().send[1],
        json!({"type":"response.create"})
    );
}

#[test]
fn late_realtime_done_cannot_discard_next_turn_tool_continuation() {
    for status in ["cancelled", "failed"] {
        let mut a = adapter(RealtimeProtocol::OpenaiRealtime, false);
        a.open(setup()).unwrap();
        a.receive(json!({"type":"response.created","response":{"id":"old"}}))
            .unwrap();
        a.receive(json!({"type":"input_audio_buffer.speech_started"}))
            .unwrap();
        a.receive(json!({"type":"response.created","response":{"id":"new"}}))
            .unwrap();
        let action=a.receive(json!({"type":"response.output_item.done","response_id":"new","item":{
            "type":"function_call","status":"completed","call_id":"next","name":"add","arguments":"{}"
        }})).unwrap();
        assert!(
            matches!(action.events.as_slice(),[Event::Action(ActionRequest::ToolCall{id,..})] if id=="next")
        );
        a.receive(json!({"type":"response.done","response":{"id":"old","status":status}}))
            .unwrap();
        assert_eq!(a.append_context(result("next")).unwrap().send.len(), 1);
        let answer = a
            .receive(json!({"type":"response.done","response":{"id":"new","status":"completed"}}))
            .unwrap();
        assert_eq!(answer.send, [json!({"type":"response.create"})]);
    }
}

#[test]
fn fc_force_before_playout_discards_late_pcm_even_without_a_listen_reply() {
    let mut fc = MiniCpmOmniFc::default();
    fc.open(setup()).unwrap();
    fc.receive(json!({"type":"session.created"})).unwrap();
    let push = |fc: &mut MiniCpmOmniFc, force_listen| {
        fc.push_media(Media {
            force_listen,
            ..media()
        })
        .unwrap()
    };
    let delta = |unit, word: &str| json!({"type":"response.spoken.delta","unit_index":unit,"sample_rate":24000,"audio":"AACAPw==","steps":[{"kind":"text","text":word}]});
    push(&mut fc, false);
    fc.receive(json!({"type":"response.spoken.delta","unit_index":0,"steps":[{"kind":"text","text":"旧"}]})).unwrap();
    assert_eq!(push(&mut fc, true).send[0]["input"]["force_listen"], true);
    push(&mut fc, false);
    for unit in [0, 1] {
        assert!(fc.receive(delta(unit, "旧")).unwrap().events.is_empty());
    }
    assert!(matches!(
        fc.receive(delta(2, "新")).unwrap().events.as_slice(),
        [
            Event::BakaAudio {
                output: Output::Fc { unit: 2, .. },
                ..
            },
            Event::Transcript(_)
        ]
    ));
    assert_eq!(
        fc.receive(json!({"type":"response.spoken.end","unit_index":2,"reason":"turn_eos"}))
            .unwrap()
            .events,
        [Event::ActivityHint(ActivityHint::FcDecision {
            unit: 2,
            state: FcTurnState::TurnEnded
        })]
    );
    assert!(
        matches!(fc.report_playout(playback(Output::Fc{unit:2,generation:0},Playback::Complete)).events.as_slice(),
        [Event::Transcript(TranscriptEvent::Finalized{text,interrupted:false,..})] if text=="新")
    );
}

#[test]
fn fc_coalesced_text_needs_the_whole_turns_audio_to_finish() {
    for cut in [true, false] {
        let mut fc = MiniCpmOmniFc::default();
        fc.open(setup()).unwrap();
        fc.receive(json!({"type":"session.created"})).unwrap();
        for (unit, word) in ["法国的", "首都是", "巴黎。"].into_iter().enumerate() {
            fc.push_media(Media {
                force_listen: false,
                ..media()
            })
            .unwrap();
            fc.receive(json!({"type":"response.spoken.delta","unit_index":unit,"steps":[{"kind":"text","text":word}]})).unwrap();
            if unit > 0 {
                fc.receive(json!({"type":"response.spoken.delta","unit_index":unit,"sample_rate":24000,"audio":"AACAPw=="})).unwrap();
            }
            fc.receive(json!({"type":"response.spoken.end","unit_index":unit,"reason":if unit==2{"turn_eos"}else{"slot_eos"}})).unwrap();
            fc.receive(json!({"type":"response.unit.committed","unit_index":unit}))
                .unwrap();
        }
        let report = |unit, state| {
            playback(
                Output::Fc {
                    generation: 0,
                    unit,
                },
                state,
            )
        };
        assert!(
            fc.report_playout(report(1, Playback::Complete))
                .events
                .is_empty()
        );
        let events = fc
            .report_playout(report(
                2,
                if cut {
                    Playback::Interrupted
                } else {
                    Playback::Complete
                },
            ))
            .events;
        if cut {
            assert_eq!(events, [Event::StopAudio]);
        } else {
            assert!(
                matches!(events.as_slice(),[Event::Transcript(TranscriptEvent::Finalized{text,interrupted:false,..})] if text=="法国的首都是巴黎。")
            );
        }
    }
}

#[test]
fn protocol_and_adapter_user_transcript_capabilities_match() {
    use RealtimeProtocol::*;
    let expected = [
        (OpenaiLive, true),
        (OpenaiRealtime, true),
        (GeminiLive, true),
        (Minicpm, false),
    ];
    for (protocol, emits) in expected {
        assert_eq!(protocol.emits_user_transcript(), emits);
        for screen in [false, true] {
            assert_eq!(
                adapter(protocol, screen)
                    .capabilities()
                    .emits_user_transcript,
                emits,
                "protocol={protocol:?} screen={screen}"
            );
        }
    }
}

struct RecordingContinuity {
    prewarms: std::sync::Mutex<Vec<Option<u32>>>,
    rebuilds: std::sync::Mutex<Vec<RollBudget>>,
    bootstrap: Bootstrap,
}

impl RecordingContinuity {
    fn new(bootstrap: Bootstrap) -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            prewarms: std::sync::Mutex::new(Vec::new()),
            rebuilds: std::sync::Mutex::new(Vec::new()),
            bootstrap,
        })
    }
}

impl ContinuitySource for RecordingContinuity {
    fn prewarm(&self, effective_limit_tokens: Option<u32>) {
        self.prewarms.lock().unwrap().push(effective_limit_tokens);
    }

    fn rebuild_bootstrap(&self, budget: RollBudget) -> ContinuityFuture {
        self.rebuilds.lock().unwrap().push(budget);
        let bootstrap = self.bootstrap.clone();
        Box::pin(async move { Ok(bootstrap) })
    }
}

fn continuity_bootstrap() -> Bootstrap {
    Bootstrap {
        framing: "[Live Call Continuation]\nDo NOT greet again.".into(),
        pinned: "Stage voice call\nWork w1 [Active]: ship context window".into(),
        receipts: vec!["ALREADY COMPLETED: DelegateToMainModel(\"ship\") -> queued".into()],
        digest: "Earlier summary: agreed on zero-guess calibration.".into(),
        recent: vec![
            "User: continue the refactor".into(),
            "Baka: working on it now".into(),
        ],
    }
}

#[tokio::test]
async fn openai_realtime_retention_ratio_usage_and_recoverable_rebuild() {
    use futures_util::{SinkExt, StreamExt};
    use tokio::{net::TcpListener, sync::mpsc};
    use tokio_tungstenite::tungstenite::Message;

    let mut adapter_unit = adapter(RealtimeProtocol::OpenaiRealtime, false);
    assert_eq!(
        adapter_unit.capabilities().window.policy,
        WindowPolicy::ServerSliding
    );
    assert!(!adapter_unit.capabilities().session_relative_clock);
    let init = adapter_unit.open(setup()).unwrap();
    assert_eq!(
        init["session"]["truncation"],
        json!({"type": "retention_ratio", "retention_ratio": 0.8})
    );
    adapter_unit
        .receive(json!({"type": "session.updated"}))
        .unwrap();
    let done = adapter_unit
        .receive(json!({
            "type": "response.done",
            "response": {
                "id": "r1",
                "status": "completed",
                "usage": {"input_tokens": 4200, "total_tokens": 4500}
            }
        }))
        .unwrap();
    assert_eq!(
        done.signals,
        [LifecycleSignal::ContextUsage {
            used_tokens: 4200,
            limit_tokens: None,
        }]
    );
    let failed_overflow = adapter_unit
        .receive(json!({
            "type": "response.done",
            "response": {
                "id": "r2",
                "status": "failed",
                "status_details": {"error": {"code": "context_length_exceeded"}}
            }
        }))
        .unwrap();
    assert_eq!(
        failed_overflow.signals,
        [LifecycleSignal::Recoverable {
            recovery: RecoveryMode::Rebuild,
            reason: "context_length_exceeded".into(),
            wire_limit_tokens: None,
            wait_for_eof: false,
        }]
    );

    // End-to-end: session_expired triggers Rebuild with Continuity Bootstrap, then input_too_large fails fast.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let connect = maka_agent_ports::model::Connect {
        url: format!("ws://{}/realtime", listener.local_addr().unwrap()),
        headers: vec![],
    };
    let continuity = RecordingContinuity::new(continuity_bootstrap());
    let (_tx, input) = mpsc::channel(4);
    let (events, mut output) = mpsc::channel(16);
    let session = Session {
        connect,
        adapter: adapter(RealtimeProtocol::OpenaiRealtime, false),
        setup: setup(),
        input,
        events,
        configured_limit_tokens: None,
        continuity: Some(continuity.clone()),
    };
    let task = tokio::spawn(async move {
        executor()
            .run_realtime(
                &maka_network::Policy::default(),
                allow(),
                session,
                Default::default(),
            )
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let decode = |m: Message| serde_json::from_str::<Value>(m.to_text().unwrap()).unwrap();
        let (conn1, _) = listener.accept().await.unwrap();
        let mut ws1 = tokio_tungstenite::accept_async(conn1).await.unwrap();
        let first = decode(ws1.next().await.unwrap().unwrap());
        assert_eq!(
            first["session"]["truncation"],
            json!({"type": "retention_ratio", "retention_ratio": 0.8})
        );
        ws1.send(Message::text(r#"{"type":"session.updated"}"#))
            .await
            .unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );
        ws1.send(Message::text(
            json!({"type": "error", "error": {"code": "session_expired", "message": "expired"}})
                .to_string(),
        ))
        .await
        .unwrap();
        assert_eq!(output.recv().await, Some(Event::StopAudio));
        assert_eq!(
            output.recv().await,
            Some(Event::ActivityHint(ActivityHint::EpochDrained { epoch: 0 }))
        );

        let (conn2, _) = listener.accept().await.unwrap();
        let mut ws2 = tokio_tungstenite::accept_async(conn2).await.unwrap();
        let second = decode(ws2.next().await.unwrap().unwrap());
        let instructions = second["session"]["instructions"].as_str().unwrap();
        assert!(instructions.contains("Do NOT greet again"));
        assert!(instructions.contains("ALREADY COMPLETED: DelegateToMainModel"));
        ws2.send(Message::text(r#"{"type":"session.updated"}"#))
            .await
            .unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );
        // Non-recoverable error must surface immediately without retrying.
        ws2.send(Message::text(
            json!({"type": "error", "error": {"code": "input_too_large"}}).to_string(),
        ))
        .await
        .unwrap();
        let err = task.await.unwrap().unwrap_err();
        assert!(err.contains("input_too_large"), "unexpected err: {err}");
        assert_eq!(continuity.rebuilds.lock().unwrap().len(), 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn openai_live_recovers_expired_and_connection_lost_but_stops_on_terminal_reasons() {
    use futures_util::{SinkExt, StreamExt};
    use tokio::{net::TcpListener, sync::mpsc};
    use tokio_tungstenite::tungstenite::Message;

    assert!(OpenAiLive::default().capabilities().session_relative_clock);
    assert_eq!(
        OpenAiLive::default().capabilities().window.policy,
        WindowPolicy::ServerManaged
    );

    // Terminal reasons must produce Event::Closed directly, never Recoverable.
    for terminal in ["close_requested", "remote_hangup", "content"] {
        let mut live = OpenAiLive::default();
        live.open(setup()).unwrap();
        live.receive(json!({"type": "session.started"})).unwrap();
        let batch = live
            .receive(json!({"type": "session.closed", "reason": terminal}))
            .unwrap();
        assert_eq!(batch.events, [Event::Closed(terminal.into())]);
        assert!(batch.signals.is_empty());
    }

    // End-to-end: expired -> rebuild, connection_lost -> rebuild, content -> terminal stop without retry.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let connect = maka_agent_ports::model::Connect {
        url: format!("ws://{}/live/sessions", listener.local_addr().unwrap()),
        headers: vec![],
    };
    let continuity = RecordingContinuity::new(continuity_bootstrap());
    let (_tx, input) = mpsc::channel(4);
    let (events, mut output) = mpsc::channel(16);
    let session = Session {
        connect,
        adapter: Box::new(OpenAiLive::default()),
        setup: setup(),
        input,
        events,
        configured_limit_tokens: None,
        continuity: Some(continuity.clone()),
    };
    let task = tokio::spawn(async move {
        executor()
            .run_realtime(
                &maka_network::Policy::default(),
                allow(),
                session,
                Default::default(),
            )
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        for (idx, reason) in [(0u64, "expired"), (1u64, "connection_lost")] {
            let (conn, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(conn).await.unwrap();
            let _start = ws.next().await.unwrap().unwrap();
            ws.send(Message::text(r#"{"type":"session.started"}"#))
                .await
                .unwrap();
            assert_eq!(
                output.recv().await,
                Some(Event::ActivityHint(ActivityHint::Ready))
            );
            ws.send(Message::text(
                json!({"type": "session.closed", "reason": reason}).to_string(),
            ))
            .await
            .unwrap();
            assert_eq!(output.recv().await, Some(Event::StopAudio));
            assert_eq!(
                output.recv().await,
                Some(Event::ActivityHint(ActivityHint::EpochDrained {
                    epoch: idx
                }))
            );
        }
        let (conn, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(conn).await.unwrap();
        let _start = ws.next().await.unwrap().unwrap();
        ws.send(Message::text(r#"{"type":"session.started"}"#))
            .await
            .unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );
        ws.send(Message::text(
            json!({"type": "session.closed", "reason": "content"}).to_string(),
        ))
        .await
        .unwrap();
        assert_eq!(output.recv().await, Some(Event::Closed("content".into())));
        task.await.unwrap().unwrap();
        assert_eq!(continuity.rebuilds.lock().unwrap().len(), 2);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gemini_reattach_falls_back_to_rebuild_when_connect_fails() {
    use futures_util::{SinkExt, StreamExt};
    use tokio::{net::TcpListener, sync::mpsc};
    use tokio_tungstenite::tungstenite::Message;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let connect = maka_agent_ports::model::Connect {
        url: format!("ws://{}/interactions/live", listener.local_addr().unwrap()),
        headers: vec![],
    };
    let continuity = RecordingContinuity::new(continuity_bootstrap());
    let (_tx, input) = mpsc::channel(4);
    let (events, mut output) = mpsc::channel(16);
    let session = Session {
        connect,
        adapter: Box::new(GeminiLive::default()),
        setup: setup(),
        input,
        events,
        configured_limit_tokens: None,
        continuity: Some(continuity.clone()),
    };
    let task = tokio::spawn(async move {
        executor()
            .run_realtime(
                &maka_network::Policy::default(),
                allow(),
                session,
                Default::default(),
            )
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let decode = |m: Message| serde_json::from_str::<Value>(m.to_text().unwrap()).unwrap();
        // Epoch 0: created -> requires_reconnection
        let (c0, _) = listener.accept().await.unwrap();
        let mut ws0 = tokio_tungstenite::accept_async(c0).await.unwrap();
        assert_eq!(
            decode(ws0.next().await.unwrap().unwrap())["event_type"],
            "interaction.create"
        );
        ws0.send(gemini_frame(
            json!({"event_type": "interaction.created", "interaction_id": "ix-1"}),
        ))
        .await
        .unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );
        ws0.send(gemini_frame(
            json!({"event_type": "interaction.requires_reconnection"}),
        ))
        .await
        .unwrap();
        assert_eq!(
            decode(ws0.next().await.unwrap().unwrap())["event_type"],
            "interaction.disconnect"
        );
        assert_eq!(output.recv().await, Some(Event::StopAudio));
        ws0.close(None).await.unwrap();

        // Epoch 1: Reattach attempt fails with server error -> must auto-fallback to Rebuild.
        let (c1, _) = listener.accept().await.unwrap();
        let mut ws1 = tokio_tungstenite::accept_async(c1).await.unwrap();
        assert_eq!(
            decode(ws1.next().await.unwrap().unwrap()),
            json!({"event_type": "interaction.connect", "id": "ix-1"})
        );
        ws1.send(gemini_frame(
            json!({"event_type": "error", "error": {"message": "interaction expired"}}),
        ))
        .await
        .unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::ActivityHint(ActivityHint::EpochDrained { epoch: 1 }))
        );

        // Epoch 2: Automatic fallback to fresh interaction.create with Continuity Bootstrap!
        let (c2, _) = listener.accept().await.unwrap();
        let mut ws2 = tokio_tungstenite::accept_async(c2).await.unwrap();
        let create = decode(ws2.next().await.unwrap().unwrap());
        assert_eq!(create["event_type"], "interaction.create");
        assert!(
            create["input"]
                .as_str()
                .unwrap()
                .contains("Do NOT greet again")
        );
        ws2.send(gemini_frame(
            json!({"event_type": "interaction.created", "interaction_id": "ix-2"}),
        ))
        .await
        .unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );
        ws2.send(gemini_frame(json!({"event_type": "interaction.completed"})))
            .await
            .unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::Closed("interaction.completed".into()))
        );
        task.await.unwrap().unwrap();
        assert_eq!(continuity.rebuilds.lock().unwrap().len(), 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn minicpm_known_limit_prewarms_waits_for_silent_gap_drains_and_isolates_epoch() {
    use futures_util::{SinkExt, StreamExt};
    use tokio::{net::TcpListener, sync::mpsc};
    use tokio_tungstenite::tungstenite::Message;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let connect = maka_agent_ports::model::Connect {
        url: format!("ws://{}/backend", listener.local_addr().unwrap()),
        headers: vec![],
    };
    let continuity = RecordingContinuity::new(continuity_bootstrap());
    let (tx, input) = mpsc::channel(8);
    let (events, mut output) = mpsc::channel(16);
    let session = Session {
        connect,
        adapter: Box::new(MiniCpmOmniFc::default()),
        setup: setup(),
        input,
        events,
        configured_limit_tokens: None, // Authoritative limit arrives on wire via session.created!
        continuity: Some(continuity.clone()),
    };
    let task = tokio::spawn(async move {
        executor()
            .run_realtime(
                &maka_network::Policy::default(),
                allow(),
                session,
                Default::default(),
            )
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let decode = |m: Message| serde_json::from_str::<Value>(m.to_text().unwrap()).unwrap();
        let (c0, _) = listener.accept().await.unwrap();
        let mut ws0 = tokio_tungstenite::accept_async(c0).await.unwrap();
        assert_eq!(decode(ws0.next().await.unwrap().unwrap())["type"], "session.init");
        ws0.send(Message::text(
            json!({"type": "session.created", "metrics": {"kv_cache_length": 1024, "n_ctx": 16384}})
                .to_string(),
        ))
        .await
        .unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );
        assert_eq!(
            decode(ws0.next().await.unwrap().unwrap())["type"],
            "input.standalone_event"
        );

        // Push unit 0 while Baka speaks and invokes a tool.
        let mut m0 = media();
        m0.force_listen = false;
        tx.send(Input::Media(m0)).await.unwrap();
        assert_eq!(decode(ws0.next().await.unwrap().unwrap())["type"], "input.append");

        // 65% watermark (10650 / 16384) -> triggers non-blocking prewarm.
        ws0.send(Message::text(
            json!({"type": "response.unit.metrics", "kv_cache_length": 10650}).to_string(),
        ))
        .await
        .unwrap();
        // Baka emits audio (speaking) and tool call on unit 0.
        ws0.send(Message::text(
            json!({"type": "response.spoken.delta", "unit_index": 0, "audio": "AACAPw==", "sample_rate": 24000, "steps": [{"kind": "text", "text": "正在处理。"}]})
                .to_string(),
        ))
        .await
        .unwrap();
        ws0.send(Message::text(
            json!({"type": "response.spoken.end", "unit_index": 0, "reason": "turn_eos"}).to_string(),
        ))
        .await
        .unwrap();
        ws0.send(Message::text(
            json!({"type": "response.tool_call.done", "unit_index": 0, "tool_call_id": "tc_1", "call": {"name": "add", "arguments": {"a": 1, "b": 2}}})
                .to_string(),
        ))
        .await
        .unwrap();
        ws0.send(Message::text(
            json!({"type": "response.unit.committed", "unit_index": 0}).to_string(),
        ))
        .await
        .unwrap();
        // Now reach 82% (13435 / 16384) while Baka audio is still playing and tc_1 is in-flight!
        ws0.send(Message::text(
            json!({"type": "response.unit.metrics", "kv_cache_length": 13435}).to_string(),
        ))
        .await
        .unwrap();

        // Drain expected events from unit 0.
        let mut saw_tool = false;
        let mut saw_audio = false;
        while !saw_tool || !saw_audio {
            match output.recv().await.unwrap() {
                Event::BakaAudio { output: Output::Fc { generation: 0, unit: 0 }, .. } => saw_audio = true,
                Event::Action(ActionRequest::ToolCall { id, .. }) if id == "tc_1" => saw_tool = true,
                _ => {}
            }
        }
        assert_eq!(*continuity.prewarms.lock().unwrap(), vec![Some(16384)]);
        // Must NOT send session.close while audio is playing or tool call is unresolved.
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(80), ws0.next())
                .await
                .is_err(),
            "must wait for silent gap at 82%"
        );

        // Finish playout and return tool result -> enters silent gap -> triggers begin_drain.
        // Because unit 0 is already committed and draining stops sending new units, adapter sends
        // session.close immediately without deadlocking on an unreachable next unit.started receipt.
        tx.send(Input::Playout(playback(
            Output::Fc { generation: 0, unit: 0 },
            Playback::Complete,
        )))
        .await
        .unwrap();
        tx.send(Input::Context(result("tc_1"))).await.unwrap();
        assert_eq!(
            decode(ws0.next().await.unwrap().unwrap())["type"],
            "input.tool_result"
        );
        let close_frame = decode(ws0.next().await.unwrap().unwrap());
        assert_eq!(close_frame["type"], "session.close");
        // Single-slot guarantee: must not connect epoch 1 until server closes old WS (EOF).
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), listener.accept())
                .await
                .is_err()
        );
        ws0.close(None).await.unwrap();

        // Epoch 1 opens with Continuity Bootstrap (Verbatim Tail + ActionReceipts + Framing).
        let (c1, _) = listener.accept().await.unwrap();
        let mut ws1 = tokio_tungstenite::accept_async(c1).await.unwrap();
        assert_eq!(decode(ws1.next().await.unwrap().unwrap())["type"], "session.init");
        ws1.send(Message::text(
            json!({"type": "session.created", "metrics": {"kv_cache_length": 512, "n_ctx": 16384}})
                .to_string(),
        ))
        .await
        .unwrap();
        let injected = decode(ws1.next().await.unwrap().unwrap());
        assert_eq!(injected["type"], "input.standalone_event");
        let content = injected["content"].as_str().unwrap();
        assert!(content.contains("Do NOT greet again"));
        assert!(content.contains("ALREADY COMPLETED: DelegateToMainModel"));
        assert!(content.contains("User: continue the refactor"));
        assert!(content.contains("Earlier summary: agreed on zero-guess calibration."));

        // Drain events until epoch 1 Ready.
        let mut saw_epoch_drained = false;
        loop {
            match output.recv().await.unwrap() {
                Event::ActivityHint(ActivityHint::EpochDrained { epoch: 0 }) => {
                    saw_epoch_drained = true;
                }
                Event::ActivityHint(ActivityHint::Ready) if saw_epoch_drained => break,
                _ => {}
            }
        }
        // Stale epoch 0 playout and tool result must be silently fenced out, never poisoning epoch 1!
        tx.send(Input::Playout(playback(
            Output::Fc { generation: 0, unit: 0 },
            Playback::Interrupted,
        )))
        .await
        .unwrap();
        tx.send(Input::Context(result("tc_1"))).await.unwrap();
        // Epoch 1 emits audio tagged with generation: 1.
        ws1.send(Message::text(
            json!({"type": "response.spoken.delta", "unit_index": 0, "audio": "AACAPw==", "sample_rate": 24000})
                .to_string(),
        ))
        .await
        .unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::BakaAudio {
                bytes: 1f32.to_le_bytes().to_vec(),
                output: Output::Fc { generation: 1, unit: 0 },
            })
        );
        ws1.send(Message::text(
            json!({"type": "session.closed", "reason": "done"}).to_string(),
        ))
        .await
        .unwrap();
        assert_eq!(output.recv().await, Some(Event::Closed("done".into())));
        task.await.unwrap().unwrap();
        assert_eq!(
            *continuity.rebuilds.lock().unwrap(),
            vec![RollBudget {
                effective_limit_tokens: Some(16384),
                tighten: false,
            }]
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn minicpm_unknown_limit_calibrates_from_context_full_then_rolls_proactively_at_80_percent() {
    use futures_util::{SinkExt, StreamExt};
    use tokio::{net::TcpListener, sync::mpsc};
    use tokio_tungstenite::tungstenite::Message;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let connect = maka_agent_ports::model::Connect {
        url: format!("ws://{}/backend", listener.local_addr().unwrap()),
        headers: vec![],
    };
    let continuity = RecordingContinuity::new(continuity_bootstrap());
    let (tx, input) = mpsc::channel(4);
    let (events, mut output) = mpsc::channel(16);
    let session = Session {
        connect,
        adapter: Box::new(MiniCpmOmniFc::default()),
        setup: setup(),
        input,
        events,
        configured_limit_tokens: None, // Unknown server limit! Must NOT guess 16K.
        continuity: Some(continuity.clone()),
    };
    let task = tokio::spawn(async move {
        executor()
            .run_realtime(
                &maka_network::Policy::default(),
                allow(),
                session,
                Default::default(),
            )
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let decode = |m: Message| serde_json::from_str::<Value>(m.to_text().unwrap()).unwrap();
        // Epoch 0: unknown limit; 20000 tokens must NOT trigger a guessed 16K roll.
        let (c0, _) = listener.accept().await.unwrap();
        let mut ws0 = tokio_tungstenite::accept_async(c0).await.unwrap();
        assert_eq!(
            decode(ws0.next().await.unwrap().unwrap())["type"],
            "session.init"
        );
        ws0.send(Message::text(
            json!({"type": "session.created"}).to_string(),
        ))
        .await
        .unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );
        let _ = ws0.next().await.unwrap().unwrap(); // initial standalone_event
        ws0.send(Message::text(
            json!({"type": "response.unit.metrics", "kv_cache_length": 20000}).to_string(),
        ))
        .await
        .unwrap();
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(80), ws0.next())
                .await
                .is_err(),
            "must NOT proactively roll when server limit is unknown"
        );
        // Server finally hits context_full at 24000 -> supervisor calibrates observed_limit = 24000 and rebuilds.
        ws0.send(Message::text(
            json!({"type": "response.unit.metrics", "kv_cache_length": 24000}).to_string(),
        ))
        .await
        .unwrap();
        ws0.send(Message::text(
            json!({"type": "session.closed", "reason": "context_full"}).to_string(),
        ))
        .await
        .unwrap();
        assert_eq!(output.recv().await, Some(Event::StopAudio));
        // Passive context_full must also wait for server WS EOF before opening the next slot.
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), listener.accept())
                .await
                .is_err()
        );
        ws0.close(None).await.unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::ActivityHint(ActivityHint::EpochDrained { epoch: 0 }))
        );

        // Epoch 1: observed_limit is now 24000 -> 65% (15600) prewarms, 80% (19200) proactively rolls cleanly!
        let (c1, _) = listener.accept().await.unwrap();
        let mut ws1 = tokio_tungstenite::accept_async(c1).await.unwrap();
        assert_eq!(
            decode(ws1.next().await.unwrap().unwrap())["type"],
            "session.init"
        );
        ws1.send(Message::text(
            json!({"type": "session.created"}).to_string(),
        ))
        .await
        .unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );
        let _ = ws1.next().await.unwrap().unwrap(); // rebuilt standalone_event
        // Normal interactive progress in epoch 1 (model replies and finishes playout).
        ws1.send(Message::text(
            json!({"type": "response.spoken.delta", "unit_index": 0, "audio": "AACAPw==", "sample_rate": 24000})
                .to_string(),
        ))
        .await
        .unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::BakaAudio {
                bytes: 1f32.to_le_bytes().to_vec(),
                output: Output::Fc { generation: 1, unit: 0 },
            })
        );
        tx.send(Input::Playout(playback(
            Output::Fc { generation: 1, unit: 0 },
            Playback::Complete,
        )))
        .await
        .unwrap();
        ws1.send(Message::text(
            json!({"type": "response.unit.metrics", "kv_cache_length": 15600}).to_string(),
        ))
        .await
        .unwrap();
        ws1.send(Message::text(
            json!({"type": "response.unit.metrics", "kv_cache_length": 19200}).to_string(),
        ))
        .await
        .unwrap();
        assert_eq!(
            decode(ws1.next().await.unwrap().unwrap())["type"],
            "session.close"
        );
        ws1.close(None).await.unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::ActivityHint(ActivityHint::EpochDrained { epoch: 1 }))
        );

        // Epoch 2 opens cleanly without ever hitting context_full again.
        let (c2, _) = listener.accept().await.unwrap();
        let mut ws2 = tokio_tungstenite::accept_async(c2).await.unwrap();
        assert_eq!(
            decode(ws2.next().await.unwrap().unwrap())["type"],
            "session.init"
        );
        ws2.send(Message::text(
            json!({"type": "session.closed", "reason": "done"}).to_string(),
        ))
        .await
        .unwrap();
        assert_eq!(output.recv().await, Some(Event::Closed("done".into())));
        task.await.unwrap().unwrap();
        assert_eq!(*continuity.prewarms.lock().unwrap(), vec![Some(24000)]);
        assert_eq!(
            *continuity.rebuilds.lock().unwrap(),
            vec![
                RollBudget {
                    effective_limit_tokens: Some(24000),
                    tighten: false,
                },
                RollBudget {
                    effective_limit_tokens: Some(24000),
                    tighten: false,
                },
            ]
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn minicpm_90_percent_forces_preemption_and_circuit_breaker_stops_loops() {
    use futures_util::{SinkExt, StreamExt};
    use tokio::{net::TcpListener, sync::mpsc};
    use tokio_tungstenite::tungstenite::Message;

    // Part A: 90% forces StopAudio + begin_drain even while Baka audio is actively playing,
    // and immediate post-rebuild context_full tightens once then trips the loop guard.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let connect = maka_agent_ports::model::Connect {
        url: format!("ws://{}/backend", listener.local_addr().unwrap()),
        headers: vec![],
    };
    let continuity = RecordingContinuity::new(continuity_bootstrap());
    let (tx, input) = mpsc::channel(8);
    let (events, mut output) = mpsc::channel(16);
    let session = Session {
        connect,
        adapter: Box::new(MiniCpmOmniFc::default()),
        setup: setup(),
        input,
        events,
        configured_limit_tokens: Some(10_000),
        continuity: Some(continuity.clone()),
    };
    let task = tokio::spawn(async move {
        executor()
            .run_realtime(
                &maka_network::Policy::default(),
                allow(),
                session,
                Default::default(),
            )
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let decode = |m: Message| serde_json::from_str::<Value>(m.to_text().unwrap()).unwrap();
        let (c0, _) = listener.accept().await.unwrap();
        let mut ws0 = tokio_tungstenite::accept_async(c0).await.unwrap();
        let _ = ws0.next().await.unwrap().unwrap();
        ws0.send(Message::text(json!({"type": "session.created"}).to_string()))
            .await
            .unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );
        let _ = ws0.next().await.unwrap().unwrap();
        // Push two units: unit 0 audio is confirmed Played; unit 1 audio is still Queued (unplayed).
        for u in 0..2u64 {
            let mut m = media();
            m.force_listen = false;
            tx.send(Input::Media(m)).await.unwrap();
            assert_eq!(decode(ws0.next().await.unwrap().unwrap())["type"], "input.append");
            ws0.send(Message::text(
                json!({"type": "response.unit.committed", "unit_index": u}).to_string(),
            ))
            .await
            .unwrap();
        }
        ws0.send(Message::text(
            json!({"type": "response.spoken.delta", "unit_index": 0, "audio": "AACAPw==", "sample_rate": 24000, "steps": [{"kind": "text", "text": "已听到。"}]})
                .to_string(),
        ))
        .await
        .unwrap();
        let _ = output.recv().await.unwrap(); // BakaAudio unit 0
        let _ = output.recv().await.unwrap(); // Transcript::Updated unit 0
        tx.send(Input::Playout(playback(
            Output::Fc { generation: 0, unit: 0 },
            Playback::Complete,
        )))
        .await
        .unwrap();
        ws0.send(Message::text(
            json!({"type": "response.spoken.delta", "unit_index": 1, "audio": "AACAPw==", "sample_rate": 24000, "steps": [{"kind": "text", "text": "未播放。"}]})
                .to_string(),
        ))
        .await
        .unwrap();
        let _ = output.recv().await.unwrap(); // BakaAudio unit 1 (still Queued!)
        let _ = output.recv().await.unwrap(); // Transcript::Updated unit 1
        // 90% (9000/10000) preempts while unit 1 is still Queued: must finalize ONLY confirmed "已听到。"
        // and never fabricate "未播放。" as an aligned prefix.
        ws0.send(Message::text(
            json!({"type": "response.unit.metrics", "kv_cache_length": 9000}).to_string(),
        ))
        .await
        .unwrap();
        assert_eq!(
            decode(ws0.next().await.unwrap().unwrap())["type"],
            "session.close"
        );
        ws0.close(None).await.unwrap();
        let mut saw_stop = false;
        let mut finalized = Vec::new();
        loop {
            match output.recv().await.unwrap() {
                Event::StopAudio => saw_stop = true,
                Event::Transcript(TranscriptEvent::Finalized { text, interrupted: true, .. }) => {
                    finalized.push(text);
                }
                Event::ActivityHint(ActivityHint::EpochDrained { epoch: 0 }) => break,
                _ => {}
            }
        }
        assert!(saw_stop, "90% preemption must emit StopAudio");
        assert_eq!(finalized, vec!["已听到。".to_owned()]);

        // Epoch 1: immediately hits context_full before any reply -> supervisor tightens budget once.
        let (c1, _) = listener.accept().await.unwrap();
        let mut ws1 = tokio_tungstenite::accept_async(c1).await.unwrap();
        let _ = ws1.next().await.unwrap().unwrap();
        ws1.send(Message::text(json!({"type": "session.created"}).to_string()))
            .await
            .unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );
        let _ = ws1.next().await.unwrap().unwrap();
        ws1.send(Message::text(
            json!({"type": "session.closed", "diagnostic": {"violation": "context_full"}})
                .to_string(),
        ))
        .await
        .unwrap();
        assert_eq!(output.recv().await, Some(Event::StopAudio));
        ws1.close(None).await.unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::ActivityHint(ActivityHint::EpochDrained { epoch: 1 }))
        );

        // Epoch 2 (already tightened): hits context_full immediately again -> must abort, no infinite loop!
        let (c2, _) = listener.accept().await.unwrap();
        let mut ws2 = tokio_tungstenite::accept_async(c2).await.unwrap();
        let _ = ws2.next().await.unwrap().unwrap();
        ws2.send(Message::text(json!({"type": "session.created"}).to_string()))
            .await
            .unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );
        let _ = ws2.next().await.unwrap().unwrap();
        ws2.send(Message::text(
            json!({"type": "session.closed", "reason": "context_full"}).to_string(),
        ))
        .await
        .unwrap();
        let err = task.await.unwrap().unwrap_err();
        assert!(err.contains("immediately after rebuild"), "unexpected err: {err}");
        let rebuilds = continuity.rebuilds.lock().unwrap().clone();
        assert_eq!(
            rebuilds,
            vec![
                RollBudget {
                    effective_limit_tokens: Some(10_000),
                    tighten: false,
                },
                RollBudget {
                    effective_limit_tokens: Some(10_000),
                    tighten: true,
                },
            ]
        );
    })
    .await
    .unwrap();

    // Part B: 3 consecutive unexpected WS EOFs exhaust the circuit breaker on the 4th failure.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let connect = maka_agent_ports::model::Connect {
        url: format!("ws://{}/backend", listener.local_addr().unwrap()),
        headers: vec![],
    };
    let (_tx, input) = mpsc::channel(4);
    let (events, mut output) = mpsc::channel(16);
    let session = Session {
        connect,
        adapter: Box::new(MiniCpmOmniFc::default()),
        setup: setup(),
        input,
        events,
        configured_limit_tokens: None,
        continuity: None,
    };
    let task = tokio::spawn(async move {
        executor()
            .run_realtime(
                &maka_network::Policy::default(),
                allow(),
                session,
                Default::default(),
            )
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        // Initial connection + 3 retries = 4 connections total, then circuit breaker trips.
        for _ in 0..4 {
            let (conn, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(conn).await.unwrap();
            let _ = ws.next().await.unwrap().unwrap();
            ws.send(Message::text(
                json!({"type": "session.created"}).to_string(),
            ))
            .await
            .unwrap();
            loop {
                if matches!(
                    output.recv().await,
                    Some(Event::ActivityHint(ActivityHint::Ready))
                ) {
                    break;
                }
            }
            ws.close(None).await.unwrap();
        }
        let err = task.await.unwrap().unwrap_err();
        assert!(err.contains("circuit breaker"), "unexpected err: {err}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn reconnecting_drains_50hz_media_and_stale_tool_results_without_deadlock() {
    use futures_util::{SinkExt, StreamExt};
    use tokio::{
        net::TcpListener,
        sync::{Notify, mpsc},
        time::{Duration, timeout},
    };
    use tokio_tungstenite::tungstenite::Message;

    struct GateContinuity {
        entered: std::sync::Arc<Notify>,
        release: std::sync::Arc<Notify>,
    }

    impl ContinuitySource for GateContinuity {
        fn prewarm(&self, _: Option<u32>) {}
        fn rebuild_bootstrap(&self, _budget: RollBudget) -> ContinuityFuture {
            let entered = self.entered.clone();
            let release = self.release.clone();
            Box::pin(async move {
                entered.notify_one();
                release.notified().await;
                Ok(continuity_bootstrap())
            })
        }
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let connect = maka_agent_ports::model::Connect {
        url: format!("ws://{}/backend", listener.local_addr().unwrap()),
        headers: vec![],
    };
    let entered = std::sync::Arc::new(Notify::new());
    let release = std::sync::Arc::new(Notify::new());
    let continuity = std::sync::Arc::new(GateContinuity {
        entered: entered.clone(),
        release: release.clone(),
    });
    // Tiny 2-slot input channel to expose any deadlock immediately.
    let (tx, input) = mpsc::channel(2);
    let (events, mut output) = mpsc::channel(16);
    let session = Session {
        connect,
        adapter: Box::new(MiniCpmOmniFc::default()),
        setup: setup(),
        input,
        events,
        configured_limit_tokens: Some(10_000),
        continuity: Some(continuity),
    };
    let task = tokio::spawn(async move {
        executor()
            .run_realtime(
                &maka_network::Policy::default(),
                allow(),
                session,
                Default::default(),
            )
            .await
    });
    timeout(Duration::from_secs(5), async {
        let decode = |m: Message| serde_json::from_str::<Value>(m.to_text().unwrap()).unwrap();
        let (c0, _) = listener.accept().await.unwrap();
        let mut ws0 = tokio_tungstenite::accept_async(c0).await.unwrap();
        let _ = ws0.next().await.unwrap().unwrap();
        ws0.send(Message::text(
            json!({"type": "session.created"}).to_string(),
        ))
        .await
        .unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );
        let _ = ws0.next().await.unwrap().unwrap();

        // Trigger proactive drain -> rebuild_bootstrap blocks on release.
        ws0.send(Message::text(
            json!({"type": "response.unit.metrics", "kv_cache_length": 8000}).to_string(),
        ))
        .await
        .unwrap();
        assert_eq!(
            decode(ws0.next().await.unwrap().unwrap())["type"],
            "session.close"
        );
        ws0.close(None).await.unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::ActivityHint(ActivityHint::EpochDrained { epoch: 0 }))
        );
        entered.notified().await;

        // While supervisor is awaiting rebuild_bootstrap, hammer the 2-slot input channel with
        // 30 media frames plus stale tool results (simulating 50Hz desktop audio + driver writes).
        for i in 0..30 {
            tx.send(Input::Media(media())).await.unwrap();
            if i % 5 == 0 {
                tx.send(Input::Context(result("stale_tc"))).await.unwrap();
            }
        }
        release.notify_one();

        let (c1, _) = listener.accept().await.unwrap();
        let mut ws1 = tokio_tungstenite::accept_async(c1).await.unwrap();
        assert_eq!(
            decode(ws1.next().await.unwrap().unwrap())["type"],
            "session.init"
        );
        ws1.send(Message::text(
            json!({"type": "session.created"}).to_string(),
        ))
        .await
        .unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );
        // Only the fresh standalone_event is sent; none of the stale media frames leaked into epoch 1.
        assert_eq!(
            decode(ws1.next().await.unwrap().unwrap())["type"],
            "input.standalone_event"
        );
        assert!(
            timeout(Duration::from_millis(80), ws1.next())
                .await
                .is_err(),
            "stale media from reconnecting window must not leak into new epoch"
        );
        ws1.send(Message::text(
            json!({"type": "session.closed", "reason": "done"}).to_string(),
        ))
        .await
        .unwrap();
        assert_eq!(output.recv().await, Some(Event::Closed("done".into())));
        task.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hangup_after_epoch_rotation_sends_close_once_and_hits_timeout_without_spinning() {
    use futures_util::{SinkExt, StreamExt};
    use tokio::{
        net::TcpListener,
        sync::mpsc,
        time::{Duration, timeout},
    };
    use tokio_tungstenite::tungstenite::Message;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let connect = maka_agent_ports::model::Connect {
        url: format!("ws://{}/backend", listener.local_addr().unwrap()),
        headers: vec![],
    };
    let (tx, input) = mpsc::channel(4);
    let (events, mut output) = mpsc::channel(16);
    let session = Session {
        connect,
        adapter: Box::new(MiniCpmOmniFc::default()),
        setup: setup(),
        input,
        events,
        configured_limit_tokens: Some(10_000),
        continuity: None,
    };
    let task = tokio::spawn(async move {
        executor()
            .run_realtime(
                &maka_network::Policy::default(),
                allow(),
                session,
                Default::default(),
            )
            .await
    });
    timeout(Duration::from_secs(6), async {
        let decode = |m: Message| serde_json::from_str::<Value>(m.to_text().unwrap()).unwrap();
        // Rotate from epoch 0 to epoch 1 first.
        let (c0, _) = listener.accept().await.unwrap();
        let mut ws0 = tokio_tungstenite::accept_async(c0).await.unwrap();
        let _ = ws0.next().await.unwrap().unwrap();
        ws0.send(Message::text(
            json!({"type": "session.created"}).to_string(),
        ))
        .await
        .unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );
        let _ = ws0.next().await.unwrap().unwrap();
        ws0.send(Message::text(
            json!({"type": "response.unit.metrics", "kv_cache_length": 8000}).to_string(),
        ))
        .await
        .unwrap();
        assert_eq!(
            decode(ws0.next().await.unwrap().unwrap())["type"],
            "session.close"
        );
        ws0.close(None).await.unwrap();

        // Epoch 1 becomes Active, then caller drops input (hangup) while peer never closes.
        let (c1, _) = listener.accept().await.unwrap();
        let mut ws1 = tokio_tungstenite::accept_async(c1).await.unwrap();
        let _ = ws1.next().await.unwrap().unwrap();
        ws1.send(Message::text(
            json!({"type": "session.created"}).to_string(),
        ))
        .await
        .unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );
        drop(tx);

        // Expect exactly ONE session.close frame, never a spin loop.
        assert_eq!(
            decode(ws1.next().await.unwrap().unwrap())["type"],
            "session.close"
        );
        let peer = async {
            while let Ok(Some(Ok(msg))) = timeout(Duration::from_millis(250), ws1.next()).await {
                if let Message::Text(text) = msg {
                    panic!("unexpected duplicate frame while closing: {text}");
                }
            }
        };
        let (result, ()) = tokio::join!(task, peer);
        let err = result.unwrap().unwrap_err();
        assert!(
            err.contains("did not acknowledge session close"),
            "unexpected err: {err}"
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gemini_reattach_preserves_in_flight_tool_result() {
    use futures_util::{SinkExt, StreamExt};
    use tokio::{
        net::TcpListener,
        sync::mpsc,
        time::{Duration, timeout},
    };
    use tokio_tungstenite::tungstenite::Message;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let connect = maka_agent_ports::model::Connect {
        url: format!("ws://{}/interactions/live", listener.local_addr().unwrap()),
        headers: vec![],
    };
    let (tx, input) = mpsc::channel(8);
    let (events, mut output) = mpsc::channel(16);
    let session = Session {
        connect,
        adapter: Box::new(GeminiLive::default()),
        setup: setup(),
        input,
        events,
        configured_limit_tokens: None,
        continuity: None,
    };
    let task = tokio::spawn(async move {
        executor()
            .run_realtime(
                &maka_network::Policy::default(),
                allow(),
                session,
                Default::default(),
            )
            .await
    });
    timeout(Duration::from_secs(5), async {
        let decode = |m: Message| serde_json::from_str::<Value>(m.to_text().unwrap()).unwrap();
        let (c0, _) = listener.accept().await.unwrap();
        let mut ws0 = tokio_tungstenite::accept_async(c0).await.unwrap();
        assert_eq!(
            decode(ws0.next().await.unwrap().unwrap())["event_type"],
            "interaction.create"
        );
        ws0.send(gemini_frame(
            json!({"event_type": "interaction.created", "interaction_id": "ix-tool"}),
        ))
        .await
        .unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );
        // Server issues two in-flight function calls and audio on socket_epoch 0.
        ws0.send(gemini_frame(
            json!({"event_type": "output.audio.append", "stream_id": "s0", "data": "AQA="}),
        ))
        .await
        .unwrap();
        ws0.send(gemini_frame(json!({
            "event_type": "function_call", "call_id": "tc_mid", "name": "add", "arguments": {"a": 1}
        })))
        .await
        .unwrap();
        ws0.send(gemini_frame(json!({
            "event_type": "function_call", "call_id": "tc_after", "name": "add", "arguments": {"a": 2}
        })))
        .await
        .unwrap();
        let old_output = match output.recv().await.unwrap() {
            Event::BakaAudio { output, .. } => output,
            other => panic!("expected BakaAudio, got {other:?}"),
        };
        assert_eq!(
            output.recv().await,
            Some(Event::Action(ActionRequest::ToolCall {
                interrupt: 0,
                id: "tc_mid".into(),
                name: "add".into(),
                arguments: json!({"a": 1}),
            }))
        );
        assert_eq!(
            output.recv().await,
            Some(Event::Action(ActionRequest::ToolCall {
                interrupt: 0,
                id: "tc_after".into(),
                name: "add".into(),
                arguments: json!({"a": 2}),
            }))
        );

        // Server asks for reconnection -> client disconnects -> wait for EOF.
        ws0.send(gemini_frame(
            json!({"event_type": "interaction.requires_reconnection"}),
        ))
        .await
        .unwrap();
        let disconnect = loop {
            let f = decode(ws0.next().await.unwrap().unwrap());
            if f["event_type"] == "interaction.disconnect" {
                break f;
            }
        };
        assert_eq!(disconnect["event_type"], "interaction.disconnect");
        assert_eq!(output.recv().await, Some(Event::StopAudio));

        // Send tc_mid WHILE reattaching (buffered for same tool_epoch).
        tx.send(Input::Context(result("tc_mid"))).await.unwrap();
        ws0.close(None).await.unwrap();

        let (c1, _) = listener.accept().await.unwrap();
        let mut ws1 = tokio_tungstenite::accept_async(c1).await.unwrap();
        assert_eq!(
            decode(ws1.next().await.unwrap().unwrap()),
            json!({"event_type": "interaction.connect", "id": "ix-tool"})
        );
        ws1.send(gemini_frame(json!({"event_type": "interaction.connected"})))
            .await
            .unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );
        // Buffered tc_mid result must be flushed immediately after interaction.connected!
        let mid_res = loop {
            let f = decode(ws1.next().await.unwrap().unwrap());
            if f["event_type"] == "function_result" {
                break f;
            }
        };
        assert_eq!(mid_res["call_id"], "tc_mid");

        // Stale socket_epoch 0 playout is fenced out, while tc_after (same tool_epoch) succeeds!
        tx.send(Input::Playout(playback(old_output, Playback::Interrupted)))
            .await
            .unwrap();
        tx.send(Input::Context(result("tc_after"))).await.unwrap();
        let after_res = loop {
            let f = decode(ws1.next().await.unwrap().unwrap());
            if f["event_type"] == "function_result" {
                break f;
            }
        };
        assert_eq!(after_res["call_id"], "tc_after");

        ws1.send(gemini_frame(json!({"event_type": "interaction.completed"})))
            .await
            .unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::Closed("interaction.completed".into()))
        );
        task.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}

#[test]
fn minicpm_draining_dispatches_in_flight_unit_tool_call_and_only_flushes_played_speech() {
    let mut fc = MiniCpmOmniFc::default();
    fc.open(setup()).unwrap();
    fc.receive(json!({"type": "session.created"})).unwrap();
    for _ in 0..2 {
        let mut m = media();
        m.force_listen = false;
        fc.push_media(m).unwrap();
    }
    // Unit 0 played and confirmed; unit 1 is still in-flight on the server when draining starts.
    fc.receive(json!({
        "type": "response.spoken.delta", "unit_index": 0,
        "audio": "AACAPw==", "sample_rate": 24000,
        "steps": [{"kind": "text", "text": "已播完前缀。"}]
    }))
    .unwrap();
    fc.receive(json!({"type": "response.unit.committed", "unit_index": 0}))
        .unwrap();
    fc.report_playout(playback(
        Output::Fc {
            generation: 0,
            unit: 0,
        },
        Playback::Complete,
    ));

    let start_drain = fc.begin_drain().unwrap();
    assert!(start_drain.send.is_empty());
    // Unit 1 produces unplayed Queued audio + a tool_call while draining ->
    // tool_call must NOT be dropped, confirmed unit 0 prefix IS finalized,
    // and unplayed unit 1 Queued speech must NOT be fabricated as aligned_prefix!
    fc.receive(json!({
        "type": "response.spoken.delta", "unit_index": 1,
        "audio": "AACAPw==", "sample_rate": 24000,
        "steps": [{"kind": "text", "text": "未播放后缀"}]
    }))
    .unwrap();
    fc.receive(json!({
        "type": "response.tool_call.done", "unit_index": 1,
        "tool_call_id": "tc_drain",
        "call": {"name": "add", "arguments": {"a": 3}}
    }))
    .unwrap();
    let committed = fc
        .receive(json!({"type": "response.unit.committed", "unit_index": 1}))
        .unwrap();
    assert_eq!(committed.send, [json!({"type": "session.close"})]);
    assert!(committed.signals.is_empty(), "must wait for server WS EOF");
    assert!(
        fc.close().is_none(),
        "close() must be None once session.close is sent"
    );
    assert!(
        committed.events.iter().any(|e| matches!(
            e,
            Event::Action(ActionRequest::ToolCall { id, .. }) if id == "tc_drain"
        )),
        "in-flight tool call during drain must be dispatched: {:?}",
        committed.events
    );
    let finalized: Vec<&str> = committed
        .events
        .iter()
        .filter_map(|e| match e {
            Event::Transcript(TranscriptEvent::Finalized {
                text,
                interrupted: true,
                ..
            }) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        finalized,
        vec!["已播完前缀。"],
        "must finalize only provably Played prefix and never fabricate Queued speech"
    );
}

#[tokio::test]
async fn minicpm_immediate_high_usage_after_rebuild_tightens_and_trips_circuit_breaker() {
    use futures_util::{SinkExt, StreamExt};
    use tokio::{
        net::TcpListener,
        sync::mpsc,
        time::{Duration, timeout},
    };
    use tokio_tungstenite::tungstenite::Message;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let connect = maka_agent_ports::model::Connect {
        url: format!("ws://{}/backend", listener.local_addr().unwrap()),
        headers: vec![],
    };
    let continuity = RecordingContinuity::new(continuity_bootstrap());
    let (_tx, input) = mpsc::channel(4);
    let (events, mut output) = mpsc::channel(16);
    let session = Session {
        connect,
        adapter: Box::new(MiniCpmOmniFc::default()),
        setup: setup(),
        input,
        events,
        configured_limit_tokens: Some(10_000),
        continuity: Some(continuity.clone()),
    };
    let task = tokio::spawn(async move {
        executor()
            .run_realtime(
                &maka_network::Policy::default(),
                allow(),
                session,
                Default::default(),
            )
            .await
    });
    timeout(Duration::from_secs(10), async {
        let decode = |m: Message| serde_json::from_str::<Value>(m.to_text().unwrap()).unwrap();
        // Epoch 0 hits 85% -> normal rebuild (tighten=false).
        // Epochs 1, 2, 3 immediately report 85% on session.created with zero progress ->
        // tighten=true + passive retries -> 4th immediate reroll trips circuit breaker!
        for round in 0..5 {
            let (conn, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(conn).await.unwrap();
            let _ = ws.next().await.unwrap().unwrap();
            ws.send(Message::text(
                json!({"type": "session.created", "metrics": {"kv_cache_length": 8500}})
                    .to_string(),
            ))
            .await
            .unwrap();
            loop {
                if matches!(
                    output.recv().await,
                    Some(Event::ActivityHint(ActivityHint::Ready))
                ) {
                    break;
                }
            }
            let _ = ws.next().await.unwrap().unwrap(); // standalone_event
            assert_eq!(
                decode(ws.next().await.unwrap().unwrap())["type"],
                "session.close",
                "round {round} should drain"
            );
            ws.close(None).await.unwrap();
        }
        let err = task.await.unwrap().unwrap_err();
        assert!(
            err.contains("circuit breaker"),
            "expected circuit breaker, got: {err}"
        );
        let rebuilds = continuity.rebuilds.lock().unwrap().clone();
        assert_eq!(rebuilds.len(), 4);
        assert!(!rebuilds[0].tighten);
        assert!(rebuilds[1].tighten);
        assert!(rebuilds[2].tighten);
        assert!(rebuilds[3].tighten);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn overflow_diagnostic_explicit_limit_overrides_configured_limit() {
    use futures_util::{SinkExt, StreamExt};
    use tokio::{
        net::TcpListener,
        sync::mpsc,
        time::{Duration, timeout},
    };
    use tokio_tungstenite::tungstenite::Message;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let connect = maka_agent_ports::model::Connect {
        url: format!("ws://{}/backend", listener.local_addr().unwrap()),
        headers: vec![],
    };
    let continuity = RecordingContinuity::new(continuity_bootstrap());
    let (_tx, input) = mpsc::channel(4);
    let (events, mut output) = mpsc::channel(16);
    let session = Session {
        connect,
        adapter: Box::new(MiniCpmOmniFc::default()),
        setup: setup(),
        input,
        events,
        // Stale/wrong higher configured limit (32K), while real server has n_ctx = 16384.
        configured_limit_tokens: Some(32_768),
        continuity: Some(continuity.clone()),
    };
    let task = tokio::spawn(async move {
        executor()
            .run_realtime(
                &maka_network::Policy::default(),
                allow(),
                session,
                Default::default(),
            )
            .await
    });
    timeout(Duration::from_secs(5), async {
        let decode = |m: Message| serde_json::from_str::<Value>(m.to_text().unwrap()).unwrap();
        let (c0, _) = listener.accept().await.unwrap();
        let mut ws0 = tokio_tungstenite::accept_async(c0).await.unwrap();
        let _ = ws0.next().await.unwrap().unwrap();
        ws0.send(Message::text(
            json!({"type": "session.created"}).to_string(),
        ))
        .await
        .unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );
        let _ = ws0.next().await.unwrap().unwrap();
        // Server closes with explicit diagnostic.n_ctx = 16384 -> must override configured 32_768!
        ws0.send(Message::text(
            json!({
                "type": "session.closed",
                "reason": "context_full",
                "diagnostic": {"violation": "context_full", "n_ctx": 16384}
            })
            .to_string(),
        ))
        .await
        .unwrap();
        assert_eq!(output.recv().await, Some(Event::StopAudio));
        ws0.close(None).await.unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::ActivityHint(ActivityHint::EpochDrained { epoch: 0 }))
        );

        let (c1, _) = listener.accept().await.unwrap();
        let mut ws1 = tokio_tungstenite::accept_async(c1).await.unwrap();
        assert_eq!(
            decode(ws1.next().await.unwrap().unwrap())["type"],
            "session.init"
        );
        ws1.send(Message::text(
            json!({"type": "session.closed", "reason": "done"}).to_string(),
        ))
        .await
        .unwrap();
        assert_eq!(output.recv().await, Some(Event::Closed("done".into())));
        task.await.unwrap().unwrap();
        assert_eq!(
            *continuity.rebuilds.lock().unwrap(),
            vec![RollBudget {
                effective_limit_tokens: Some(16384),
                tighten: false,
            }]
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn fc_after_session_close_sent_late_tool_result_and_hangup_do_not_write_old_socket() {
    use futures_util::{SinkExt, StreamExt};
    use tokio::{
        net::TcpListener,
        sync::mpsc,
        time::{Duration, timeout},
    };
    use tokio_tungstenite::tungstenite::Message;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let connect = maka_agent_ports::model::Connect {
        url: format!("ws://{}/backend", listener.local_addr().unwrap()),
        headers: vec![],
    };
    let (tx, input) = mpsc::channel(8);
    let (events, mut output) = mpsc::channel(16);
    let session = Session {
        connect,
        adapter: Box::new(MiniCpmOmniFc::default()),
        setup: setup(),
        input,
        events,
        configured_limit_tokens: Some(10_000),
        continuity: None,
    };
    let task = tokio::spawn(async move {
        executor()
            .run_realtime(
                &maka_network::Policy::default(),
                allow(),
                session,
                Default::default(),
            )
            .await
    });
    timeout(Duration::from_secs(5), async {
        let decode = |m: Message| serde_json::from_str::<Value>(m.to_text().unwrap()).unwrap();
        let (c0, _) = listener.accept().await.unwrap();
        let mut ws0 = tokio_tungstenite::accept_async(c0).await.unwrap();
        let _ = ws0.next().await.unwrap().unwrap();
        ws0.send(Message::text(
            json!({"type": "session.created"}).to_string(),
        ))
        .await
        .unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );
        let _ = ws0.next().await.unwrap().unwrap(); // standalone_event

        // Push unit 0, hit 90% to start draining while unit 0 is still in-flight,
        // then commit unit 0 with a tool call so session.close is sent immediately.
        let mut m = media();
        m.force_listen = false;
        tx.send(Input::Media(m)).await.unwrap();
        assert_eq!(
            decode(ws0.next().await.unwrap().unwrap())["type"],
            "input.append"
        );
        ws0.send(Message::text(
            json!({"type": "response.unit.metrics", "kv_cache_length": 9000}).to_string(),
        ))
        .await
        .unwrap();
        ws0.send(Message::text(
            json!({
                "type": "response.tool_call.done", "unit_index": 0,
                "tool_call_id": "tc_late",
                "call": {"name": "add", "arguments": {"a": 1}}
            })
            .to_string(),
        ))
        .await
        .unwrap();
        ws0.send(Message::text(
            json!({"type": "response.unit.committed", "unit_index": 0}).to_string(),
        ))
        .await
        .unwrap();
        assert_eq!(
            decode(ws0.next().await.unwrap().unwrap())["type"],
            "session.close"
        );

        // Now session.close has been sent and socket is waiting for EOF.
        // Send a late ToolResult followed by Hangup (Input::Close): NEITHER may write to ws0!
        tx.send(Input::Context(result("tc_late"))).await.unwrap();
        tx.send(Input::Close).await.unwrap();

        let err_or_ok = task.await.unwrap();
        assert!(
            err_or_ok.is_ok(),
            "hangup after session.close should exit cleanly: {err_or_ok:?}"
        );
        // Verify no stray input.tool_result or duplicate session.close was sent on ws0.
        while let Ok(Some(Ok(msg))) = timeout(Duration::from_millis(80), ws0.next()).await {
            if let Message::Text(text) = msg {
                panic!("unexpected frame written to old socket after session.close: {text}");
            }
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn fc_draining_preserves_context_full_wire_limit_diagnostic_and_waits_for_eof() {
    use futures_util::{SinkExt, StreamExt};
    use tokio::{
        net::TcpListener,
        sync::mpsc,
        time::{Duration, timeout},
    };
    use tokio_tungstenite::tungstenite::Message;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let connect = maka_agent_ports::model::Connect {
        url: format!("ws://{}/backend", listener.local_addr().unwrap()),
        headers: vec![],
    };
    let continuity = RecordingContinuity::new(continuity_bootstrap());
    let (tx, input) = mpsc::channel(8);
    let (events, mut output) = mpsc::channel(16);
    let session = Session {
        connect,
        adapter: Box::new(MiniCpmOmniFc::default()),
        setup: setup(),
        input,
        events,
        // Configured limit is 32K, while server will hit context_full during draining with n_ctx = 12288.
        configured_limit_tokens: Some(32_768),
        continuity: Some(continuity.clone()),
    };
    let task = tokio::spawn(async move {
        executor()
            .run_realtime(
                &maka_network::Policy::default(),
                allow(),
                session,
                Default::default(),
            )
            .await
    });
    timeout(Duration::from_secs(5), async {
        let decode = |m: Message| serde_json::from_str::<Value>(m.to_text().unwrap()).unwrap();
        let (c0, _) = listener.accept().await.unwrap();
        let mut ws0 = tokio_tungstenite::accept_async(c0).await.unwrap();
        let _ = ws0.next().await.unwrap().unwrap();
        ws0.send(Message::text(
            json!({"type": "session.created"}).to_string(),
        ))
        .await
        .unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );
        let _ = ws0.next().await.unwrap().unwrap();

        // Submit unit 0 and trigger proactive 80% drain while unit 0 is still uncommitted.
        let mut m = media();
        m.force_listen = false;
        tx.send(Input::Media(m)).await.unwrap();
        assert_eq!(
            decode(ws0.next().await.unwrap().unwrap())["type"],
            "input.append"
        );
        ws0.send(Message::text(
            json!({"type": "response.unit.metrics", "kv_cache_length": 27000}).to_string(),
        ))
        .await
        .unwrap();
        // While supervisor is Draining (waiting on unit 0), server reports context_full with diagnostic n_ctx=12288!
        ws0.send(Message::text(
            json!({
                "type": "session.closed",
                "reason": "context_full",
                "diagnostic": {"violation": "context_full", "n_ctx": 12288}
            })
            .to_string(),
        ))
        .await
        .unwrap();
        assert_eq!(output.recv().await, Some(Event::StopAudio));
        // Must still wait for WS EOF before opening epoch 1.
        assert!(
            timeout(Duration::from_millis(50), listener.accept())
                .await
                .is_err()
        );
        ws0.close(None).await.unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::ActivityHint(ActivityHint::EpochDrained { epoch: 0 }))
        );

        let (c1, _) = listener.accept().await.unwrap();
        let mut ws1 = tokio_tungstenite::accept_async(c1).await.unwrap();
        assert_eq!(
            decode(ws1.next().await.unwrap().unwrap())["type"],
            "session.init"
        );
        ws1.send(Message::text(
            json!({"type": "session.closed", "reason": "done"}).to_string(),
        ))
        .await
        .unwrap();
        assert_eq!(output.recv().await, Some(Event::Closed("done".into())));
        task.await.unwrap().unwrap();
        assert_eq!(
            *continuity.rebuilds.lock().unwrap(),
            vec![RollBudget {
                effective_limit_tokens: Some(12288),
                tighten: false,
            }]
        );
    })
    .await
    .unwrap();
}

#[test]
fn fc_text_only_followed_by_queued_audio_is_not_finalized_on_drain() {
    // Case A: unit 0 TextOnly + unit 1 Queued -> no covering Played segment, drain must NOT finalize.
    let mut fc = MiniCpmOmniFc::default();
    fc.open(setup()).unwrap();
    fc.receive(json!({"type": "session.created"})).unwrap();
    for _ in 0..2 {
        let mut m = media();
        m.force_listen = false;
        fc.push_media(m).unwrap();
    }
    fc.receive(json!({
        "type": "response.spoken.delta", "unit_index": 0,
        "steps": [{"kind": "text", "text": "前置纯文字"}]
    }))
    .unwrap();
    fc.receive(json!({"type": "response.unit.committed", "unit_index": 0}))
        .unwrap();
    fc.receive(json!({
        "type": "response.spoken.delta", "unit_index": 1,
        "audio": "AACAPw==", "sample_rate": 24000,
        "steps": [{"kind": "text", "text": "合并音频未播"}]
    }))
    .unwrap();
    fc.receive(json!({"type": "response.unit.committed", "unit_index": 1}))
        .unwrap();
    let drained = fc.begin_drain().unwrap();
    assert_eq!(drained.send, [json!({"type": "session.close"})]);
    assert!(
        !drained
            .events
            .iter()
            .any(|e| matches!(e, Event::Transcript(TranscriptEvent::Finalized { .. }))),
        "TextOnly followed by unplayed Queued must not be finalized: {:?}",
        drained.events
    );

    // Case B: unit 0 TextOnly + unit 1 Played + unit 2 Queued -> only unit 0+1 (covered by Played) finalizes.
    let mut fc2 = MiniCpmOmniFc::default();
    fc2.open(setup()).unwrap();
    fc2.receive(json!({"type": "session.created"})).unwrap();
    for _ in 0..3 {
        let mut m = media();
        m.force_listen = false;
        fc2.push_media(m).unwrap();
    }
    fc2.receive(json!({
        "type": "response.spoken.delta", "unit_index": 0,
        "steps": [{"kind": "text", "text": "前半"}]
    }))
    .unwrap();
    fc2.receive(json!({"type": "response.unit.committed", "unit_index": 0}))
        .unwrap();
    fc2.receive(json!({
        "type": "response.spoken.delta", "unit_index": 1,
        "audio": "AACAPw==", "sample_rate": 24000,
        "steps": [{"kind": "text", "text": "已播。"}]
    }))
    .unwrap();
    fc2.receive(json!({"type": "response.unit.committed", "unit_index": 1}))
        .unwrap();
    fc2.report_playout(playback(
        Output::Fc {
            generation: 0,
            unit: 1,
        },
        Playback::Complete,
    ));
    fc2.receive(json!({
        "type": "response.spoken.delta", "unit_index": 2,
        "audio": "AACAPw==", "sample_rate": 24000,
        "steps": [{"kind": "text", "text": "未播。"}]
    }))
    .unwrap();
    fc2.receive(json!({"type": "response.unit.committed", "unit_index": 2}))
        .unwrap();
    let drained2 = fc2.begin_drain().unwrap();
    let texts: Vec<&str> = drained2
        .events
        .iter()
        .filter_map(|e| match e {
            Event::Transcript(TranscriptEvent::Finalized {
                text,
                interrupted: true,
                ..
            }) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(texts, vec!["前半已播。"]);
}

#[tokio::test]
async fn fc_draining_hangup_before_last_unit_commit_sends_session_close_once() {
    use futures_util::{SinkExt, StreamExt};
    use tokio::{
        net::TcpListener,
        sync::mpsc,
        time::{Duration, timeout},
    };
    use tokio_tungstenite::tungstenite::Message;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let connect = maka_agent_ports::model::Connect {
        url: format!("ws://{}/backend", listener.local_addr().unwrap()),
        headers: vec![],
    };
    let (tx, input) = mpsc::channel(8);
    let (events, mut output) = mpsc::channel(16);
    let session = Session {
        connect,
        adapter: Box::new(MiniCpmOmniFc::default()),
        setup: setup(),
        input,
        events,
        configured_limit_tokens: Some(10_000),
        continuity: None,
    };
    let task = tokio::spawn(async move {
        executor()
            .run_realtime(
                &maka_network::Policy::default(),
                allow(),
                session,
                Default::default(),
            )
            .await
    });
    timeout(Duration::from_secs(5), async {
        let decode = |m: Message| serde_json::from_str::<Value>(m.to_text().unwrap()).unwrap();
        let (c0, _) = listener.accept().await.unwrap();
        let mut ws0 = tokio_tungstenite::accept_async(c0).await.unwrap();
        let _ = ws0.next().await.unwrap().unwrap();
        ws0.send(Message::text(
            json!({"type": "session.created"}).to_string(),
        ))
        .await
        .unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );
        let _ = ws0.next().await.unwrap().unwrap();

        // Submit unit 0 and trigger Draining while unit 0 is still uncommitted (no session.close yet).
        let mut m = media();
        m.force_listen = false;
        tx.send(Input::Media(m)).await.unwrap();
        assert_eq!(
            decode(ws0.next().await.unwrap().unwrap())["type"],
            "input.append"
        );
        ws0.send(Message::text(
            json!({"type": "response.unit.metrics", "kv_cache_length": 9000}).to_string(),
        ))
        .await
        .unwrap();
        assert_eq!(output.recv().await, Some(Event::StopAudio));

        // User hangs up BEFORE unit 0 commits -> supervisor sends the single session.close.
        tx.send(Input::Close).await.unwrap();
        assert_eq!(
            decode(ws0.next().await.unwrap().unwrap())["type"],
            "session.close"
        );

        // Now unit 0 finally commits on the wire -> supervisor MUST NOT send a duplicate session.close!
        ws0.send(Message::text(
            json!({"type": "response.unit.committed", "unit_index": 0}).to_string(),
        ))
        .await
        .unwrap();
        assert!(
            timeout(Duration::from_millis(80), ws0.next())
                .await
                .is_err(),
            "must not send duplicate session.close after Hangup already sent it"
        );

        ws0.close(None).await.unwrap();
        assert_eq!(output.recv().await, Some(Event::Closed("closed".into())));
        task.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn user_text_sent_during_reconnect_is_buffered_and_delivered_after_rebuild() {
    use futures_util::{SinkExt, StreamExt};
    use tokio::{
        net::TcpListener,
        sync::{Notify, mpsc},
        time::{Duration, timeout},
    };
    use tokio_tungstenite::tungstenite::Message;

    struct GateContinuity {
        entered: std::sync::Arc<Notify>,
        release: std::sync::Arc<Notify>,
    }
    impl ContinuitySource for GateContinuity {
        fn prewarm(&self, _: Option<u32>) {}
        fn rebuild_bootstrap(&self, _budget: RollBudget) -> ContinuityFuture {
            let entered = self.entered.clone();
            let release = self.release.clone();
            Box::pin(async move {
                entered.notify_one();
                release.notified().await;
                Ok(continuity_bootstrap())
            })
        }
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let connect = maka_agent_ports::model::Connect {
        url: format!("ws://{}/realtime", listener.local_addr().unwrap()),
        headers: vec![],
    };
    let entered = std::sync::Arc::new(Notify::new());
    let release = std::sync::Arc::new(Notify::new());
    let continuity = std::sync::Arc::new(GateContinuity {
        entered: entered.clone(),
        release: release.clone(),
    });
    // Tiny 2-slot input channel so any missed drain immediately deadlocks.
    let (tx, input) = mpsc::channel(2);
    let (events, mut output) = mpsc::channel(16);
    let session = Session {
        connect,
        adapter: adapter(RealtimeProtocol::OpenaiRealtime, false),
        setup: setup(),
        input,
        events,
        configured_limit_tokens: None,
        continuity: Some(continuity),
    };
    let task = tokio::spawn(async move {
        executor()
            .run_realtime(
                &maka_network::Policy::default(),
                allow(),
                session,
                Default::default(),
            )
            .await
    });

    timeout(Duration::from_secs(5), async {
        let decode = |m: Message| serde_json::from_str::<Value>(m.to_text().unwrap()).unwrap();
        let (conn1, _) = listener.accept().await.unwrap();
        let mut ws1 = tokio_tungstenite::accept_async(conn1).await.unwrap();
        let _ = decode(ws1.next().await.unwrap().unwrap());
        ws1.send(Message::text(r#"{"type":"session.updated"}"#))
            .await
            .unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );

        // Trigger a recoverable rebuild and wait until supervisor is inside rebuild_bootstrap.
        ws1.send(Message::text(
            json!({"type": "error", "error": {"code": "session_expired", "message": "expired"}})
                .to_string(),
        ))
        .await
        .unwrap();
        assert_eq!(output.recv().await, Some(Event::StopAudio));
        assert_eq!(
            output.recv().await,
            Some(Event::ActivityHint(ActivityHint::EpochDrained { epoch: 0 }))
        );
        entered.notified().await;

        // While reconnecting, send two typed user texts plus media over the 2-slot channel.
        tx.send(Input::Context(Context::UserText(
            "first while reconnecting".into(),
        )))
        .await
        .unwrap();
        tx.send(Input::Media(Media {
            audio: vec![0; 4800],
            jpeg: None,
            force_listen: false,
        }))
        .await
        .unwrap();
        tx.send(Input::Context(Context::UserText(
            "second while reconnecting".into(),
        )))
        .await
        .unwrap();
        tx.send(Input::Media(Media {
            audio: vec![0; 4800],
            jpeg: None,
            force_listen: false,
        }))
        .await
        .unwrap();

        // Release rebuild; verify ws2 receives both deferred typed texts with only one in-flight response.create.
        release.notify_one();
        let (conn2, _) = listener.accept().await.unwrap();
        let mut ws2 = tokio_tungstenite::accept_async(conn2).await.unwrap();
        let init2 = decode(ws2.next().await.unwrap().unwrap());
        assert_eq!(init2["type"], "session.update");
        ws2.send(Message::text(r#"{"type":"session.updated"}"#))
            .await
            .unwrap();
        assert_eq!(
            output.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );

        let f1 = decode(ws2.next().await.unwrap().unwrap());
        let f2 = decode(ws2.next().await.unwrap().unwrap());
        let f3 = decode(ws2.next().await.unwrap().unwrap());
        assert_eq!(f1["type"], "conversation.item.create");
        assert_eq!(f1["item"]["content"][0]["text"], "first while reconnecting");
        assert_eq!(f2["type"], "response.create");
        assert_eq!(f3["type"], "conversation.item.create");
        assert_eq!(
            f3["item"]["content"][0]["text"],
            "second while reconnecting"
        );
        // Must not send a second overlapping response.create before response.created/done.
        assert!(
            timeout(Duration::from_millis(80), ws2.next())
                .await
                .is_err(),
            "must not emit duplicate response.create while first is pending"
        );

        // Once the first response finishes, the queued follow-up response.create fires.
        ws2.send(Message::text(
            r#"{"type":"response.created","response":{"id":"r1"}}"#,
        ))
        .await
        .unwrap();
        ws2.send(Message::text(
            r#"{"type":"response.done","response":{"id":"r1","status":"completed"}}"#,
        ))
        .await
        .unwrap();
        let f4 = decode(ws2.next().await.unwrap().unwrap());
        assert_eq!(f4["type"], "response.create");

        tx.send(Input::Close).await.unwrap();
        task.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}

#[test]
fn fc_session_init_sets_non_spoken_budgets_while_speaking() {
    use minicpm_omni_fc::InputMode;
    for mode in [InputMode::Audio, InputMode::Omni] {
        let mut fc = MiniCpmOmniFc::new(mode);
        let init = fc.open(setup()).unwrap();
        assert_eq!(
            init["payload"]["config"]["unit_policy"]["non_spoken_budgets_while_speaking"],
            json!([10])
        );
    }
}

#[test]
fn fc_spoken_end_decisions_distinguish_speaking_turn_ended_and_listening() {
    use minicpm_omni_fc::InputMode;
    let mut fc = MiniCpmOmniFc::new(InputMode::Audio);
    fc.open(setup()).unwrap();
    fc.receive(json!({"type":"session.created"})).unwrap();
    for (unit, reason, expected_state) in [
        (0, "slot_eos", FcTurnState::Speaking),
        (1, "tts_pad", FcTurnState::Speaking),
        (2, "turn_eos", FcTurnState::TurnEnded),
        (3, "listen", FcTurnState::Listening),
    ] {
        fc.push_media(Media {
            audio: vec![0; 64000],
            jpeg: None,
            force_listen: false,
        })
        .unwrap();
        assert_eq!(
            fc.receive(json!({"type":"response.spoken.end","unit_index":unit,"reason":reason}))
                .unwrap()
                .events,
            [Event::ActivityHint(ActivityHint::FcDecision {
                unit,
                state: expected_state
            })]
        );
    }
}

#[test]
fn fc_defers_mid_turn_tool_results_across_slot_eos_and_tts_pad_until_turn_closes() {
    use minicpm_omni_fc::InputMode;
    let quiet_unit = || Media {
        audio: vec![0; 64000],
        jpeg: None,
        force_listen: false,
    };
    let mut fc = MiniCpmOmniFc::new(InputMode::Audio);
    fc.open(setup()).unwrap();
    fc.receive(json!({"type":"session.created"})).unwrap();

    fc.push_media(quiet_unit()).unwrap();
    fc.receive(json!({"type":"response.spoken.delta","unit_index":0,"steps":[{"kind":"text","text":"好的，"}]})).unwrap();
    fc.receive(json!({"type":"response.spoken.end","unit_index":0,"reason":"slot_eos"}))
        .unwrap();
    fc.receive(json!({"type":"response.tool_call.done","unit_index":0,"tool_call_id":"tc_1","call":{"name":"add","arguments":{"a":1,"b":2}}})).unwrap();
    fc.receive(json!({"type":"response.unit.committed","unit_index":0}))
        .unwrap();

    assert!(fc.append_context(result("tc_1")).unwrap().send.is_empty());
    let typed = fc
        .append_context(Context::UserText("顺便快点".into()))
        .unwrap();
    assert_eq!(typed.send.len(), 1);
    assert_eq!(typed.send[0]["type"], "input.standalone_event");

    // tts_pad keeps turn_open active and must keep deferring tool results until turn_eos.
    fc.push_media(quiet_unit()).unwrap();
    let u1_end = fc
        .receive(json!({"type":"response.spoken.end","unit_index":1,"reason":"tts_pad"}))
        .unwrap();
    assert!(u1_end.send.is_empty());
    assert_eq!(
        u1_end.events,
        [Event::ActivityHint(ActivityHint::FcDecision {
            unit: 1,
            state: FcTurnState::Speaking
        })]
    );
    fc.receive(json!({"type":"response.unit.committed","unit_index":1}))
        .unwrap();

    fc.push_media(quiet_unit()).unwrap();
    let u2_end = fc
        .receive(json!({"type":"response.spoken.end","unit_index":2,"reason":"turn_eos"}))
        .unwrap();
    assert_eq!(
        u2_end.send,
        [json!({"type":"input.tool_result","tool_call_id":"tc_1","content":"计算结果为十五。"})]
    );
    // Tail PCM arriving after turn_eos for unit 2 must not re-open turn_open.
    fc.receive(json!({"type":"response.spoken.delta","unit_index":2,"sample_rate":24000,"audio":"AACAPw=="})).unwrap();
    fc.receive(json!({"type":"response.tool_call.done","unit_index":2,"tool_call_id":"tc_2","call":{"name":"add","arguments":{"a":3,"b":4}}})).unwrap();
    fc.receive(json!({"type":"response.unit.committed","unit_index":2}))
        .unwrap();
    assert_eq!(
        fc.append_context(result("tc_2")).unwrap().send,
        [json!({"type":"input.tool_result","tool_call_id":"tc_2","content":"计算结果为十五。"})]
    );

    fc.push_media(quiet_unit()).unwrap();
    fc.receive(json!({"type":"response.spoken.end","unit_index":3,"reason":"tts_pad"}))
        .unwrap();
    fc.receive(json!({"type":"response.tool_call.done","unit_index":3,"tool_call_id":"tc_3","call":{"name":"add","arguments":{"a":5,"b":6}}})).unwrap();
    fc.receive(json!({"type":"response.unit.committed","unit_index":3}))
        .unwrap();
    assert!(fc.append_context(result("tc_3")).unwrap().send.is_empty());
    let cut = fc
        .push_media(Media {
            audio: vec![0; 64000],
            jpeg: None,
            force_listen: true,
        })
        .unwrap();
    assert_eq!(cut.send.len(), 2);
    assert_eq!(cut.send[0]["type"], "input.append");
    assert_eq!(cut.send[0]["input"]["force_listen"], true);
    assert_eq!(
        cut.send[1],
        json!({"type":"input.tool_result","tool_call_id":"tc_3","content":"计算结果为十五。"})
    );
}

#[test]
fn fc_flushes_deferred_tool_result_on_long_turn_cap_and_handles_drain_honestly() {
    use minicpm_omni_fc::InputMode;
    let quiet_unit = || Media {
        audio: vec![0; 64000],
        jpeg: None,
        force_listen: false,
    };

    let mut fc = MiniCpmOmniFc::new(InputMode::Audio);
    fc.open(setup()).unwrap();
    fc.receive(json!({"type":"session.created"})).unwrap();
    fc.push_media(quiet_unit()).unwrap();
    fc.receive(json!({"type":"response.spoken.end","unit_index":0,"reason":"slot_eos"}))
        .unwrap();
    fc.receive(json!({"type":"response.tool_call.done","unit_index":0,"tool_call_id":"tc_cap","call":{"name":"add","arguments":{"a":1,"b":1}}})).unwrap();
    fc.receive(json!({"type":"response.unit.committed","unit_index":0}))
        .unwrap();
    assert!(fc.append_context(result("tc_cap")).unwrap().send.is_empty());

    let mut flushed = Vec::new();
    for unit in 1..=8 {
        fc.push_media(quiet_unit()).unwrap();
        let batch = fc
            .receive(json!({"type":"response.spoken.end","unit_index":unit,"reason":"slot_eos"}))
            .unwrap();
        if unit < 8 {
            assert!(batch.send.is_empty(), "should stay deferred at unit {unit}");
        } else {
            flushed = batch.send;
        }
        fc.receive(json!({"type":"response.unit.committed","unit_index":unit}))
            .unwrap();
    }
    assert_eq!(
        flushed,
        [json!({"type":"input.tool_result","tool_call_id":"tc_cap","content":"计算结果为十五。"})]
    );

    // Draining stops new media units, so deferred tool results are dropped rather than flushed
    // onto a closing socket (whether an earlier unit is still uncommitted or already settled).
    let mut fc2 = MiniCpmOmniFc::new(InputMode::Audio);
    fc2.open(setup()).unwrap();
    fc2.receive(json!({"type":"session.created"})).unwrap();
    fc2.push_media(quiet_unit()).unwrap();
    fc2.receive(json!({"type":"response.spoken.end","unit_index":0,"reason":"slot_eos"}))
        .unwrap();
    fc2.receive(json!({"type":"response.tool_call.done","unit_index":0,"tool_call_id":"tc_inflight","call":{"name":"add","arguments":{"a":2,"b":2}}})).unwrap();
    fc2.receive(json!({"type":"response.unit.committed","unit_index":0}))
        .unwrap();
    fc2.push_media(quiet_unit()).unwrap();
    assert!(
        fc2.append_context(result("tc_inflight"))
            .unwrap()
            .send
            .is_empty()
    );
    assert!(fc2.begin_drain().unwrap().send.is_empty());
    let settled = fc2
        .receive(json!({"type":"response.unit.committed","unit_index":1}))
        .unwrap();
    assert_eq!(settled.send, [json!({"type":"session.close"})]);

    let mut fc3 = MiniCpmOmniFc::new(InputMode::Audio);
    fc3.open(setup()).unwrap();
    fc3.receive(json!({"type":"session.created"})).unwrap();
    fc3.push_media(quiet_unit()).unwrap();
    fc3.receive(json!({"type":"response.spoken.end","unit_index":0,"reason":"slot_eos"}))
        .unwrap();
    fc3.receive(json!({"type":"response.tool_call.done","unit_index":0,"tool_call_id":"tc_settled","call":{"name":"add","arguments":{"a":3,"b":3}}})).unwrap();
    fc3.receive(json!({"type":"response.unit.committed","unit_index":0}))
        .unwrap();
    assert!(
        fc3.append_context(result("tc_settled"))
            .unwrap()
            .send
            .is_empty()
    );
    assert_eq!(
        fc3.begin_drain().unwrap().send,
        [json!({"type":"session.close"})]
    );
}
