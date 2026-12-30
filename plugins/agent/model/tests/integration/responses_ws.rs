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

use futures_util::{SinkExt, StreamExt};
use maka_agent_facts::model::prompt::{ContentPart, Message};
use maka_model::{
    Conversation, ModelError, ModelExecutor, ModelRequest, ProviderAuth, ProviderConfig,
    ProviderFailureReason, ProviderKind,
};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_util::sync::CancellationToken;

fn ws_request(base_url: &str, text: &str) -> ModelRequest {
    ModelRequest {
        operation: maka_agent_facts::context::ModelOperation::Inference,
        language: maka_agent_facts::language::Language::EN,
        provider: ProviderConfig {
            remote: None,
            image_input: None,
            adapter: None,
            connection_id: Some("conn-ws".into()),
            capabilities: Default::default(),
            kind: ProviderKind::OpenaiResponses {
                freeform_tools: true,
            },
            model: "gpt-5.4".into(),
            base_url: base_url.into(),
            auth: ProviderAuth::ApiKey("sk-test".into()),
            headers: Default::default(),
            network: Default::default(),
            body_overlay: None,
            request_compression: Default::default(),
            input_modalities: Default::default(),
            media_transport: Default::default(),
        },
        prompt: vec![Message::User {
            content: vec![ContentPart::Text {
                text: text.into(),
                provider_options: None,
            }],
            provider_options: None,
        }]
        .into(),
        tools: vec![],
        tool_choice: Default::default(),
        provider_options: json!({}),
        max_output_tokens: Some(64),
    }
}

async fn drain_error(
    executor: &ModelExecutor,
    request: ModelRequest,
    conversation: &Conversation,
) -> ModelError {
    let mut stream = executor
        .stream_in_conversation(
            request,
            CancellationToken::new(),
            Some(conversation.clone()),
        )
        .await
        .expect("stream opened");
    while let Some(item) = stream.next().await {
        if let Err(err) = item {
            return err;
        }
    }
    panic!("expected stream error");
}

