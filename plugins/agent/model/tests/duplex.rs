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
    assert!(
        a.append_context(Context::RollWindow(Default::default()))
            .is_err()
    );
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
            state: Playback::Interrupted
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
    for unit in [1, 2] {
        a.receive(json!({"type":"response.unit.committed","unit_index":unit}))
            .unwrap();
    }
    let close = a
        .append_context(Context::RollWindow(Bootstrap {
            digest: "new".into(),
            ..Default::default()
        }))
        .unwrap();
    assert_eq!(close.send, [json!({"type":"session.close"})]);
    let rollover = a.receive(json!({"type":"session.closed"})).unwrap();
    assert!(rollover.wait_for_eof);
    assert_eq!(rollover.reconnect, Some(head));
    let next = a.receive(json!({"type":"session.created"})).unwrap();
    assert_eq!(next.send[0]["content"], "new");
    a.push_media(media()).unwrap();
    a.receive(done).unwrap();
    let next = a
        .receive(json!({"type":"response.unit.committed","unit_index":0}))
        .unwrap();
    assert!(
        matches!(&next.events[0],Event::Action(ActionRequest::ToolCall{id,..}) if id=="1:tc_000001")
    );
    assert_eq!(
        a.append_context(result("1:tc_000001")).unwrap().send[0]["tool_call_id"],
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
            state: Playback::Interrupted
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
            id: "0:user".into(),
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
        reconnect.reconnect,
        Some(json!({"event_type":"interaction.connect","id":"abc"}))
    );
    assert!(a.append_context(result("one")).is_err());
    a.receive(json!({"event_type":"interaction.connected"}))
        .unwrap();
    let current = a
        .receive(json!({"event_type":"output.audio.append","stream_id":"same","data":"AQA="}))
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
                output: Output::Stream("gemini:1:".into())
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
            [Event::Transcript(TranscriptEvent::Updated{id:format!("fc:0:{unit}"),speaker:CallSpeaker::Baka,text:current})]);
        }
        fc.receive(json!({"type":"response.spoken.end","reason":if unit==1{"turn_eos"}else{"slot_eos"},"unit_index":unit})).unwrap();
        let committed = fc
            .receive(json!({"type":"response.unit.committed","unit_index":unit}))
            .unwrap();
        assert_eq!(
            committed.events,
            [Event::ActivityHint(ActivityHint::AwaitPlayout {
                id: format!("fc:0:{unit}"),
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
        assert_eq!(*output, Output::Stream("gemini:0:s".into()));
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
        tx.send(Input::Context(Context::RollWindow(Default::default())))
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
            listen: false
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
