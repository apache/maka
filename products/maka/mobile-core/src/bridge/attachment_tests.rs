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

use super::operation::PROGRESS_ACK_STALL_TIMEOUT;
use super::*;
use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpListener;
use tokio_tungstenite::{accept_async, tungstenite::Message};
use uuid::Uuid;

async fn open_anchor(
    listener: &TcpListener,
) -> tokio_tungstenite::WebSocketStream<tokio::net::TcpStream> {
    let (socket, _) = listener.accept().await.unwrap();
    let mut finalizing = accept_async(socket).await.unwrap();
    let finalize = read_frame(&mut finalizing).await;
    assert_eq!(finalize["request"]["kind"], "finalize_access_for_root");
    send_frame(
        &mut finalizing,
        json!({"kind":"finalized","value":{"Ok":null}}),
    )
    .await;

    let (socket, _) = listener.accept().await.unwrap();
    let mut ws = accept_async(socket).await.unwrap();
    let open = read_frame(&mut ws).await;
    assert_eq!(open["request"]["kind"], "connect");
    assert_eq!(open["client_instance"], finalize["client_instance"]);
    ws
}

fn input(listener: &TcpListener) -> Value {
    json!({"endpoint": format!("ws://{}/runtime-host", listener.local_addr().unwrap()),
           "bearer":"fixture", "rootId":"root", "clientInstance":"test"})
}

async fn send_frame(
    ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    value: impl serde::Serialize,
) {
    let bytes = serde_json::to_vec(&value).unwrap();
    let mut frame = u32::try_from(bytes.len()).unwrap().to_be_bytes().to_vec();
    frame.extend_from_slice(&bytes);
    ws.send(Message::Binary(frame.into())).await.unwrap();
}

async fn read_frame(ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>) -> Value {
    let _prefix = ws.next().await.unwrap().unwrap();
    serde_json::from_slice(&ws.next().await.unwrap().unwrap().into_data()).unwrap()
}

