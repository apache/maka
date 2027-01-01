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

mod discovery;

use std::{sync::Arc, time::Duration};

use maka_agent_facts::model::ModelEvent;
use maka_agent_facts::model::ModelFinishReason;
use maka_agent_facts::model::ModelPart;
use maka_agent_facts::model::ModelStep;
use maka_agent_facts::model::ModelUsage;
use maka_agent_facts::model::TextKind;
use maka_model::{ModelExecutor, ModelRequest, ProviderConfig, ProviderKind, StepBuilder};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

fn request(base_url: &str) -> ModelRequest {
    ModelRequest {
        operation: maka_agent_facts::context::ModelOperation::Inference,
        language: maka_agent_facts::language::Language::EN,
        provider: ProviderConfig {
            remote: None,
            image_input: None,
            adapter: None,
            connection_id: None,
            capabilities: Default::default(),
            kind: ProviderKind::OpenaiCompatible {
                name: "local-gateway".into(),
            },
            model: "fixture".into(),
            base_url: base_url.into(),
            auth: maka_model::ProviderAuth::ApiKey("test".into()),
            headers: Default::default(),
            network: Default::default(),
            body_overlay: None,
            request_compression: Default::default(),
            input_modalities: Default::default(),
            media_transport: Default::default(),
        },
        prompt: vec![maka_model::prompt::Message::user("hello")].into(),
        tools: vec![],
        tool_choice: Default::default(),
        provider_options: json!({}),
        max_output_tokens: Some(32),
    }
}

pub(super) async fn body(socket: &mut TcpStream) -> Value {
    let mut headers = Vec::new();
    while !headers.ends_with(b"\r\n\r\n") {
        headers.push(socket.read_u8().await.unwrap());
        assert!(headers.len() < 8192);
    }
    let headers = String::from_utf8(headers).unwrap();
    let length = headers.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("content-length")
            .then(|| value.trim().parse::<usize>().unwrap())
    });
    let mut bytes = Vec::new();
    if let Some(length) = length {
        assert!(length < 64 * 1024);
        bytes.resize(length, 0);
        socket.read_exact(&mut bytes).await.unwrap();
    } else {
        assert!(
            headers
                .to_ascii_lowercase()
                .contains("transfer-encoding: chunked")
        );
        loop {
            let mut line = Vec::new();
            while !line.ends_with(b"\r\n") {
                line.push(socket.read_u8().await.unwrap());
            }
            let length =
                usize::from_str_radix(String::from_utf8(line).unwrap().trim(), 16).unwrap();
            assert!(bytes.len() + length < 64 * 1024);
            let offset = bytes.len();
            bytes.resize(offset + length, 0);
            socket.read_exact(&mut bytes[offset..]).await.unwrap();
            assert_eq!(socket.read_u16().await.unwrap(), 0x0d0a);
            if length == 0 {
                break;
            }
        }
    }
    serde_json::from_slice(&bytes).unwrap()
}

async fn response(socket: &mut TcpStream, status: u16, content: &str) {
    let mime = if status == 200 {
        "text/event-stream"
    } else {
        "text/plain"
    };
    socket.write_all(format!("HTTP/1.1 {status} Test\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{content}", content.len()).as_bytes()).await.unwrap();
}

async fn assert_closed(socket: &mut TcpStream) {
    let closed = socket.read(&mut [0]).await;
    assert!(
        matches!(closed, Ok(0))
            || matches!(closed, Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset)
    );
}

fn completion(deltas: &[Value]) -> String {
    let mut data = String::new();
    for delta in deltas {
        let chunk = json!({"id":"reply","created":1,"model":"fixture","choices":[{"index":0,"delta":delta,"finish_reason":null}]});
        data.push_str(&format!("data: {chunk}\n\n"));
    }
    let finish = json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":4,"completion_tokens":6,"total_tokens":10}});
    data + &format!("data: {finish}\n\ndata: [DONE]\n\n")
}

async fn collect(executor: &ModelExecutor, url: &str) -> Result<ModelStep, String> {
    collect_with_usage(executor, request(url)).await.0
}