#[tokio::test]
async fn responses_ws_cancelled_terminates_promptly_without_waiting_for_idle_timeout() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}/v1");

    let connections = Arc::new(AtomicUsize::new(0));
    let srv_connections = connections.clone();
    let server = tokio::spawn(async move {
        // Connection 1: send response.created + response.cancelled and keep the socket open
        // (matching a multiplexed WS proxy waiting for the next response.create).
        let (stream1, _) = listener.accept().await.unwrap();
        srv_connections.fetch_add(1, Ordering::SeqCst);
        let mut ws1 = tokio_tungstenite::accept_async(stream1).await.unwrap();
        let _req1 = ws1.next().await.unwrap().unwrap();
        ws1.send(WsMessage::Text(
            json!({"type":"response.created","response":{"id":"resp_cancel","status":"in_progress"}})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
        ws1.send(WsMessage::Text(
            json!({"type":"response.cancelled","response":{"id":"resp_cancel","status":"cancelled"}})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();

        // Connection 2: retry opens a fresh socket with no previous_response_id and succeeds.
        let (stream2, _) = listener.accept().await.unwrap();
        srv_connections.fetch_add(1, Ordering::SeqCst);
        let mut ws2 = tokio_tungstenite::accept_async(stream2).await.unwrap();
        let req2 = ws2.next().await.unwrap().unwrap();
        let payload2: Value = serde_json::from_str(req2.to_text().unwrap()).unwrap();
        assert!(payload2.get("previous_response_id").is_none());
        ws2.send(WsMessage::Text(
            json!({"type":"response.created","response":{"id":"resp_ok","status":"in_progress"}})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
        ws2.send(WsMessage::Text(
            json!({
                "type":"response.completed",
                "response":{
                    "id":"resp_ok",
                    "status":"completed",
                    "output":[{
                        "type":"message",
                        "id":"msg_ok",
                        "role":"assistant",
                        "status":"completed",
                        "content":[{"type":"output_text","text":"ok","annotations":[]}]
                    }]
                }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        // Keep ws1 alive until after ws2 finishes so closing ws1 cannot mask a hang.
        drop(ws1);
    });

    let executor = ModelExecutor::new(Duration::from_secs(30)).expect("executor");
    let conversation = Conversation::default();

    let started = tokio::time::Instant::now();
    let err = drain_error(&executor, ws_request(&base_url, "hello"), &conversation).await;
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "response.cancelled must not wait for idle timeout, elapsed={:?}",
        started.elapsed()
    );
    assert!(matches!(
        err,
        ModelError::Provider(ref failure)
            if failure.reason() == ProviderFailureReason::StreamTruncated
                && failure.replay_safe()
                && failure.retained_output_safe()
    ));

    let mut stream = executor
        .stream_in_conversation(
            ws_request(&base_url, "hello"),
            CancellationToken::new(),
            Some(conversation.clone()),
        )
        .await
        .expect("retry stream");
    while let Some(item) = stream.next().await {
        item.expect("retry event ok");
    }
    assert_eq!(connections.load(Ordering::SeqCst), 2);
    server.await.unwrap();
}

#[tokio::test]
async fn responses_ws_error_frames_preserve_top_level_status_and_retry_headers() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}/v1");

    let frames = vec![
        json!({
            "type": "error",
            "status": 429,
            "headers": {"retry-after": "2"},
            "error": {"type": "proxy_limit", "message": "slow down"}
        }),
        json!({
            "type": "error",
            "status": 502,
            "error": {"type": "bad_gateway", "message": "upstream gateway error"}
        }),
        json!({
            "type": "error",
            "status": 401,
            "error": {"message": "Unauthorized"}
        }),
        json!({
            "type": "error",
            "status": 429,
            "headers": {"retry-after": "2"},
            "error": {
                "type": "usage_limit_reached",
                "message": "The usage limit has been reached",
                "resets_at": 4_000_000_000_u64
            }
        }),
        json!({
            "type": "response.failed",
            "response": {"error": {
                "code": "usage_limit_reached",
                "message": "The usage limit has been reached",
                "resets_at": 4_000_000_000_u64
            }}
        }),
    ];

    let server = tokio::spawn(async move {
        let mut held = Vec::new();
        for frame in frames {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            let _req = ws.next().await.unwrap().unwrap();
            ws.send(WsMessage::Text(frame.to_string().into()))
                .await
                .unwrap();
            held.push(ws);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        drop(held);
    });

    let executor = ModelExecutor::new(Duration::from_secs(30)).expect("executor");
    let conversation = Conversation::default();

    let err_429 = drain_error(&executor, ws_request(&base_url, "a"), &conversation).await;
    assert!(matches!(
        err_429,
        ModelError::Provider(ref failure)
            if failure.reason() == ProviderFailureReason::RateLimit
                && failure.status() == Some(429)
                && failure.replay_safe()
                && failure.retry_at_unix_ms().is_some()
    ));

    let err_502 = drain_error(&executor, ws_request(&base_url, "b"), &conversation).await;
    assert!(matches!(
        err_502,
        ModelError::Provider(ref failure)
            if failure.reason() == ProviderFailureReason::ProviderUnavailable
                && failure.status() == Some(502)
                && failure.replay_safe()
    ));

    let err_401 = drain_error(&executor, ws_request(&base_url, "c"), &conversation).await;
    assert!(matches!(
        err_401,
        ModelError::Http { status: 401, message: Some(ref msg) } if msg == "Unauthorized"
    ));

    // A used-up ChatGPT plan has the time of its reset in the error itself, also in a
    // failure inside the stream, which has no status.
    for (text, status) in [("d", Some(429)), ("e", None)] {
        let used_up = drain_error(&executor, ws_request(&base_url, text), &conversation).await;
        assert!(
            matches!(
                used_up,
                ModelError::Provider(ref failure)
                    if failure.reason() == ProviderFailureReason::RateLimit
                        && failure.status() == status
                        && failure.retry_at_unix_ms() == Some(4_000_000_000_000)
            ),
            "{used_up:?}"
        );
    }

    server.await.unwrap();
}