#[tokio::test]
async fn stalled_image_pages_do_not_use_another_connections_slots() {
    let dir = tempfile::tempdir().unwrap();
    let attached = HostBridge::attach(HostChannel::new(), dir.path().into(), Handle::current())
        .await
        .unwrap();
    let bridge = &attached.bridge;
    let a = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let b = TcpListener::bind("127.0.0.1:0").await.unwrap();

    tokio::time::timeout(Duration::from_secs(5), async {
        let (ga, sa, _aa) = progress_host(bridge, &a, "a").await;
        let (gb, sb, _ab) = progress_host(bridge, &b, "b").await;
        let read = |root: &str, generation, offset| {
            bridge.dispatch("ios.hostQuery", json!({
            "rootId":root,"generation":generation,"endpoint":"agent","method":"attachmentImage",
            "input":{"sessionId":"chat","source":{"kind":"uploaded","id":"photo"},"offset":offset}
        }))
        };
        let finish = json!({"kind":"finished","result":{"Ok":"page"},"cleanup":{"Ok":null}});
        let (pages, ()) = tokio::join!(
            futures_util::future::join_all((0..5).map(|n| read("a", ga, n * 32768))),
            async {
                let mut held = Vec::new();
                for _ in 0..4 {
                    held.push(open_rpc(&a, sa).await.1);
                }
                let (page, ()) = tokio::join!(read("b", gb, 0), async {
                    let (_, mut b_page) = open_rpc(&b, sb).await;
                    send_frame(&mut b_page, finish.clone()).await;
                });
                assert_eq!(page.unwrap()["value"], "page");
                assert!(futures_util::poll!(Box::pin(a.accept())).is_pending());
                send_frame(held.last_mut().unwrap(), finish.clone()).await;
                let (_, mut last) = open_rpc(&a, sa).await;
                send_frame(&mut last, finish.clone()).await;
                for stream in &mut held[..3] {
                    send_frame(stream, finish.clone()).await;
                }
            },
        );
        assert!(
            pages
                .into_iter()
                .all(|page| page.unwrap()["value"] == "page")
        );
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn message_identity_reaches_the_ui_before_confirm_even_if_the_receipt_is_lost() {
    let (_dir, host, _app, mut events) =
        progress_fixture(PROGRESS_ACK_STALL_TIMEOUT, CHAT_MUTATION_TIMEOUT).await;
    let bridge = &host.bridge;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        let (generation, session, _anchor) = progress_host(bridge, &listener, "root").await;
        let namespace = format!("ma_{}", "b".repeat(64));
        for room in [true, false] {
            bridge.channel.send("test.mutate", json!({
                "rootId":"root","generation":generation,"endpoint":"agent","method":"send",
                "progressId":"shared","prepareMessage":if room {"room"} else {"agent"},
                "input":{"sessionId":format!("{namespace}_{}", "0".repeat(32)),"message":"hello"},
            })).unwrap();
            let (method, mut call) = open_rpc(&listener, session).await;
            assert_eq!(method, "send");
            let reference = json!({
                "source":{"stateDomain":"a".repeat(64),"deployment":"00000000-0000-4000-8000-000000000001","revision":1},
                "namespace":["00000000-0000-4000-8000-000000000002"],
                "export":"agent","method":"send","operation":"00000000-0000-4000-8000-000000000003",
                "fingerprint":"c".repeat(64),
                "contract":{"name":"agent","version":1,"transport":"remote","digest":"d".repeat(64)},
                "recovery":"journal_v1",
            });
            let prepared = maka_host_runtime::application::transport::Reply::Prepared {
                reference: serde_json::from_value(reference.clone()).unwrap(),
            };
            send_frame(&mut call, prepared).await;

            let event = events.recv().await.unwrap();
            assert_eq!(event["requiresObserver"], true);
            assert_progress(&event, "root", generation, json!({
                "kind":"message_prepared",
                "messageId":format!("m_{namespace}_d890eb52ae2e14fd98c6e212a7a0f214{}", if room { "" } else { "_aa2c0a3f8a5be49f" }),
            }));
            assert!(tokio::time::timeout(Duration::from_millis(50), call.next()).await.is_err(),
                "the Host could commit before the UI installed the message ID");
            ack_progress(bridge, &event, event["sequence"].as_u64().unwrap());
            assert_eq!(read_frame(&mut call).await["kind"], "confirm");
            if !room {
                drop(call);
                let reply = events.recv().await.unwrap();
                assert!(reply["error"].as_str().unwrap().contains("not acknowledged"), "{reply}");
                continue;
            }
            finish_mutation(&mut call, reference).await;
            assert_eq!(events.recv().await.unwrap(), json!({"rootId":"root","reply":{"value":"done"}}));
        }
    }).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn send_timeout_only_reports_not_submitted_before_confirm() {
    let (_dir, host, _app, mut events) =
        progress_fixture(Duration::from_millis(60), Duration::from_millis(500)).await;
    let bridge = &host.bridge;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        let (generation, session, _anchor) = progress_host(bridge, &listener, "root").await;
        for room in [false, true] {
            let start_send = || {
                bridge.channel.send("test.mutate", json!({
                "rootId":"root","generation":generation,"endpoint":"agent","method":"send",
                "progressId":"shared","prepareMessage":room.then_some("room"),
                "input":{"sessionId":format!("ma_test_{}", "0".repeat(32)),"message":"Keep this"},
            })).unwrap()
            };

            start_send();
            let (_, mut call) = open_rpc(&listener, session).await;
            let reference = json!({"operation":Uuid::new_v4()});
            if room {
                send_frame(&mut call, json!({"kind":"prepared","reference":reference})).await;
                assert_eq!(
                    events.recv().await.unwrap()["value"]["kind"],
                    "message_prepared"
                );
                // The UI never ACKs this Prepared event.
            }
            let reply = events.recv().await.unwrap();
            assert!(reply["reply"]["notSubmitted"].is_string(), "{reply}");
            assert!(
                matches!(call.next().await, None | Some(Err(_))),
                "pre-confirm timeout sent a frame"
            );

            start_send();
            let (_, mut call) = open_rpc(&listener, session).await;
            let reference = json!({"operation":Uuid::new_v4()});
            send_frame(&mut call, json!({"kind":"prepared","reference":reference})).await;
            if room {
                let event = events.recv().await.unwrap();
                ack_progress(bridge, &event, event["sequence"].as_u64().unwrap());
            }
            assert_eq!(read_frame(&mut call).await["kind"], "confirm");
            // No terminal receipt: the Host might already have committed.
            let reply = events.recv().await.unwrap();
            assert!(
                reply["error"]
                    .as_str()
                    .unwrap()
                    .contains("not acknowledged"),
                "{reply}"
            );
        }
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prediction_deadline_distinguishes_preparation_from_confirmation() {
    let (_dir, host, _app, mut events) =
        progress_fixture(PROGRESS_ACK_STALL_TIMEOUT, Duration::from_secs(1)).await;
    let bridge = &host.bridge;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        let (generation, session, _anchor) = progress_host(bridge, &listener, "root").await;
        let start = |turn| {
            bridge
                .channel
                .send(
                    "test.mutate",
                    json!({
                        "rootId":"root","generation":generation,"endpoint":"agent",
                        "method":"predictNextMessage",
                        "input":{"sessionId":"chat","expectedTurnId":turn,"trigger":"live"},
                    }),
                )
                .unwrap();
        };

        start("t1");
        let (method, mut call) = open_rpc(&listener, session).await;
        assert_eq!(method, "predictNextMessage");
        let reply = events.recv().await.unwrap();
        assert_eq!(
            reply["reply"]["notSubmitted"],
            "Timed out preparing the Host mutation"
        );
        assert!(matches!(call.next().await, None | Some(Err(_))));

        start("t1");
        let (method, mut call) = open_rpc(&listener, session).await;
        assert_eq!(method, "predictNextMessage");
        prepare_mutation(&mut call).await;
        let reply = events.recv().await.unwrap();
        assert!(
            reply["error"]
                .as_str()
                .unwrap()
                .contains("not acknowledged"),
            "{reply}"
        );
        assert!(reply.get("reply").is_none(), "{reply}");

        start("t2");
        let (method, mut call) = open_rpc(&listener, session).await;
        assert_eq!(method, "predictNextMessage");
        let reference = prepare_mutation(&mut call).await;
        finish_mutation(&mut call, reference).await;
        assert_eq!(
            events.recv().await.unwrap(),
            json!({"rootId":"root","reply":{"value":"done"}})
        );
    })
    .await
    .expect("prediction calls did not observe the native deadline");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chat_controls_can_retry_after_prepare_failure() {
    let (_dir, host, _app, mut events) =
        progress_fixture(PROGRESS_ACK_STALL_TIMEOUT, CHAT_MUTATION_TIMEOUT).await;
    let bridge = &host.bridge;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        let (generation, session, _anchor) = progress_host(bridge, &listener, "root").await;
        for method in ["continueRun", "stop", "changeGoal"] {
            let data = json!({"rootId":"root","generation":generation,"endpoint":"agent",
                "method":method,"input":{"sessionId":"chat","runId":"run","sourceRunId":"run"}});
            bridge.channel.send("test.mutate", data.clone()).unwrap();
            let (actual, mut call) = open_rpc(&listener, session).await;
            assert_eq!(actual, method);
            send_frame(
                &mut call,
                json!({"kind":"aborted","reason":"prepare refused"}),
            )
            .await;

            let reply = events.recv().await.unwrap();
            assert!(
                reply["reply"]["notSubmitted"]
                    .as_str()
                    .unwrap()
                    .contains("prepare refused"),
                "{reply}"
            );
            assert!(matches!(call.next().await, None | Some(Err(_))));

            bridge.channel.send("test.mutate", data).unwrap();
            let (actual, mut retry) = open_rpc(&listener, session).await;
            assert_eq!(actual, method);
            let reference = prepare_mutation(&mut retry).await;
            finish_mutation(&mut retry, reference).await;
            assert_eq!(
                events.recv().await.unwrap(),
                json!({"rootId":"root","reply":{"value":"done"}})
            );
        }
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn known_non_execution_is_retryable_after_confirm() {
    let (_dir, host, _app, mut events) =
        progress_fixture(PROGRESS_ACK_STALL_TIMEOUT, CHAT_MUTATION_TIMEOUT).await;
    let bridge = &host.bridge;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        let (generation, session, _anchor) = progress_host(bridge, &listener, "root").await;
        for method in ["send", "changeGoal"] {
            bridge
                .channel
                .send(
                    "test.mutate",
                    json!({
                        "rootId":"root","generation":generation,"endpoint":"agent","method":method,
                        "input":{"sessionId":"chat"},
                    }),
                )
                .unwrap();
            let (_, mut call) = open_rpc(&listener, session).await;
            let reference = prepare_mutation(&mut call).await;
            send_frame(
                &mut call,
                json!({
                    "kind":"mutation","cleanup":{"Ok":null},
                    "reply":{"reference":reference,"receipt":{"kind":"recorded",
                        "outcome":{"kind":"not_executed","proof":{"kind":"provider_prevented_before_start"}}}},
                }),
            )
            .await;
            let reply = events.recv().await.unwrap();
            assert!(reply["reply"]["rejected"].is_string(), "{reply}");
            assert!(reply.get("error").is_none(), "{reply}");
        }
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chat_controls_losing_the_connection_after_confirm_have_no_retryable_receipt() {
    let (_dir, host, _app, mut events) =
        progress_fixture(PROGRESS_ACK_STALL_TIMEOUT, CHAT_MUTATION_TIMEOUT).await;
    let bridge = &host.bridge;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        let (generation, session, _anchor) = progress_host(bridge, &listener, "root").await;
        for method in ["continueRun", "stop", "changeGoal"] {
            bridge
                .channel
                .send(
                    "test.mutate",
                    json!({
                        "rootId":"root","generation":generation,"endpoint":"agent","method":method,
                        "input":{"sessionId":"chat","runId":"run","sourceRunId":"run"},
                    }),
                )
                .unwrap();
            let (actual, mut call) = open_rpc(&listener, session).await;
            assert_eq!(actual, method);
            let _reference = prepare_mutation(&mut call).await;
            drop(call);

            let reply = events.recv().await.unwrap();
            assert!(
                reply["error"]
                    .as_str()
                    .unwrap()
                    .contains("not acknowledged"),
                "{reply}"
            );
            assert!(reply.get("reply").is_none(), "{reply}");
        }
    })
    .await
    .unwrap();
}

async fn progress_fixture(
    stall_timeout: Duration,
    chat_mutation_timeout: Duration,
) -> (
    tempfile::TempDir,
    HostBridge,
    nsh_testing::Headless,
    tokio::sync::mpsc::UnboundedReceiver<Value>,
) {
    let dir = tempfile::tempdir().unwrap();
    let channel = HostChannel::new();
    let host = HostBridge::attach_with_timeouts(
        channel.clone(),
        dir.path().into(),
        Handle::current(),
        stall_timeout,
        chat_mutation_timeout,
    )
    .await
    .unwrap();
    let bundle = nsh_engine::Bundle::source(
        r#"
        import { host } from 'nsh';
        import { randomUUID } from 'crypto';
        host.on('ios.mutationProgress', event => host.post('test.event', event));
        host.on('test.ack', ack => host.post('ios.ackMutationProgress', ack));
        host.on('test.mutate', async (data) => {
            const {rootId} = data;
            try {
                const reply = await host.call('ios.hostMutate', { ...data, operationId: randomUUID() }, {timeout: 0});
                host.post('test.event', {rootId, reply});
            } catch (error) {
                host.post('test.event', {rootId, error: String(error)});
            }
        });
    "#
        .to_owned(),
    )
    .with_capabilities_json(Some(r#"{"host":true}"#))
    .unwrap();
    let (events, received) = tokio::sync::mpsc::unbounded_channel();
    channel.handle("test.event", move |mut call| {
        events.send(call.take_data()).unwrap();
    });
    let mut engine = nsh_engine::EngineConfig::new(bundle);
    engine.host = channel;
    engine.runtime = Some(Handle::current());
    (
        dir,
        host,
        nsh_testing::Headless::start(engine).unwrap(),
        received,
    )
}

async fn progress_host(
    bridge: &Arc<Bridge>,
    listener: &TcpListener,
    root: &str,
) -> (
    u64,
    Uuid,
    tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
) {
    let session = Uuid::new_v4();
    let mut args = input(listener);
    args["rootId"] = json!(root);
    let (snap, anchor) = tokio::join!(
        bridge.dispatch("ios.connectWebSocket", args),
        admit_anchor(listener, root, session),
    );
    (
        snap.unwrap()["connections"][root]["connection"]["generation"]
            .as_u64()
            .unwrap(),
        session,
        anchor,
    )
}

fn assert_progress(event: &Value, root: &str, generation: u64, value: Value) {
    assert_eq!(event["rootId"], root);
    assert_eq!(event["generation"], generation);
    assert_eq!(event["value"], value);
}

fn ack_progress(bridge: &Arc<Bridge>, event: &Value, sequence: u64) {
    bridge
        .channel
        .send(
            "test.ack",
            json!({
                "deliveryId":event["deliveryId"], "sequence":sequence,
            }),
        )
        .unwrap();
}

async fn prepare_mutation(
    ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
) -> Value {
    let reference = json!({"operation":Uuid::new_v4()});
    send_frame(ws, json!({"kind":"prepared","reference":reference})).await;
    assert_eq!(read_frame(ws).await["kind"], "confirm");
    reference
}

async fn finish_mutation(
    ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    reference: Value,
) {
    send_frame(
        ws,
        json!({
            "kind":"mutation","cleanup":{"Ok":null},
            "reply":{"reference":reference,"receipt":{"kind":"recorded","outcome":{
                "kind":"returned","result":{"kind":"success","value":"done"},
            }}},
        }),
    )
    .await;
}

async fn admit_anchor(
    listener: &TcpListener,
    root: &str,
    session: Uuid,
) -> tokio_tungstenite::WebSocketStream<tokio::net::TcpStream> {
    let mut ws = open_anchor(listener).await;
    send_frame(
        &mut ws,
        json!({"kind":"connected", "value":{
            "version":1,"epoch":Uuid::new_v4(),"session":session,
            "source":{"stateDomain":root,"deployment":Uuid::new_v4(),"revision":1},
            "consumers":{"agent":[Uuid::new_v4()]},
            "catalogue":{"endpoints":{"agent":{"registration_epoch":Uuid::new_v4()}}},
        }}),
    )
    .await;
    ws
}

async fn open_rpc(
    listener: &TcpListener,
    session: Uuid,
) -> (
    String,
    tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
) {
    let (socket, _) = listener.accept().await.unwrap();
    let mut ws = accept_async(socket).await.unwrap();
    assert_eq!(
        read_frame(&mut ws).await["request"]["session"],
        session.to_string()
    );
    send_frame(&mut ws, json!({"kind":"accepted"})).await;
    let call = read_frame(&mut ws).await;
    assert_eq!(read_frame(&mut ws).await, json!({}));
    send_frame(&mut ws, json!({"kind":"ready"})).await;
    (call["method"].as_str().unwrap().to_owned(), ws)
}

async fn accept_subscription(
    listener: &TcpListener,
    session: Uuid,
) -> tokio_tungstenite::WebSocketStream<tokio::net::TcpStream> {
    let (method, mut stream) = open_rpc(listener, session).await;
    assert_eq!(method, "watch");
    send_frame(&mut stream, json!({"kind":"subscribed"})).await;
    stream
}

#[tokio::test]
async fn reloading_closes_live_subscriptions_and_rejects_late_registrations() {
    let dir = tempfile::tempdir().unwrap();
    let channel = HostChannel::new();
    let host = HostBridge::attach(channel.clone(), dir.path().into(), Handle::current())
        .await
        .unwrap();
    let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
    channel.handle("test.event", move |mut call| {
        events.send((call.sender(), call.take_data())).unwrap();
    });
    let bundle = nsh_engine::Bundle::source(
        r#"
        import { host } from 'nsh';
        host.on('ios.subscriptionItem', event => host.post('test.event', {item: event.item}));
        host.on('ios.subscriptionEnded', event => host.post('test.event', {ended: event}));
        host.on('test.subscribe', async data => {
            const handle = await host.call('ios.subscribe', data, {timeout: 0});
            host.post('test.event', {handle});
        });
        host.on('test.unsubscribe', async handle => {
            const reply = await host.call('ios.unsubscribe', handle);
            host.post('test.event', reply);
        });
        host.post('test.event', 'ready');
        "#
        .to_owned(),
    )
    .with_capabilities_json(Some(r#"{"host":true}"#))
    .unwrap();
    let mut config = nsh_engine::EngineConfig::new(bundle);
    config.host = channel.clone();
    let bridge = &host.bridge;
    let _original = nsh_testing::Headless::start(config.clone()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        let (active, session, _anchor) = progress_host(bridge, &listener, "root").await;
        let (old_caller, ready) = received.recv().await.unwrap();
        assert_eq!(ready, "ready");
        let id = "stream";
        let input = json!({
            "rootId":"root", "generation":active, "endpoint":"agent",
            "method":"watch", "subscriptionId":id, "input":{},
        });
        let accept = || accept_subscription(&listener, session);
        channel.send("test.subscribe", input.clone()).unwrap();
        let mut old_stream = accept().await;
        let (_, reply) = received.recv().await.unwrap();
        let old_handle = &reply["handle"];
        assert_eq!(old_handle["subscriptionId"], id);
        assert_eq!(read_frame(&mut old_stream).await["kind"], "pull");
        send_frame(&mut old_stream, json!({"kind":"item","value":"old app"})).await;
        assert_eq!(received.recv().await.unwrap().1, json!({"item":"old app"}));
        assert_eq!(read_frame(&mut old_stream).await["kind"], "pull");

        let (_, _, calls) = bridge
            .calls(&read_only_rpc(input.clone()).unwrap())
            .await
            .unwrap();
        // Park a second old call after its handshake, before registration.
        let (late_subscription, mut late_stream) =
            tokio::join!(calls.subscribe("agent", "watch", json!({})), accept());
        let late_subscription = late_subscription.unwrap();

        // Keep the original engine alive: taking over its channel must
        // wake the idle stream without waiting for the next remote item.
        let _replacement = nsh_testing::Headless::start(config).unwrap();
        assert_eq!(received.recv().await.unwrap().1, "ready");
        // On this single-thread runtime, the task closes the stream and
        // unregisters it before the server can observe the disconnect.
        assert!(matches!(old_stream.next().await, None | Some(Err(_))));
        channel
            .send("test.unsubscribe", old_handle.clone())
            .unwrap();
        assert_eq!(received.recv().await.unwrap().1, json!({"cancelled":false}));

        channel.send("test.subscribe", input.clone()).unwrap();
        let mut new_stream = accept().await;
        assert_eq!(
            received.recv().await.unwrap().1["handle"]["subscriptionId"],
            id
        );
        assert_eq!(read_frame(&mut new_stream).await["kind"], "pull");
        let late = bridge
            .register_subscription(
                "root".parse().unwrap(),
                active,
                id.into(),
                old_caller,
                late_subscription,
                false,
            )
            .await;
        assert_eq!(late.unwrap_err(), "app closed during subscription setup");
        assert!(matches!(late_stream.next().await, None | Some(Err(_))));
        send_frame(&mut new_stream, json!({"kind":"item","value":"new app"})).await;
        assert_eq!(received.recv().await.unwrap().1, json!({"item":"new app"}));

        // A lost stream and a terminal Host reply can both leave the anchor alive.
        assert_eq!(read_frame(&mut new_stream).await["kind"], "pull");
        new_stream.close(None).await.unwrap();
        assert_eq!(
            received.recv().await.unwrap().1["ended"]["interrupted"],
            true
        );

        channel.send("test.subscribe", input.clone()).unwrap();
        let mut abrupt = accept().await;
        let (_, opened) = received.recv().await.unwrap();
        assert_eq!(read_frame(&mut abrupt).await["kind"], "pull");
        drop(abrupt); // TCP EOF without a WebSocket Close frame.
        let (_, lost) = received.recv().await.unwrap();
        assert_eq!(lost["ended"]["generation"], opened["handle"]["generation"]);
        assert_eq!(lost["ended"]["interrupted"], true);

        channel.send("test.subscribe", input.clone()).unwrap();
        let (_, opening) = open_rpc(&listener, session).await;
        drop(opening);
        let (_, setup) = received.recv().await.unwrap();
        assert!(setup["handle"]["interrupted"].is_string());

        channel.send("test.subscribe", input.clone()).unwrap();
        let mut invalid = accept().await;
        assert_eq!(
            received.recv().await.unwrap().1["handle"]["subscriptionId"],
            id
        );
        assert_eq!(read_frame(&mut invalid).await["kind"], "pull");
        // Reserved opcode, not a transport loss.
        tokio::io::AsyncWriteExt::write_all(invalid.get_mut(), &[0x83, 0])
            .await
            .unwrap();
        assert_eq!(
            received.recv().await.unwrap().1["ended"]["interrupted"],
            false
        );

        channel.send("test.subscribe", input).unwrap();
        let mut stream = accept().await;
        assert_eq!(
            received.recv().await.unwrap().1["handle"]["subscriptionId"],
            id
        );
        assert_eq!(read_frame(&mut stream).await["kind"], "pull");
        send_frame(
            &mut stream,
            json!({"kind":"aborted","reason":"access denied"}),
        )
        .await;
        assert_eq!(
            received.recv().await.unwrap().1["ended"]["interrupted"],
            false
        );
    })
    .await
    .expect("reloading must close the old stream without disturbing the replacement");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attachment_cancel_before_prepare_closes_without_confirm() {
    let dir = tempfile::tempdir().unwrap();
    let channel = HostChannel::new();
    let attached = HostBridge::attach(channel.clone(), dir.path().into(), Handle::current())
        .await
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (generation, session, _anchor) = progress_host(&attached.bridge, &listener, "root").await;
    let (_app, mut events) = attachment_driver(&attached, &channel);
    tokio::time::timeout(Duration::from_secs(5), async {
        channel
            .send("test.upload", json!({"generation": generation}))
            .unwrap();
        let mut call = accept_upload(&listener, session).await;
        channel.send("test.leaveUpload", json!("attempt")).unwrap();
        assert_eq!(events.recv().await.unwrap(), json!({"left":"attempt"}));
        assert_eq!(events.recv().await.unwrap()["kind"], "cancelled");
        assert!(matches!(
            call.next().await,
            None | Some(Err(_)) | Some(Ok(Message::Close(_)))
        ));
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn staged_picker_streams_large_snapshot_until_cancelled() {
    use sha2::{Digest, Sha256};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("large.bin");
    let size = 16 * 1024 * 1024 + 1;
    std::fs::File::create(&path).unwrap().set_len(size).unwrap();
    let channel = HostChannel::new();
    let attached = HostBridge::attach(channel.clone(), dir.path().into(), Handle::current())
        .await
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (generation, session, _anchor) = progress_host(&attached.bridge, &listener, "root").await;
    let (mut app, mut events) = attachment_driver(&attached, &channel);
    app.on_open_dialog(vec![path.clone()]).unwrap();
    channel
        .send("test.pickUpload", json!({"generation": generation}))
        .unwrap();
    app.wait_until("file dialog", Duration::from_secs(5), |screen| {
        !screen.file_requests().is_empty()
    })
    .unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .unwrap()
            .unwrap(),
        json!({"name":"large.bin","size":size,"mime":"application/octet-stream"})
    );
    std::fs::remove_file(path).unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        let (socket, _) = listener.accept().await.unwrap();
        let mut ws = accept_async(socket).await.unwrap();
        assert_eq!(
            read_frame(&mut ws).await["request"]["session"],
            session.to_string()
        );
        send_frame(&mut ws, json!({"kind":"accepted"})).await;
        let call = read_frame(&mut ws).await;
        assert_eq!(call["method"], "uploadAttachment");
        assert_eq!(call["input"]["bytes"], size);
        let resource = read_frame(&mut ws).await;
        assert_eq!(resource["file"]["length"], size);
        send_frame(&mut ws, json!({"kind":"ready"})).await;
        let mut digest = Sha256::new();
        let mut remaining = size;
        while remaining > 0 {
            let prefix = ws.next().await.unwrap().unwrap().into_data();
            let len = u32::from_be_bytes(prefix.as_ref().try_into().unwrap()) as u64;
            assert!((1..=remaining.min(64 * 1024)).contains(&len));
            let part = ws.next().await.unwrap().unwrap().into_data();
            assert_eq!(part.len() as u64, len);
            assert!(part.iter().all(|byte| *byte == 0));
            digest.update(part);
            remaining -= len;
        }
        assert_eq!(
            call["input"]["digest"],
            format!("sha256:{}", hex::encode(digest.finalize()))
        );
        channel.send("test.cancelUpload", Value::Null).unwrap();
        assert_eq!(events.recv().await.unwrap()["kind"], "cancelled");
        assert!(matches!(
            ws.next().await,
            None | Some(Err(_)) | Some(Ok(Message::Close(_)))
        ));
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reconnect_recovers_confirmed_upload_ahead_of_stalled_journal_receipts() {
    let dir = tempfile::tempdir().unwrap();
    let channel = HostChannel::new();
    let attached = HostBridge::attach(channel.clone(), dir.path().into(), Handle::current())
        .await
        .unwrap();
    let bridge = &attached.bridge;
    save_upload_test_host(bridge).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (generation, session, _anchor) = upload_receipt_connection(bridge, &listener).await;
    let (_app, mut events) = attachment_driver(&attached, &channel);
    let root: RootId = "root".parse().unwrap();
    let calls = bridge.fleet.remote_calls(&root).unwrap();
    let mut journal = Vec::new();
    for _ in 0..3 {
        let op = Uuid::new_v4();
        let call = bridge.fleet.call_remote_idempotent(
            &calls,
            op,
            "ios",
            ("agent", "send", json!({"sessionId":"conversation"})),
            maka_remote_client::Attachments::new(),
            (
                |_| std::future::ready(Ok(())),
                |_| std::future::ready(()),
                None,
            ),
        );
        let (result, reference) = tokio::join!(call, async {
            let (method, mut mutation) = open_rpc(&listener, session).await;
            assert_eq!(method, "send");
            prepare_mutation(&mut mutation).await
        });
        assert!(matches!(
            result,
            Err(RemoteClientError::MutationUncertain { .. })
        ));
        journal.push(reference);
    }
    tokio::time::timeout(Duration::from_secs(5), async {
        channel
            .send("test.upload", json!({"generation": generation}))
            .unwrap();
        let mut upload = accept_upload(&listener, session).await;
        let reference = prepare_mutation(&mut upload).await;
        channel.send("test.leaveUpload", json!("attempt")).unwrap();
        assert_eq!(events.recv().await.unwrap(), json!({"left":"attempt"}));
        drop(upload);
        assert_eq!(
            events.recv().await.unwrap(),
            json!({"attemptId":"attempt","phase":"confirming"})
        );
        let _old_receipt = accept_receipt(&listener, session, &reference).await;
        bridge.remove_connection(&mut *bridge.state.lock().await, &"root".parse().unwrap());
        let (_, reconnected, _new_anchor) = upload_receipt_connection(bridge, &listener).await;
        let restored = json!({"kind":"uploaded","attachment":{
            "sessionId":"conversation","id":"original-id","bytes":2,
            "name":"raw.bin","mimeType":"application/octet-stream",
        }});
        // Accept both streams in whichever order they start. The journal
        // never replies, and all three entries precede the upload.
        let (first, first_stream) = open_receipt(&listener, reconnected).await;
        let (second, second_stream) = open_receipt(&listener, reconnected).await;
        let (mut receipt, _stalled) = if first == reference {
            assert!(journal.contains(&second));
            (first_stream, second_stream)
        } else {
            assert!(journal.contains(&first));
            assert_eq!(second, reference);
            (second_stream, first_stream)
        };
        finish_receipt(
            &mut receipt,
            &reference,
            json!({
                "kind":"recorded","outcome":{"kind":"returned",
                    "result":{"kind":"success","value":restored}},
            }),
        )
        .await;
        assert_eq!(events.recv().await.unwrap(), restored);
        assert!(
            tokio::time::timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err()
        );
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn leaving_chat_cancels_queued_upload_without_waiting_for_the_slot() {
    let dir = tempfile::tempdir().unwrap();
    let channel = HostChannel::new();
    let attached = HostBridge::attach(channel.clone(), dir.path().into(), Handle::current())
        .await
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (generation, session, _anchor) = progress_host(&attached.bridge, &listener, "root").await;
    let (_app, mut events) = attachment_driver(&attached, &channel);
    tokio::time::timeout(Duration::from_secs(5), async {
        channel
            .send("test.upload", json!({"generation":generation}))
            .unwrap();
        let mut first = accept_upload(&listener, session).await;
        let reference = prepare_mutation(&mut first).await;
        channel
            .send(
                "test.upload",
                json!({"generation":generation,"attempt":"queued"}),
            )
            .unwrap();
        channel.send("test.leaveUpload", json!("queued")).unwrap();
        assert_eq!(events.recv().await.unwrap(), json!({"left":"queued"}));
        assert_eq!(events.recv().await.unwrap(), json!({"kind":"cancelled"}));
        assert!(
            tokio::time::timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err()
        );
        finish_mutation(&mut first, reference).await;
        assert_eq!(events.recv().await.unwrap(), "done");
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn upload_receipt_stream_failure_timeout_and_cancel_settle_without_reupload() {
    enum ReceiptStream {
        Disconnect,
        Stall,
        Cancel,
    }
    for fault in [
        ReceiptStream::Disconnect,
        ReceiptStream::Stall,
        ReceiptStream::Cancel,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let channel = HostChannel::new();
        let attached = HostBridge::attach(channel.clone(), dir.path().into(), Handle::current())
            .await
            .unwrap();
        let bridge = &attached.bridge;
        save_upload_test_host(bridge).await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (generation, session, _anchor) = upload_receipt_connection(bridge, &listener).await;
        let (_app, mut events) = attachment_driver(&attached, &channel);
        tokio::time::timeout(Duration::from_secs(10), async {
            channel
                .send("test.upload", json!({"generation": generation}))
                .unwrap();
            let mut upload = accept_upload(&listener, session).await;
            let reference = prepare_mutation(&mut upload).await;
            drop(upload);
            assert_eq!(
                events.recv().await.unwrap(),
                json!({"attemptId":"attempt","phase":"confirming"})
            );
            let receipt = accept_receipt(&listener, session, &reference).await;
            let (_stalled, deadline) = match fault {
                ReceiptStream::Disconnect => {
                    drop(receipt);
                    (None, Duration::from_secs(2))
                }
                ReceiptStream::Stall => (
                    Some(receipt),
                    RECEIPT_QUERY_TIMEOUT + Duration::from_secs(2),
                ),
                ReceiptStream::Cancel => {
                    channel.send("test.cancelUpload", json!(null)).unwrap();
                    (Some(receipt), Duration::from_secs(2))
                }
            };
            let result = tokio::time::timeout(deadline, events.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(result["kind"], "unconfirmed");
            assert!(
                bridge
                    .state
                    .lock()
                    .await
                    .current("root", generation)
                    .is_some()
            );
            assert!(
                tokio::time::timeout(Duration::from_millis(100), listener.accept())
                    .await
                    .is_err(),
                "a failed receipt lookup must not start another upload"
            );
        })
        .await
        .unwrap();
    }
}

async fn save_upload_test_host(bridge: &Arc<Bridge>) {
    bridge.state.lock().await.profiles.insert(
        "root".into(),
        serde_json::from_value(json!({
            "rootId":"root","hostName":"test","hostPeerId":bridge.peer_id.to_string(),
            "relays":[],"directEndpoints":[],
        }))
        .unwrap(),
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn document_preview_rejects_paths_and_revoked_blobs_before_presentation() {
    let dir = tempfile::tempdir().unwrap();
    let channel = HostChannel::new();
    let attached = HostBridge::attach(channel.clone(), dir.path().into(), Handle::current())
        .await
        .unwrap();
    let (_app, mut events) = attachment_driver(&attached, &channel);
    channel.send("test.document", Value::Null).unwrap();
    let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        event,
        json!({"unsupported":true,"path":"TypeError","revoked":"TypeError","uploadPath":"TypeError","forged":"TypeError"})
    );
}

fn attachment_driver(
    attached: &HostBridge,
    channel: &HostChannel,
) -> (
    nsh_testing::Headless,
    tokio::sync::mpsc::UnboundedReceiver<Value>,
) {
    let (send, receive) = tokio::sync::mpsc::unbounded_channel();
    channel.handle("test.uploadEvent", move |mut call| {
        send.send(call.take_data()).unwrap();
    });
    let mut config = crate::engine_config_with_bridge(channel.clone(), Handle::current(), attached);
    config.app = nsh_engine::Bundle::source(
        r#"
        import { host } from 'nsh';
        import { iosAttachments } from 'maka/host';
        host.on('ios.attachmentProgress', event => {
            if (event.phase === 'confirming') host.post('test.uploadEvent', event);
        });
        host.on('test.document', async () => {
            const preview = iosAttachments.documentPreview('application/pdf', 'Report.pdf');
            const present = preview.present.bind(preview);
            const rejected = async (value, use = present) => {
                try {
                    await use(value);
                    return null;
                } catch (err) {
                    return err.name;
                }
            };
            const url = URL.createObjectURL(new Blob(['%PDF-1.7']));
            URL.revokeObjectURL(url);
            const path = await rejected('file:///synthetic.pdf');
            const revoked = await rejected(url);
            const upload = source => iosAttachments.upload('root', 1, 'conversation', 'bad', 'file', source);
            const uploadPath = await rejected('file:///synthetic.pdf', upload);
            const forged = await rejected({ path: '/synthetic.pdf', size: 1 }, upload);
            preview.dispose();
            host.post('test.uploadEvent', {
                unsupported: iosAttachments.documentPreview('text/html', 'Report.pdf') === null,
                path, revoked, uploadPath, forged,
            });
        });
        host.on('test.pickUpload', async ({generation}) => {
            try {
                const [file] = await iosAttachments.pickFiles(1, 64 * 1024 * 1024);
                host.post('test.uploadEvent', {name: file.name, size: file.size, mime: file.mime});
                const result = iosAttachments.upload('root', generation, 'conversation',
                    'attempt', file.name, file);
                file.dispose();
                host.post('test.uploadEvent', await result);
            } catch (err) {
                host.post('test.uploadEvent', {error: String(err)});
            }
        });
        host.on('test.upload', async ({generation, attempt = 'attempt'}) => {
            const url = URL.createObjectURL(new File([new Uint8Array([0, 255])], 'raw.bin'));
            try {
                const result = await iosAttachments.upload('root', generation, 'conversation',
                    attempt, 'raw.bin', url);
                host.post('test.uploadEvent', result);
            } catch (err) {
                host.post('test.uploadEvent', {error: String(err)});
            } finally {
                URL.revokeObjectURL(url);
            }
        });
        host.on('test.cancelUpload', () => iosAttachments.cancel('attempt'));
        host.on('test.leaveUpload', attempt => {
            iosAttachments.cancelBeforeConfirm(attempt);
            host.post('test.uploadEvent', {left: attempt});
        });
    "#
        .into(),
    )
    .with_capabilities_json(Some(r#"{"host":true,"picker":true}"#))
    .unwrap()
    .into();
    (nsh_testing::Headless::start(config).unwrap(), receive)
}

async fn upload_receipt_connection(
    bridge: &Arc<Bridge>,
    listener: &TcpListener,
) -> (
    u64,
    Uuid,
    tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
) {
    let generation = bridge.state.lock().await.start_admission(
        "root",
        CancellationToken::new(),
        Authority::Independent,
    );
    let session = Uuid::new_v4();
    let endpoint = format!("ws://{}/runtime-host", listener.local_addr().unwrap());
    let (snapshot, anchor) = tokio::join!(
        async {
            let connection = RemoteHostConnection::connect_websocket(
                &endpoint,
                TlsTrust::System,
                "fixture".into(),
                "root",
                "test".into(),
            )
            .await
            .unwrap();
            bridge
                .install_observed(
                    bridge.trace("host", "root"),
                    generation,
                    connection,
                    "quic",
                    None,
                )
                .await
                .unwrap()
        },
        async {
            let mut anchor = open_anchor(listener).await;
            send_frame(
                &mut anchor,
                json!({"kind":"connected","value":{
                    "version":1,"epoch":Uuid::new_v4(),"session":session,
                    "source":{"stateDomain":"root","deployment":Uuid::new_v4(),"revision":1},
                    "consumers":{"agent":[Uuid::new_v4()], "receipts":[Uuid::new_v4()]},
                    "catalogue":{"endpoints":{
                        "agent":{"registration_epoch":Uuid::new_v4()},
                        "receipts":{"registration_epoch":Uuid::new_v4()},
                    }},
                }}),
            )
            .await;
            anchor
        },
    );
    assert_eq!(
        snapshot["connections"]["root"]["connection"]["generation"],
        generation
    );
    (generation, session, anchor)
}

async fn accept_upload(
    listener: &TcpListener,
    session: Uuid,
) -> tokio_tungstenite::WebSocketStream<tokio::net::TcpStream> {
    let (socket, _) = listener.accept().await.unwrap();
    let mut ws = accept_async(socket).await.unwrap();
    assert_eq!(
        read_frame(&mut ws).await["request"]["session"],
        session.to_string()
    );
    send_frame(&mut ws, json!({"kind":"accepted"})).await;
    let call = read_frame(&mut ws).await;
    assert_eq!(call["endpoint"], "agent");
    assert_eq!(call["method"], "uploadAttachment");
    assert_eq!(call["input"]["bytes"], 2);
    let resource = read_frame(&mut ws).await;
    assert_eq!(resource["file"]["encoding"], "bytes");
    send_frame(&mut ws, json!({"kind":"ready"})).await;
    let mut bytes = Vec::new();
    while bytes.len() < 6 {
        let Message::Binary(part) = ws.next().await.unwrap().unwrap() else {
            panic!("expected binary resource")
        };
        bytes.extend_from_slice(&part);
    }
    assert_eq!(bytes, [0, 0, 0, 2, 0, 255]);
    ws
}

async fn finish_receipt(
    ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    reference: &Value,
    receipt: Value,
) {
    send_frame(
        ws,
        json!({"kind":"finished",
            "result":{"Ok":{"reference":reference,"receipt":receipt}},
            "cleanup":{"Ok":null}
        }),
    )
    .await;
}

async fn accept_receipt(
    listener: &TcpListener,
    session: Uuid,
    reference: &Value,
) -> tokio_tungstenite::WebSocketStream<tokio::net::TcpStream> {
    let (request, ws) = open_receipt(listener, session).await;
    assert_eq!(&request, reference);
    ws
}

async fn open_receipt(
    listener: &TcpListener,
    session: Uuid,
) -> (
    Value,
    tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
) {
    let (socket, _) = listener.accept().await.unwrap();
    let mut ws = accept_async(socket).await.unwrap();
    assert_eq!(
        read_frame(&mut ws).await["request"]["session"],
        session.to_string()
    );
    send_frame(&mut ws, json!({"kind":"accepted"})).await;
    let mut call = read_frame(&mut ws).await;
    assert_eq!(call["endpoint"], "receipts");
    assert_eq!(call["method"], "read");
    let _descriptors = read_frame(&mut ws).await;
    send_frame(&mut ws, json!({"kind":"ready"})).await;
    (call["input"].take(), ws)
}