async fn collect_with_usage(
    executor: &ModelExecutor,
    request: ModelRequest,
) -> (Result<ModelStep, String>, Option<ModelUsage>) {
    let mut stream = executor
        .stream(request, CancellationToken::new())
        .await
        .unwrap();
    let usage = stream.terminal_usage();
    let mut builder = StepBuilder::default();
    let mut failure = None;
    while let Some(event) = stream.next().await {
        match event {
            Ok(event) => builder.push(event.event).unwrap(),
            Err(error) => {
                failure = Some(error.to_string());
                break;
            }
        }
    }
    stream
        .cancel_and_wait()
        .await
        .expect("actual stream cleanup");
    let step = failure.map_or_else(|| Ok(builder.finish().unwrap()), Err);
    (step, usage.get().cloned())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ordered_raw_reasoning_preserves_empty_fields_and_reopened_parts() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let wire = body(&mut socket).await;
            // One HTTP write intentionally allows fetch to read ahead through every field.
            response(
                &mut socket,
                200,
                &completion(&[
                    json!({"reasoning_content":""}),
                    json!({"content":"A"}),
                    json!({"reasoning":"why","reasoning_details":[{"type":"reasoning.text","text":"why","index":0,"format":"unknown"}]}),
                    json!({"content":"B"}),
                    json!({"reasoning_content":"last","reasoning":"ignored"}),
                    json!({"content":"C"}),
                    json!({"reasoning":""}),
                ]),
            )
            .await;
            wire
        });
        let executor = ModelExecutor::new(Duration::from_secs(10)).unwrap();
        let step = collect(&executor, &url).await.unwrap();
        let expected = [
            (TextKind::Thinking, "", Some("reasoning_content")),
            (TextKind::Text, "A", None),
            (TextKind::Thinking, "why", Some("reasoning")),
            (TextKind::Text, "B", None),
            (TextKind::Thinking, "last", Some("reasoning_content")),
            (TextKind::Text, "C", None),
            (TextKind::Thinking, "", Some("reasoning")),
        ];
        assert_eq!(step.parts.len(), expected.len());
        for (part, (kind, text, field)) in step.parts.iter().zip(expected) {
            let ModelPart::Text {
                text_kind,
                text: actual,
                provider_options,
            } = part
            else {
                panic!("text part")
            };
            assert_eq!(*text_kind, kind);
            assert!(actual.chunks().flat_map(str::bytes).eq(text.bytes()));
            assert_eq!(
                provider_options
                    .as_ref()
                    .and_then(|v| v["maka"]["openAiChatReasoningField"].as_str()),
                field
            );
        }
        assert_eq!(step.usage.input_tokens, Some(4));
        assert_eq!(step.usage.output_tokens, Some(6));
        assert_eq!(
            server.await.unwrap()["stream_options"],
            json!({"include_usage":true})
        );
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn empty_reasoning_fields_do_not_split_an_answer_or_repeat() {
    let call = |arguments| json!([{"index":0,"id":"call","type":"function","function":{"name":"weather","arguments":arguments}}]);
    let cases = [
        (
            vec![
                json!({"role":"assistant","content":"","reasoning_content":""}),
                json!({"content":"One ","reasoning_content":""}),
                json!({"content":"answer","reasoning_content":""}),
                json!({"content":"","reasoning_content":""}),
            ],
            vec![("reasoning_content", ""), ("text", "One answer")],
        ),
        (
            vec![
                json!({"content":"One "}),
                json!({"content":"answer","reasoning":""}),
                json!({"content":".","reasoning":""}),
            ],
            vec![("text", "One answer."), ("reasoning", "")],
        ),
        (
            vec![
                json!({"content":"One "}),
                json!({"content":"answer","reasoning":""}),
                json!({"reasoning":"why"}),
            ],
            vec![("text", "One answer"), ("reasoning", "why")],
        ),
        (
            vec![
                json!({"reasoning_content":"why"}),
                json!({"reasoning_content":"","tool_calls":call("{")}),
                json!({"reasoning_content":"","tool_calls":call("}")}),
                json!({"reasoning_content":"","content":"Sunny"}),
                json!({"reasoning_content":"","content":"."}),
            ],
            vec![
                ("reasoning_content", "why"),
                ("text", "Sunny."),
                ("call", "weather"),
            ],
        ),
    ];
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let executor = ModelExecutor::new(Duration::from_secs(10)).unwrap();
    for (deltas, expected) in cases {
        let serve = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            body(&mut socket).await;
            response(&mut socket, 200, &completion(&deltas)).await;
        };
        let (step, ()) = tokio::join!(collect(&executor, &url), serve);
        let step = step.unwrap();
        let parts: Vec<_> = step
            .parts
            .iter()
            .map(|part| match part {
                ModelPart::Text {
                    text,
                    provider_options,
                    ..
                } => (
                    provider_options
                        .as_ref()
                        .and_then(|v| v["maka"]["openAiChatReasoningField"].as_str())
                        .unwrap_or("text"),
                    text.chunks().collect::<String>(),
                ),
                ModelPart::ToolCall { call, .. } => ("call", call.name.to_string()),
                other => panic!("unexpected part {other:?}"),
            })
            .collect();
        let expected: Vec<_> = expected
            .into_iter()
            .map(|(kind, text)| (kind, text.to_owned()))
            .collect();
        assert_eq!(parts, expected);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_local_tool_call_that_ends_with_stop_still_waits_for_its_result() {
    let cases = [
        // Google's OpenAI-compatible endpoint sends no index and finishes with "stop".
        (
            json!({"role":"assistant","tool_calls":[{"id":"call","type":"function","function":{"name":"weather","arguments":"{}"}}]}),
            ModelFinishReason::ToolCalls,
        ),
        (
            json!({"content":"Sunny.","executed_tools":[{"id":"call","type":"search","arguments":"{}","output":"sunny"}]}),
            ModelFinishReason::Stop,
        ),
    ];
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let executor = ModelExecutor::new(Duration::from_secs(10)).unwrap();
    for (delta, expected) in cases {
        let serve = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            body(&mut socket).await;
            response(&mut socket, 200, &completion(&[delta])).await;
        };
        let (step, ()) = tokio::join!(collect(&executor, &url), serve);
        let step = step.unwrap();
        assert!(
            step.parts
                .iter()
                .any(|part| matches!(part, ModelPart::ToolCall { .. }))
        );
        assert_eq!(step.finish_reason, expected);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chat_annotations_resolve_reopened_text_parts_through_model_stream() {
    use maka_agent_facts::model::{CitationAnchor, ModelSource};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        body(&mut socket).await;
        let annotation = |start, end| {
            json!({"type":"url_citation","url_citation":{
                "url":"https://example.org/", "title":"Example", "start_index":start,"end_index":end
            }})
        };
        response(
            &mut socket,
            200,
            &completion(&[
                json!({"content":"首🙂"}),
                json!({"reasoning":"interlude"}),
                json!({"content":"后段"}),
                json!({"annotations":[annotation(1,2), annotation(2,4), annotation(2,99)]}),
            ]),
        )
        .await;
    });
    let executor = ModelExecutor::new(Duration::from_secs(10)).unwrap();
    let step = collect(&executor, &url).await.unwrap();
    server.await.unwrap();
    let anchors = step
        .parts
        .iter()
        .filter_map(|part| match part {
            ModelPart::Source {
                source: ModelSource::Url { url, .. },
                anchor,
            } if url == "https://example.org/" => Some(*anchor),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        anchors,
        [
            Some(CitationAnchor::Range {
                part: 0,
                start: 1,
                end: 2
            }),
            Some(CitationAnchor::Range {
                part: 2,
                start: 0,
                end: 2
            }),
            None,
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failure_reported_inside_a_chat_stream_keeps_its_cause_and_usage() {
    let finish =
        |reason| json!({"choices":[{"index":0,"delta":{"content":""},"finish_reason":reason}]});
    let mut rate_limited = finish("error");
    rate_limited["error"] = json!({"code":429,"message":"Rate limit exceeded"});
    let mut overloaded = finish("error");
    overloaded["choices"][0]["error"] = json!({"code":503,"message":"Provider is overloaded"});
    let cases = [
        // OpenRouter puts its optional error beside the choices or inside one.
        (
            rate_limited,
            "provider failed (RateLimit): Rate limit exceeded",
        ),
        (
            overloaded,
            "provider failed (ProviderUnavailable): Provider is overloaded",
        ),
        (
            finish("error"),
            "provider failed (StreamTruncated): the model provider cut this response short (error)",
        ),
        (
            json!({"error":{"code":503,"message":"The model is overloaded."}}),
            "provider failed (ProviderUnavailable): The model is overloaded.",
        ),
        (
            json!({"error":{"code":"usage_limit_reached","message":"stop","resets_at":4_000_000_000_u64}}),
            "provider failed (RateLimit): stop (retry at Unix 4000000000000 ms)",
        ),
        // Zhipu reports these as finish reasons.
        (
            finish("network_error"),
            "provider failed (StreamTruncated): the model provider cut this response short (network_error)",
        ),
        (
            finish("sensitive"),
            "provider failed (Withheld): the model provider refused to return this response (sensitive)",
        ),
        (
            finish("model_context_window_exceeded"),
            "model input exceeds provider capacity (observed output: true)",
        ),
    ];
    let usage = ModelUsage {
        input_tokens: Some(12),
        output_tokens: Some(3),
        ..Default::default()
    };
    let cases = cases.map(|(last, expected)| (last, expected, Some(&usage)));
    // Without a finish reason the response was cut off, and its count may be short.
    let cut_off = (
        json!({"choices":[{"index":0,"delta":{"content":" answer"}}]}),
        "provider failed (StreamTruncated): model stream ended without finish",
        None,
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let executor = ModelExecutor::new(Duration::from_secs(10)).unwrap();
    for (mut last, expected, usage) in cases.into_iter().chain([cut_off]) {
        last["usage"] = json!({"prompt_tokens":12,"completion_tokens":3});
        let serve = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            body(&mut socket).await;
            let text = json!({"choices":[{"index":0,"delta":{"content":"partial"}}]});
            let stream = format!("data: {text}\n\ndata: {last}\n\ndata: [DONE]\n\n");
            response(&mut socket, 200, &stream).await;
        };
        let ((step, reported), ()) =
            tokio::join!(collect_with_usage(&executor, request(&url)), serve);
        assert_eq!(step.unwrap_err(), expected);
        assert_eq!(reported.as_ref(), usage, "{expected}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_used_up_budget_is_not_taken_for_a_rate_limit() {
    let cases = [
        ("rate_limit_exceeded", "RateLimit"),
        ("credit_balance_exhausted", "QuotaExhausted"),
        ("organization_spend_limit_exceeded", "QuotaExhausted"),
        ("project_spend_limit_exceeded", "QuotaExhausted"),
        ("api_key_spend_limit_exceeded", "QuotaExhausted"),
        ("organization_usage_limit_exceeded", "QuotaExhausted"),
        // ChatGPT plans: one without Codex, and a used-up one that doesn't say when it resets.
        ("usage_not_included", "QuotaExhausted"),
        ("usage_limit_reached", "QuotaExhausted"),
    ];
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let executor = ModelExecutor::new(Duration::from_secs(10)).unwrap();
    for (code, expected) in cases {
        let serve = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            body(&mut socket).await;
            let error = json!({"error":{"code":code,"message":"stop"}});
            response(&mut socket, 429, &error.to_string()).await;
        };
        let (step, ()) = tokio::join!(collect(&executor, &url), serve);
        assert_eq!(
            step.unwrap_err(),
            format!("provider failed ({expected}): stop"),
            "{code}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failure_reported_inside_a_responses_stream_keeps_its_cause_and_usage() {
    let incomplete = |reason| json!({"type":"response.incomplete","response":{"incomplete_details":{"reason":reason}}});
    let failed = |code| json!({"type":"response.failed","response":{"error":{"code":code,"message":"Please try again later."}}});
    let cases = [
        (
            incomplete("content_filter"),
            "provider failed (Withheld): the model provider refused to return this response (content_filter)",
        ),
        (
            incomplete("reasoning_deadline_exceeded"),
            "provider failed (StreamTruncated): the model provider cut this response short (reasoning_deadline_exceeded)",
        ),
        (
            incomplete("max_messages"),
            "provider failed (StreamTruncated): the model provider cut this response short (max_messages)",
        ),
        (
            incomplete("something_new"),
            "provider failed (Withheld): the model provider ended this response with an unrecognized finish reason (something_new)",
        ),
        (
            failed("server_is_overloaded"),
            "provider failed (ProviderUnavailable): Please try again later.",
        ),
        (
            failed("slow_down"),
            "provider failed (RateLimit): Please try again later.",
        ),
    ];
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let executor = ModelExecutor::new(Duration::from_secs(10)).unwrap();
    for (mut last, expected) in cases {
        last["response"]["usage"] = json!({"input_tokens":12,"output_tokens":3});
        let serve = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            body(&mut socket).await;
            let stream = [
                json!({"type":"response.created","response":{"id":"response"}}),
                json!({"type":"response.output_item.added","item":{"type":"message","id":"message","content":[]}}),
                json!({"type":"response.output_text.delta","item_id":"message","delta":"partial"}),
                last,
            ]
            .map(|event| format!("data: {event}\n\n"))
            .concat();
            response(&mut socket, 200, &stream).await;
        };
        let mut request = request(&url);
        request.provider.kind = ProviderKind::OpenaiResponses;
        let ((step, usage), ()) = tokio::join!(collect_with_usage(&executor, request), serve);
        assert_eq!(step.unwrap_err(), expected);
        let usage = usage.expect("reported usage");
        assert_eq!(
            (usage.input_tokens, usage.output_tokens),
            (Some(12), Some(3)),
            "{expected}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_finished_provider_search_is_kept_when_the_answer_is_withheld() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let executor = ModelExecutor::new(Duration::from_secs(10)).unwrap();
    let search = |status| json!({"type":"web_search_call","id":"search","status":status});
    let serve = async {
        let (mut socket, _) = listener.accept().await.unwrap();
        body(&mut socket).await;
        let stream = [
            json!({"type":"response.output_item.added","item":search("in_progress")}),
            json!({"type":"response.incomplete","response":{
                "incomplete_details":{"reason":"content_filter"},"output":[search("completed")]
            }}),
        ]
        .map(|event| format!("data: {event}\n\n"))
        .concat();
        response(&mut socket, 200, &stream).await;
    };
    let mut request = request(&url);
    request.provider.kind = ProviderKind::OpenaiResponses;
    let drain = async {
        let mut stream = executor
            .stream(request, CancellationToken::new())
            .await
            .unwrap();
        let mut settled = None;
        let error = loop {
            match stream.next().await.expect("the response fails") {
                Ok(event) => {
                    if let ModelEvent::ProviderToolResult {
                        id,
                        is_error: false,
                        provider_options,
                        ..
                    } = event.event
                    {
                        settled = Some((id, provider_options.unwrap()));
                    }
                }
                Err(error) => break error,
            }
        };
        stream.cancel_and_wait().await.unwrap();
        (settled, error.to_string())
    };
    let ((settled, error), ()) = tokio::join!(drain, serve);
    let (id, options) = settled.expect("the result of the search comes before the error");
    assert_eq!(id, "search");
    // Without the template, the next request leaves the search out.
    assert_eq!(
        options["openai"]["responsesReplay"]["fields"],
        search("completed")
    );
    assert_eq!(
        error,
        "provider failed (Withheld): the model provider refused to return this response (content_filter)"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn usage_retreat_is_exact_once_and_shared_only_with_executor_clones() {
    use maka_mock_ai::{HttpErrorSpec, MockAiBuilder, TurnPlan};

    tokio::time::timeout(Duration::from_secs(30), async {
        let steps = [
            (true, 400u16, "unknown INCLUDE_USAGE"),
            (false, 400, "stream_options still rejected"),
            (false, 200, "ok"), // clone remembers even when the one retry failed
            (true, 401, "stream_options"), // another endpoint is independent; never retry 401
            (true, 400, "invalid model"), // never retry an unrelated 400
            (true, 400, "stream_options"),
            (false, 200, "ok"), // fresh executor forgets
        ];
        let server = MockAiBuilder::new()
            .handler_fn(move |req, ctx| {
                let idx = (ctx.global_turn - 1) as usize;
                let (options, status, text) = steps[idx];
                assert_eq!(req.raw_body.get("stream_options").is_some(), options);
                if status == 200 {
                    TurnPlan::text(text)
                } else {
                    TurnPlan::http_error(HttpErrorSpec::plain(status, text))
                }
            })
            .start()
            .await
            .unwrap();
        let url = server.base_url();
        let executor = ModelExecutor::new(Duration::from_secs(10)).unwrap();
        assert!(collect(&executor, &url).await.is_err());
        assert!(collect(&executor.clone(), &url).await.is_ok());
        let other = url.trim_end_matches("/v1").to_owned();
        assert!(collect(&executor, &other).await.is_err());
        assert!(collect(&executor, &other).await.is_err());
        let fresh = ModelExecutor::new(Duration::from_secs(10)).unwrap();
        assert!(collect(&fresh, &url).await.is_ok());
        assert_eq!(server.request_count(), steps.len() as u64);
        server.shutdown().await;
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn redirect_replay_and_usage_retry_preserve_encoded_header_bytes() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let (_, original) = crate::http_request(&mut socket).await;
            assert!(original.len() > 16 * 1024);
            socket.write_all(b"HTTP/1.1 307 Redirect\r\nLocation: /v1/redirected\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
            drop(socket);
            let (mut socket, _) = listener.accept().await.unwrap();
            let (head, replay) = crate::http_request(&mut socket).await;
            assert!(head.starts_with("POST /v1/redirected "));
            assert_eq!(replay, original, "redirect must replay exact header and history bytes");
            response(&mut socket, 400, "unsupported stream_options").await;
            drop(socket);
            let (mut socket, _) = listener.accept().await.unwrap();
            let (_, retried) = crate::http_request(&mut socket).await;
            let mut expected: Value = serde_json::from_slice(&original).unwrap();
            let fields = expected.as_object_mut().unwrap();
            let messages = fields.remove("messages").unwrap();
            fields.remove("stream_options");
            fields.insert("messages".into(), messages);
            assert_eq!(serde_json::from_slice::<Value>(&retried).unwrap(), expected, "usage negotiation must preserve all fields except stream_options");
            response(&mut socket, 200, &completion(&[json!({"content":"ok"})])).await;
        });
        let mut input = request(&url);
        input.tools.push(Arc::new(maka_model::ToolDefinition {
            provider: None,
            name: "inspect".into(),
            description: "inspect fixture".into(),
            input_schema: json!({"type":"object","properties":{"text":{"type":"string"}}}),
            freeform: None,
            output_schema: None,
        }));
        input.provider.body_overlay = Some(serde_json::Map::from_iter([
            ("routing".into(), json!("中文\n\"".repeat(4096))),
            ("last_overlay".into(), json!({"number":-0.0})),
        ]));
        let executor = ModelExecutor::new(Duration::from_secs(10)).unwrap();
        let mut stream = executor.stream(input, CancellationToken::new()).await.unwrap();
        let mut builder = StepBuilder::default();
        while let Some(event) = stream.next().await {
            builder.push(event.unwrap().event).unwrap();
        }
        stream.cancel_and_wait().await.expect("actual stream cleanup");
        let step = builder.finish().unwrap();
        assert!(matches!(step.parts.as_slice(), [ModelPart::Text { text, text_kind: TextKind::Text, .. }] if text.chunks().flat_map(str::bytes).eq(b"ok".iter().copied())));
        server.await.unwrap();
    }).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancellation_drains_failure_body_and_retry_without_poisoning_capacity() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let (ready, mut received) = tokio::sync::mpsc::channel(2);
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            assert!(body(&mut socket).await.get("stream_options").is_some());
            socket.write_all(b"HTTP/1.1 400 Test\r\nContent-Length: 1000\r\nConnection: close\r\n\r\nstream_options").await.unwrap();
            ready.send(()).await.unwrap();
            assert_closed(&mut socket).await;
            let (mut socket, _) = listener.accept().await.unwrap();
            assert!(body(&mut socket).await.get("stream_options").is_some());
            response(&mut socket, 400, "stream_options").await;
            let (mut socket, _) = listener.accept().await.unwrap();
            assert!(body(&mut socket).await.get("stream_options").is_none());
            ready.send(()).await.unwrap();
            assert_closed(&mut socket).await;
            let (mut socket, _) = listener.accept().await.unwrap();
            assert!(body(&mut socket).await.get("stream_options").is_none());
            response(&mut socket, 200, &completion(&[json!({"content":"ok"})])).await;
        });
        let executor = ModelExecutor::new(Duration::from_secs(10)).unwrap();
        for limit in [0, 9_007_199_254_740_992, u64::MAX] {
            let mut invalid = request(&url);
            invalid.max_output_tokens = Some(limit);
            let result = executor.stream(invalid, CancellationToken::new()).await;
            assert!(matches!(result, Err(maka_model::ModelError::Adapter(message))
                if message == "maxOutputTokens must be a positive JavaScript safe integer"));
        }
        for _ in 0..2 {
            let stream = executor.stream(request(&url), CancellationToken::new()).await.unwrap();
            received.recv().await.unwrap();
            stream.cancel_and_wait().await.expect("actual stream cleanup");
        }
        assert!(collect(&executor.clone(), &url).await.is_ok());
        server.await.unwrap();
    }).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn captured_language_reaches_native_notifications_without_becoming_provider_parameter() {
    use maka_agent_facts::language::Language;
    use maka_mock_ai::{MockAiBuilder, TurnPlan};
    use maka_model::prompt::Message;

    tokio::time::timeout(Duration::from_secs(20), async {
        let executor = ModelExecutor::new(Duration::from_secs(10)).unwrap();
        for (language, expected) in [
            (Language::ZH_CN, "[来自工具 call-原文 的通知]"),
            (Language::ZH_TW, "[來自工具 call-原文 的通知]"),
        ] {
            let server = MockAiBuilder::new()
                .handler_fn(|_, _| TurnPlan::text("seen"))
                .start()
                .await
                .unwrap();
            let url = server.base_url();
            let mut input = request(&url);
            input.language = language;
            input.prompt = vec![Message::notification(
                "call-原文",
                "worker result: Keep 原文",
            )]
            .into();
            let mut stream = executor
                .stream(input, CancellationToken::new())
                .await
                .unwrap();
            while let Some(event) = stream.next().await {
                event.unwrap();
            }
            stream.cancel_and_wait().await.unwrap();
            let recorded = server.recorded_requests();
            assert_eq!(recorded.len(), 1);
            let wire = &recorded[0].raw_body;
            assert_eq!(wire["messages"][0]["role"], "user");
            assert_eq!(
                wire["messages"][0]["content"],
                json!([{ "type":"text", "text":expected }, { "type":"text", "text":"worker result: Keep 原文" }])
            );
            assert_eq!(wire.get("language"), None);
            server.shutdown().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn full_request_byte_count_matches_upload_and_stops_oversized_headers() {
    use maka_mock_ai::{FinishReason, MockAiBuilder, TurnPlan};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let mut input = request(&url);
    input.provider.body_overlay = Some(serde_json::Map::from_iter([(
        "fixture".into(),
        json!(r#"quoted " and Unicode 图片"#),
    )]));
    input.tools.push(Arc::new(maka_model::ToolDefinition {
        provider: None,
        name: "read_fixture".into(),
        description: "read an image region".into(),
        input_schema: json!({"type":"object","properties":{"path":{"type":"string"}}}),
        freeform: None,
        output_schema: None,
    }));
    let bytes = input.encoded_request_bytes().await.unwrap();
    input.provider.image_input = Some(maka_agent_facts::configuration::ImageInput {
        request_bytes: Some(bytes - 1),
        ..Default::default()
    });
    let executor = ModelExecutor::new(Duration::from_secs(10)).unwrap();
    let error = match executor.stream(input, CancellationToken::new()).await {
        Ok(_) => panic!("oversized full request must fail before upload"),
        Err(error) => error,
    };
    assert!(
        matches!(error, maka_model::ModelError::ImageInputPayloadTooLarge { bytes: actual, limit } if actual == bytes && limit == bytes - 1)
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(80), listener.accept())
            .await
            .is_err(),
        "oversized request must fail before opening a TCP connection"
    );

    let server = MockAiBuilder::new()
        .handler_fn(|_, _| TurnPlan::new().finish(FinishReason::Stop))
        .start_with_listener(listener)
        .await
        .unwrap();

    let mut input = request(&url);
    input.provider.body_overlay = Some(serde_json::Map::from_iter([(
        "fixture".into(),
        json!(r#"quoted " and Unicode 图片"#),
    )]));
    input.tools.push(Arc::new(maka_model::ToolDefinition {
        provider: None,
        name: "read_fixture".into(),
        description: "read an image region".into(),
        input_schema: json!({"type":"object","properties":{"path":{"type":"string"}}}),
        freeform: None,
        output_schema: None,
    }));
    input.provider.image_input = Some(maka_agent_facts::configuration::ImageInput {
        request_bytes: Some(bytes),
        ..Default::default()
    });
    let mut stream = executor
        .stream(input, CancellationToken::new())
        .await
        .unwrap();
    while let Some(event) = stream.next().await {
        event.unwrap();
    }
    stream.cancel_and_wait().await.unwrap();
    let recorded = server.recorded_requests();
    assert_eq!(recorded.len(), 1);
    assert_eq!(
        recorded[0].prompt_bytes as u64, bytes,
        "count covers actual model/options/messages/overlay envelope"
    );
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ollama_cloud_policy_sends_reasoning_replay_and_receives_a_reply() {
    use maka_agent_facts::configuration::ModelInfo;
    use maka_agent_ports::provider::{Connection, Resolve};
    use maka_mock_ai::{FinishReason, MockAiBuilder, TurnPlan, Usage};
    use maka_model::prompt::{AssistantPart, Message};
    use maka_providers::{api::ApiProviders, catalog::Snapshot};

    tokio::time::timeout(Duration::from_secs(20), async {
        let server = MockAiBuilder::new()
            .handler_fn(|req, _| {
                let wire = &req.raw_body;
                assert_eq!(
                    wire["messages"][0],
                    json!({"role":"assistant","content":"previous reply","reasoning":"previous thought"})
                );
                assert!(wire["messages"][0].get("reasoning_content").is_none());
                assert_eq!(wire["stream_options"], json!({"include_usage":true}));
                assert!(wire.get("maka").is_none());
                TurnPlan::new()
                    .push_reasoning("new thought")
                    .push_text("reply")
                    .with_usage(Usage::new(4, 6))
                    .finish(FinishReason::Stop)
            })
            .start()
            .await
            .unwrap();
        let url = server.base_url();
        let binding = ApiProviders::definition("ollama-cloud", Arc::new(Snapshot::bundled().unwrap())).unwrap();
        let model = binding.prepare(Resolve {
            service_tier: None,
            connection: Connection { id: "cloud".into(), revision: 1, configuration: binding.configure(json!({"baseUrl":url})).unwrap() },
            model: ModelInfo::new("deepseek-v4-flash"),
            overrides: None,
            thinking_level: None,
        }).await.unwrap();
        let mut input = request(&url);
        input.provider.kind = model.protocol;
        input.provider.model = model.info.id;
        input.provider.base_url = model.base_url;
        input.provider_options = model.provider_options;
        input.prompt = vec![Message::Assistant {
            content: vec![
                AssistantPart::Reasoning {
                    text: "previous thought".into(),
                    provider_options: Some(json!({"maka":{"openAiChatReasoningField":"reasoning_content"}})),
                },
                AssistantPart::Text { text: "previous reply".into(), provider_options: None },
            ],
            provider_options: None,
        }, Message::user("continue")].into();
        let executor = ModelExecutor::new(Duration::from_secs(10)).unwrap();
        let mut stream = executor.stream(input, CancellationToken::new()).await.unwrap();
        let mut builder = StepBuilder::default();
        while let Some(event) = stream.next().await {
            builder.push(event.unwrap().event).unwrap();
        }
        stream.cancel_and_wait().await.unwrap();
        let step = builder.finish().unwrap();
        assert_eq!(step.usage.output_tokens, Some(6));
        assert!(step.parts.iter().any(|part| matches!(part, ModelPart::Text { text_kind: TextKind::Text, text, .. } if text.chunks().collect::<String>() == "reply")));
        server.shutdown().await;
    }).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explicit_usage_opt_out_is_respected_on_the_first_request() {
    use maka_mock_ai::{MockAiBuilder, TurnPlan};

    tokio::time::timeout(Duration::from_secs(20), async {
        let server = MockAiBuilder::new()
            .handler_fn(|req, _| {
                assert!(req.raw_body.get("stream_options").is_none());
                TurnPlan::text("ok")
            })
            .start()
            .await
            .unwrap();
        let url = server.base_url();
        let mut input = request(&url);
        input.provider_options = json!({"maka":{"includeUsage":false}});
        let executor = ModelExecutor::new(Duration::from_secs(10)).unwrap();
        let mut stream = executor
            .stream(input, CancellationToken::new())
            .await
            .unwrap();
        while let Some(event) = stream.next().await {
            event.unwrap();
        }
        stream.cancel_and_wait().await.unwrap();
        assert_eq!(server.request_count(), 1);
        server.shutdown().await;
    })
    .await
    .unwrap();
}

fn header_value<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim().eq_ignore_ascii_case(name).then(|| value.trim())
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_request_compression_zstd_none_and_415_without_fallback() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let server_requests = requests.clone();
        let server = tokio::spawn(async move {
            // 1. Chat Completions with Zstd -> 200
            let (mut socket, _) = listener.accept().await.unwrap();
            server_requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let (head, raw) = crate::http_request(&mut socket).await;
            assert!(head.starts_with("POST /v1/chat/completions "));
            assert_eq!(header_value(&head, "content-encoding"), Some("zstd"));
            let decoded = zstd::stream::decode_all(raw.as_slice()).expect("valid zstd body");
            let json: Value = serde_json::from_slice(&decoded).unwrap();
            assert_eq!(json["model"], "fixture");
            response(
                &mut socket,
                200,
                &completion(&[json!({"content":"compressed-ok"})]),
            )
            .await;
            drop(socket);

            // 2. Chat Completions with None -> 200, no content-encoding
            let (mut socket, _) = listener.accept().await.unwrap();
            server_requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let (head, raw) = crate::http_request(&mut socket).await;
            assert!(head.starts_with("POST /v1/chat/completions "));
            assert_eq!(header_value(&head, "content-encoding"), None);
            let json: Value = serde_json::from_slice(&raw).unwrap();
            assert_eq!(json["model"], "fixture");
            response(
                &mut socket,
                200,
                &completion(&[json!({"content":"plain-ok"})]),
            )
            .await;
            drop(socket);

            // 3. Chat Completions with Zstd -> 415 (must not silently retry uncompressed)
            let (mut socket, _) = listener.accept().await.unwrap();
            server_requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let (head, raw) = crate::http_request(&mut socket).await;
            assert_eq!(header_value(&head, "content-encoding"), Some("zstd"));
            let _ = zstd::stream::decode_all(raw.as_slice()).expect("valid zstd body");
            response(
                &mut socket,
                415,
                r#"{"error":{"message":"unsupported encoding"}}"#,
            )
            .await;
            drop(socket);

            // 4. Responses HTTP with Zstd -> 415 (must send zstd and fail explicitly without fallback)
            let (mut socket, _) = listener.accept().await.unwrap();
            server_requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let (head, raw) = crate::http_request(&mut socket).await;
            assert!(head.starts_with("POST /v1/responses "));
            assert_eq!(header_value(&head, "content-encoding"), Some("zstd"));
            let decoded = zstd::stream::decode_all(raw.as_slice()).expect("valid zstd body");
            let json: Value = serde_json::from_slice(&decoded).unwrap();
            assert_eq!(json["model"], "fixture");
            response(&mut socket, 415, "unsupported zstd").await;
        });

        let executor = ModelExecutor::new(Duration::from_secs(10)).unwrap();

        // 1. Zstd succeeds
        let mut zstd_req = request(&url);
        zstd_req.provider.request_compression = maka_model::RequestCompression::Zstd;
        let mut stream = executor
            .stream(zstd_req, CancellationToken::new())
            .await
            .unwrap();
        let mut builder = StepBuilder::default();
        while let Some(event) = stream.next().await {
            builder.push(event.unwrap().event).unwrap();
        }
        stream.cancel_and_wait().await.unwrap();
        let step = builder.finish().unwrap();
        assert!(matches!(
            step.parts.as_slice(),
            [ModelPart::Text { text, text_kind: TextKind::Text, .. }]
                if text.chunks().flat_map(str::bytes).eq(b"compressed-ok".iter().copied())
        ));

        // 2. None omits Content-Encoding
        let plain_req = request(&url);
        let mut stream = executor
            .stream(plain_req, CancellationToken::new())
            .await
            .unwrap();
        while let Some(event) = stream.next().await {
            event.unwrap();
        }
        stream.cancel_and_wait().await.unwrap();

        // 3. Chat Completions 415 returns non-retryable RequestEncodingRejected
        let mut rejected_chat = request(&url);
        rejected_chat.provider.request_compression = maka_model::RequestCompression::Zstd;
        let mut stream = executor
            .stream(rejected_chat, CancellationToken::new())
            .await
            .unwrap();
        let err = stream
            .next()
            .await
            .expect("error event")
            .expect_err("415 error");
        stream.cancel_and_wait().await.unwrap();
        match err {
            maka_model::ModelError::RequestEncodingRejected {
                encoding,
                status,
                message,
            } => {
                assert_eq!(encoding, "zstd");
                assert_eq!(status, 415);
                let message = message.expect("explicit 415 message");
                assert!(message.contains("disable request compression"));
                assert!(message.contains("unsupported encoding"));
            }
            other => panic!("expected non-retryable RequestEncodingRejected 415, got {other:?}"),
        }

        // 4. Responses HTTP 415 returns non-retryable RequestEncodingRejected
        let mut rejected_responses = request(&url);
        rejected_responses.provider.kind = ProviderKind::OpenaiResponses;
        rejected_responses.provider.request_compression = maka_model::RequestCompression::Zstd;
        let mut stream = executor
            .stream(rejected_responses, CancellationToken::new())
            .await
            .unwrap();
        let err = stream
            .next()
            .await
            .expect("error event")
            .expect_err("415 error");
        stream.cancel_and_wait().await.unwrap();
        match err {
            maka_model::ModelError::RequestEncodingRejected {
                encoding,
                status,
                message,
            } => {
                assert_eq!(encoding, "zstd");
                assert_eq!(status, 415);
                let message = message.expect("explicit 415 message");
                assert!(message.contains("disable request compression"));
                assert!(message.contains("unsupported zstd"));
            }
            other => panic!("expected non-retryable RequestEncodingRejected 415, got {other:?}"),
        }

        server.await.unwrap();
        assert_eq!(requests.load(std::sync::atomic::Ordering::SeqCst), 4);
    })
    .await
    .unwrap();
}
