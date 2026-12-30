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
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use maka_agent_facts::{
    configuration::MediaTransportCapabilities,
    model::{
        prompt::{ContentPart, FileData, MediaByteSource, Message},
        prompt_source::source::{
            ByteCursor, ByteSource, ChargedBuffer, ReadSource, SourceBudget, SourceRead,
        },
    },
};
use maka_model::{ModelExecutor, ModelRequest, ProviderConfig, ProviderKind};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

struct SyntheticStream {
    total: u64,
    digest: [u8; 32],
}

impl SyntheticStream {
    fn new(total: u64, seed: u8) -> Self {
        let mut digest = [0u8; 32];
        digest[0] = seed;
        digest[1..9].copy_from_slice(&total.to_le_bytes());
        Self { total, digest }
    }
}

struct SyntheticCursor {
    total: u64,
    pos: u64,
    seed: u8,
}

impl ByteSource for SyntheticStream {
    fn len(&self) -> Option<u64> {
        Some(self.total)
    }

    fn sha256(&self) -> Option<[u8; 32]> {
        Some(self.digest)
    }

    fn open(&self, _budget: Arc<dyn SourceBudget>) -> Box<dyn ByteCursor> {
        Box::new(SyntheticCursor {
            total: self.total,
            pos: 0,
            seed: self.digest[0],
        })
    }
}

impl ByteCursor for SyntheticCursor {
    fn read_chunk(&mut self, mut buffer: ChargedBuffer) -> ReadSource<'_> {
        Box::pin(async move {
            if self.pos >= self.total {
                return Ok(SourceRead {
                    buffer,
                    bytes_read: 0,
                    eof: true,
                });
            }
            let remaining = self.total - self.pos;
            let n = usize::try_from(remaining.min(buffer.as_mut().len() as u64)).unwrap();
            let dst = &mut buffer.as_mut()[..n];
            for (i, byte) in dst.iter_mut().enumerate() {
                *byte = self.seed.wrapping_add(((self.pos + i as u64) & 0xFF) as u8);
            }
            self.pos += n as u64;
            let eof = self.pos >= self.total;
            Ok(SourceRead {
                buffer,
                bytes_read: n,
                eof,
            })
        })
    }
}

fn sse_ok_response() -> String {
    let body = concat!(
        "event: response.created\n",
        "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_1\",\"status\":\"in_progress\"}}\n\n",
        "event: response.output_item.added\n",
        "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"message\",\"id\":\"msg_1\",\"role\":\"assistant\",\"status\":\"in_progress\",\"content\":[]}}\n\n",
        "event: response.content_part.added\n",
        "data: {\"type\":\"response.content_part.added\",\"item_id\":\"msg_1\",\"output_index\":0,\"content_index\":0,\"part\":{\"type\":\"output_text\",\"text\":\"\"}}\n\n",
        "event: response.output_text.delta\n",
        "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg_1\",\"output_index\":0,\"content_index\":0,\"delta\":\"ok\"}\n\n",
        "event: response.completed\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\",\"output\":[{\"type\":\"message\",\"id\":\"msg_1\",\"role\":\"assistant\",\"status\":\"completed\",\"content\":[{\"type\":\"output_text\",\"text\":\"ok\",\"annotations\":[]}]}]}}\n\n",
    );
    format!(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
        body.len(),
        body
    )
}

async fn read_request_head_and_count_body(
    socket: &mut TcpStream,
    capture_limit: usize,
) -> (String, u64, Vec<u8>) {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(socket.read_u8().await.unwrap());
        assert!(head.len() < 64 * 1024);
    }
    let head_str: String = head.into_iter().map(char::from).collect();
    let content_len = head_str.lines().find_map(|line| {
        let (k, v) = line.split_once(':')?;
        k.eq_ignore_ascii_case("content-length")
            .then(|| v.trim().parse::<u64>().unwrap())
    });
    let mut reader = tokio::io::BufReader::new(socket);
    let mut total = 0u64;
    let mut captured = Vec::new();
    let mut scratch = vec![0u8; 64 * 1024];
    if let Some(len) = content_len {
        while total < len {
            let want = usize::try_from((len - total).min(scratch.len() as u64)).unwrap();
            let n = reader.read(&mut scratch[..want]).await.unwrap();
            assert!(n > 0);
            total += n as u64;
            if captured.len() < capture_limit {
                let take = (capture_limit - captured.len()).min(n);
                captured.extend_from_slice(&scratch[..take]);
            }
        }
    } else if head_str
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            let chunk_len =
                usize::from_str_radix(line.trim().split(';').next().unwrap(), 16).unwrap();
            if chunk_len == 0 {
                loop {
                    line.clear();
                    reader.read_line(&mut line).await.unwrap();
                    if line == "\r\n" {
                        break;
                    }
                }
                break;
            }
            let mut rem = chunk_len;
            while rem > 0 {
                let want = rem.min(scratch.len());
                let n = reader.read(&mut scratch[..want]).await.unwrap();
                assert!(n > 0);
                rem -= n;
                total += n as u64;
                if captured.len() < capture_limit {
                    let take = (capture_limit - captured.len()).min(n);
                    captured.extend_from_slice(&scratch[..take]);
                }
            }
            let mut crlf = [0u8; 2];
            reader.read_exact(&mut crlf).await.unwrap();
            assert_eq!(&crlf, b"\r\n");
        }
    }
    (head_str, total, captured)
}

fn responses_request(
    base_url: &str,
    media_transport: MediaTransportCapabilities,
    messages: Vec<Message>,
) -> ModelRequest {
    ModelRequest {
        operation: maka_agent_facts::context::ModelOperation::Inference,
        language: maka_agent_facts::language::Language::EN,
        provider: ProviderConfig {
            remote: None,
            image_input: None,
            adapter: None,
            connection_id: Some("conn-1".into()),
            capabilities: Default::default(),
            kind: ProviderKind::OpenaiResponses,
            model: "gpt-6.3-astra".into(),
            base_url: base_url.into(),
            auth: maka_model::ProviderAuth::ApiKey("sk-test".into()),
            headers: Default::default(),
            network: Default::default(),
            body_overlay: None,
            request_compression: Default::default(),
            input_modalities: Default::default(),
            media_transport,
        },
        prompt: messages.into(),
        tools: vec![],
        tool_choice: Default::default(),
        provider_options: json!({}),
        max_output_tokens: Some(64),
    }
}

async fn drain_ok(executor: &ModelExecutor, request: ModelRequest) {
    let mut stream = executor
        .stream(request, CancellationToken::new())
        .await
        .expect("stream opened");
    while let Some(item) = stream.next().await {
        item.expect("stream event ok");
    }
}

#[tokio::test]
async fn openai_files_api_streams_100mib_video_caches_file_id_and_recovers_on_404() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}/v1");

    let file_uploads = Arc::new(AtomicUsize::new(0));
    let uploaded_bytes = Arc::new(AtomicUsize::new(0));
    let response_bodies = Arc::new(tokio::sync::Mutex::new(Vec::<Value>::new()));
    let fail_second_response_once = Arc::new(AtomicUsize::new(0));

    let srv_uploads = file_uploads.clone();
    let srv_bytes = uploaded_bytes.clone();
    let srv_bodies = response_bodies.clone();
    let srv_fail = fail_second_response_once.clone();

    let server = tokio::spawn(async move {
        // Expect:
        // 1. POST /v1/files (100 MiB video) -> file-1
        // 2. POST /v1/responses (uses file-1 + video_read) -> 200 SSE
        // 3. POST /v1/responses (reuses cached file-1) -> 404 No such File
        // 4. POST /v1/files (re-upload after eviction) -> file-2
        // 5. POST /v1/responses (retries with file-2) -> 200 SSE
        for _ in 0..5 {
            let (mut socket, _) = listener.accept().await.unwrap();
            let (head, total_bytes, captured) =
                read_request_head_and_count_body(&mut socket, 256 * 1024).await;
            let first_line = head.lines().next().unwrap_or("");
            if first_line.starts_with("POST /v1/files ") {
                let n = srv_uploads.fetch_add(1, Ordering::SeqCst) + 1;
                srv_bytes.store(total_bytes as usize, Ordering::SeqCst);
                let head_str = String::from_utf8_lossy(&captured[..captured.len().min(512)]);
                assert!(
                    head_str.contains("name=\"purpose\"") && head_str.contains("user_data"),
                    "multipart missing purpose=user_data: {head_str}"
                );
                let body = format!("{{\"id\":\"file-{n}\",\"object\":\"file\"}}");
                let resp = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                socket.write_all(resp.as_bytes()).await.unwrap();
            } else if first_line.starts_with("POST /v1/responses ") {
                let parsed: Value = serde_json::from_slice(&captured).unwrap();
                srv_bodies.lock().await.push(parsed);
                let req_no = srv_fail.fetch_add(1, Ordering::SeqCst);
                if req_no == 1 {
                    let body = r#"{"error":{"message":"No such File object: file-1","type":"invalid_request_error"}}"#;
                    let resp = format!(
                        "HTTP/1.1 404 Not Found\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    socket.write_all(resp.as_bytes()).await.unwrap();
                } else {
                    socket
                        .write_all(sse_ok_response().as_bytes())
                        .await
                        .unwrap();
                }
            } else {
                panic!("unexpected request: {first_line}");
            }
        }
    });

    let executor = ModelExecutor::new(Duration::from_secs(30)).expect("executor");
    let transport = MediaTransportCapabilities {
        files_api: true,
        server_video_read: true,
        inline_video_file: false,
    };

    // >85 MiB (100 MiB) synthetic incompressible video stream, zero full-file Vec allocation
    const HUNDRED_MIB: u64 = 100 * 1024 * 1024;
    let video_source = Arc::new(SyntheticStream::new(HUNDRED_MIB, 0x37));
    let media_source = MediaByteSource::new(
        video_source,
        "sha256:3700000000000000000000000000000000000000000000000000000000000000".into(),
        HUNDRED_MIB,
    );
    let make_msg = || {
        vec![Message::User {
            content: vec![
                ContentPart::text("describe this clip"),
                ContentPart::File {
                    data: FileData::Source(media_source.clone()),
                    media_type: "video/mp4".into(),
                    provider_options: None,
                },
            ],
            provider_options: None,
        }]
    };

    // Turn 1: uploads 100 MiB video once -> file-1 + injects video_read tool
    drain_ok(
        &executor,
        responses_request(&base_url, transport, make_msg()),
    )
    .await;
    assert_eq!(file_uploads.load(Ordering::SeqCst), 1);
    assert!(
        uploaded_bytes.load(Ordering::SeqCst) > HUNDRED_MIB as usize,
        "server must receive full 100 MiB video + multipart framing"
    );

    // Turn 2: hits cached file-1, gets 404, evicts cache, re-uploads -> file-2, retries & succeeds!
    drain_ok(
        &executor,
        responses_request(&base_url, transport, make_msg()),
    )
    .await;
    server.await.unwrap();

    assert_eq!(file_uploads.load(Ordering::SeqCst), 2);
    let bodies = response_bodies.lock().await;
    assert_eq!(bodies.len(), 3);
    // Verify Turn 1 used file-1 and injected video_read
    assert_eq!(
        bodies[0]["input"][0]["content"][1]["type"],
        "input_video_reference"
    );
    assert_eq!(bodies[0]["input"][0]["content"][1]["execution"], "server");
    assert_eq!(bodies[0]["input"][0]["content"][1]["file_id"], "file-1");
    assert!(
        bodies[0]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["type"] == "video_read" && t["execution"] == "server")
    );
    // Verify Turn 2 first tried cached file-1, then retried with re-uploaded file-2
    assert_eq!(bodies[1]["input"][0]["content"][1]["file_id"], "file-1");
    assert_eq!(bodies[2]["input"][0]["content"][1]["file_id"], "file-2");
}

#[tokio::test]
async fn codex_and_magpie_routes_never_call_files_api_or_inject_video_read() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}/v1");

    let captured_bodies = Arc::new(tokio::sync::Mutex::new(Vec::<Value>::new()));
    let srv_bodies = captured_bodies.clone();
    let server = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut socket, _) = listener.accept().await.unwrap();
            let (head, _, captured) =
                read_request_head_and_count_body(&mut socket, 256 * 1024).await;
            let first_line = head.lines().next().unwrap_or("");
            assert!(
                first_line.starts_with("POST /v1/responses "),
                "must NOT hit /v1/files on codex/magpie routes; got {first_line}"
            );
            srv_bodies
                .lock()
                .await
                .push(serde_json::from_slice(&captured).unwrap());
            socket
                .write_all(sse_ok_response().as_bytes())
                .await
                .unwrap();
        }
    });

    let executor = ModelExecutor::new(Duration::from_secs(30)).expect("executor");

    // 1. Codex OAuth route: inline audio_url, no files_api, no video_read
    drain_ok(
        &executor,
        responses_request(
            &base_url,
            MediaTransportCapabilities::default(),
            vec![Message::User {
                content: vec![ContentPart::File {
                    data: FileData::Data("UklGRg==".into()),
                    media_type: "audio/wav".into(),
                    provider_options: None,
                }],
                provider_options: None,
            }],
        ),
    )
    .await;

    // 2. Magpie route: inline_video_file -> input_file with data:video/mp4;base64,...
    drain_ok(
        &executor,
        responses_request(
            &base_url,
            MediaTransportCapabilities {
                files_api: false,
                server_video_read: false,
                inline_video_file: true,
            },
            vec![Message::User {
                content: vec![ContentPart::File {
                    data: FileData::Data("AAAAIGZ0eXA=".into()),
                    media_type: "video/mp4".into(),
                    provider_options: None,
                }],
                provider_options: None,
            }],
        ),
    )
    .await;

    server.await.unwrap();
    let bodies = captured_bodies.lock().await;
    assert_eq!(bodies[0]["input"][0]["content"][0]["type"], "input_audio");
    assert_eq!(
        bodies[0]["input"][0]["content"][0]["audio_url"],
        "data:audio/wav;base64,UklGRg=="
    );
    assert!(bodies[0].get("tools").is_none());

    assert_eq!(bodies[1]["input"][0]["content"][0]["type"], "input_file");
    assert_eq!(
        bodies[1]["input"][0]["content"][0]["file_data"],
        "data:video/mp4;base64,AAAAIGZ0eXA="
    );
    assert!(bodies[1].get("tools").is_none());
}

#[tokio::test]
async fn responses_ws_multiturn_full_fallback_and_missing_file_recovery() {
    use futures_util::{SinkExt, StreamExt};
    use maka_model::Conversation;
    use tokio_tungstenite::tungstenite::Message as WsMessage;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}/v1");

    let file_uploads = Arc::new(AtomicUsize::new(0));
    let ws_requests = Arc::new(tokio::sync::Mutex::new(Vec::<Value>::new()));
    let close_ws1 = Arc::new(tokio::sync::Notify::new());
    let srv_uploads = file_uploads.clone();
    let srv_ws = ws_requests.clone();
    let srv_close_ws1 = close_ws1.clone();

    let server = tokio::spawn(async move {
        // Sequence:
        // 1. POST /v1/files -> file-1
        // 2. WS #1 (Turn 1): receives full response.create with file-1 -> completes resp_1, closes socket
        // 3. WS #2 (Turn 2, skip > 0, old socket closed -> full fallback): receives full response.create with
        //    cached file-1 + video_read -> returns missing-file error frame
        // 4. POST /v1/files -> file-2 (re-upload after eviction)
        // 5. WS #3 (Turn 2 missing-file retry on SAME WS lane): receives full response.create without
        //    previous_response_id, with file-2 + video_read -> completes resp_2
        let mut ws_turn = 0usize;
        for _ in 0..5 {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut peek = [0u8; 32];
            let n = socket.peek(&mut peek).await.unwrap();
            let head_prefix = String::from_utf8_lossy(&peek[..n]);
            if head_prefix.starts_with("POST /v1/files ") {
                let (_head, _total, _captured) =
                    read_request_head_and_count_body(&mut socket, 64 * 1024).await;
                let count = srv_uploads.fetch_add(1, Ordering::SeqCst) + 1;
                let body = json!({"id": format!("file-{count}"), "object": "file"}).to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK
content-type: application/json
content-length: {}
connection: close

{}",
                    body.len(),
                    body
                );
                socket.write_all(resp.as_bytes()).await.unwrap();
            } else if head_prefix.starts_with("GET /v1/responses ") {
                ws_turn += 1;
                let mut ws = tokio_tungstenite::accept_async(socket).await.unwrap();
                let frame = ws.next().await.unwrap().unwrap();
                let payload: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
                srv_ws.lock().await.push(payload);
                match ws_turn {
                    1 => {
                        ws.send(WsMessage::Text(
                            json!({"type":"response.created","response":{"id":"resp_1","status":"in_progress"}})
                                .to_string()
                                .into(),
                        ))
                        .await
                        .unwrap();
                        ws.send(WsMessage::Text(
                            json!({
                                "type":"response.completed",
                                "response":{
                                    "id":"resp_1",
                                    "status":"completed",
                                    "output":[{
                                        "type":"message",
                                        "id":"msg_1",
                                        "role":"assistant",
                                        "status":"completed",
                                        "content":[{"type":"output_text","text":"saw video","annotations":[]}]
                                    }]
                                }
                            })
                            .to_string()
                            .into(),
                        ))
                        .await
                        .unwrap();
                        // Wait until caller confirms resp_1, then close idle socket so Turn 2
                        // forces full fallback after lane.prepare sets skip > 0.
                        srv_close_ws1.notified().await;
                        let _ = ws.close(None).await;
                    }
                    2 => {
                        ws.send(WsMessage::Text(
                            json!({
                                "type":"error",
                                "status":404,
                                "error":{"message":"No such File object: file-1","type":"invalid_request_error"}
                            })
                            .to_string()
                            .into(),
                        ))
                        .await
                        .unwrap();
                    }
                    3 => {
                        ws.send(WsMessage::Text(
                            json!({"type":"response.created","response":{"id":"resp_2","status":"in_progress"}})
                                .to_string()
                                .into(),
                        ))
                        .await
                        .unwrap();
                        ws.send(WsMessage::Text(
                            json!({
                                "type":"response.completed",
                                "response":{
                                    "id":"resp_2",
                                    "status":"completed",
                                    "output":[{
                                        "type":"message",
                                        "id":"msg_2",
                                        "role":"assistant",
                                        "status":"completed",
                                        "content":[{"type":"output_text","text":"recovered","annotations":[]}]
                                    }]
                                }
                            })
                            .to_string()
                            .into(),
                        ))
                        .await
                        .unwrap();
                    }
                    other => panic!("unexpected ws_turn {other}"),
                }
            } else {
                panic!("unexpected HTTP fallback or request on primary WS lane: {head_prefix}");
            }
        }
    });

    let executor = ModelExecutor::new(Duration::from_secs(30)).expect("executor");
    let conversation = Conversation::default();
    let transport = MediaTransportCapabilities {
        files_api: true,
        server_video_read: true,
        inline_video_file: false,
    };

    let video_source = Arc::new(SyntheticStream::new(16 * 1024, 0x42));
    let media_source = MediaByteSource::new(
        video_source,
        "sha256:4200000000000000000000000000000000000000000000000000000000000000".into(),
        16 * 1024,
    );
    let user_video = Message::User {
        content: vec![
            ContentPart::Text {
                text: "inspect this video".into(),
                provider_options: None,
            },
            ContentPart::File {
                data: FileData::Source(media_source),
                media_type: "video/mp4".into(),
                provider_options: None,
            },
        ],
        provider_options: None,
    };

    // Turn 1
    let req1 = responses_request(&base_url, transport, vec![user_video.clone()]);
    {
        let mut stream = executor
            .stream_in_conversation(req1, CancellationToken::new(), Some(conversation.clone()))
            .await
            .expect("turn 1 stream");
        while let Some(item) = stream.next().await {
            item.expect("turn 1 event");
        }
    }
    let assistant_reply = Message::Assistant {
        content: vec![maka_agent_facts::model::prompt::AssistantPart::Text {
            text: "saw video".into(),
            provider_options: None,
        }],
        provider_options: None,
    };
    let replay1: maka_agent_facts::model::prompt_source::Prompt =
        vec![user_video.clone(), assistant_reply.clone()].into();
    assert!(conversation.confirm(&replay1, &[], Some("resp_1")).await);
    close_ws1.notify_one();
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(file_uploads.load(Ordering::SeqCst), 1);

    // Turn 2: continuation triggers lane.prepare skip > 0, closed WS forces full fallback,
    // then missing-file error frame triggers eviction + re-upload + fresh full WS retry on same lane.
    let req2 = responses_request(
        &base_url,
        transport,
        vec![
            user_video,
            assistant_reply,
            Message::User {
                content: vec![ContentPart::Text {
                    text: "follow-up turn".into(),
                    provider_options: None,
                }],
                provider_options: None,
            },
        ],
    );
    {
        let mut stream = executor
            .stream_in_conversation(req2, CancellationToken::new(), Some(conversation.clone()))
            .await
            .expect("turn 2 stream");
        while let Some(item) = stream.next().await {
            item.expect("turn 2 event");
        }
    }

    server.await.unwrap();
    assert_eq!(file_uploads.load(Ordering::SeqCst), 2);
    let frames = ws_requests.lock().await;
    assert_eq!(frames.len(), 3);
    // Turn 2 full fallback kept cached file-1 (NOT empty "") and video_read tool.
    assert_eq!(frames[1]["input"][0]["content"][1]["file_id"], "file-1");
    assert!(
        frames[1]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["type"] == "video_read")
    );
    // Turn 2 missing-file retry stayed on WS lane, cleared previous_response_id, and sent file-2.
    assert!(frames[2].get("previous_response_id").is_none());
    assert_eq!(frames[2]["input"][0]["content"][1]["file_id"], "file-2");
    assert!(
        frames[2]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["type"] == "video_read")
    );
}

#[tokio::test]
async fn missing_file_recovery_evicts_only_failed_id_and_preserves_fresh_upload() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}/v1");

    let file_uploads = Arc::new(AtomicUsize::new(0));
    let response_bodies = Arc::new(tokio::sync::Mutex::new(Vec::<Value>::new()));
    let srv_uploads = file_uploads.clone();
    let srv_bodies = response_bodies.clone();

    let server = tokio::spawn(async move {
        // 1. POST /v1/files (video A) -> file-1
        // 2. POST /v1/responses (Turn 1: video A = file-1) -> 200 SSE
        // 3. POST /v1/files (Turn 2 fresh video B) -> file-2
        // 4. POST /v1/responses (Turn 2: file-1 + file-2) -> 404 No such File object: file-1
        // 5. POST /v1/files (re-upload ONLY video A, NOT video B!) -> file-3
        // 6. POST /v1/responses (retry: file-3 + cached file-2) -> 200 SSE
        let mut resp_count = 0usize;
        for _ in 0..6 {
            let (mut socket, _) = listener.accept().await.unwrap();
            let (head, _total, captured) =
                read_request_head_and_count_body(&mut socket, 256 * 1024).await;
            let first_line = head.lines().next().unwrap_or("");
            if first_line.starts_with("POST /v1/files ") {
                let n = srv_uploads.fetch_add(1, Ordering::SeqCst) + 1;
                let body = json!({"id": format!("file-{n}"), "object": "file"}).to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK
content-type: application/json
content-length: {}
connection: close

{}",
                    body.len(),
                    body
                );
                socket.write_all(resp.as_bytes()).await.unwrap();
            } else if first_line.starts_with("POST /v1/responses ") {
                srv_bodies
                    .lock()
                    .await
                    .push(serde_json::from_slice(&captured).unwrap());
                resp_count += 1;
                if resp_count == 2 {
                    let body = r#"{"error":{"message":"No such File object: file-1","type":"invalid_request_error"}}"#;
                    let resp = format!(
                        "HTTP/1.1 404 Not Found
content-type: application/json
content-length: {}
connection: close

{}",
                        body.len(),
                        body
                    );
                    socket.write_all(resp.as_bytes()).await.unwrap();
                } else {
                    socket
                        .write_all(sse_ok_response().as_bytes())
                        .await
                        .unwrap();
                }
            } else {
                panic!("unexpected request: {first_line}");
            }
        }
    });

    let executor = ModelExecutor::new(Duration::from_secs(30)).expect("executor");
    let transport = MediaTransportCapabilities {
        files_api: true,
        server_video_read: true,
        inline_video_file: false,
    };

    let video_a = MediaByteSource::new(
        Arc::new(SyntheticStream::new(16 * 1024, 0xA1)),
        "sha256:a100000000000000000000000000000000000000000000000000000000000000".into(),
        16 * 1024,
    );
    let video_b = MediaByteSource::new(
        Arc::new(SyntheticStream::new(24 * 1024, 0xB2)),
        "sha256:b200000000000000000000000000000000000000000000000000000000000000".into(),
        24 * 1024,
    );
    let msg_a = Message::User {
        content: vec![ContentPart::File {
            data: FileData::Source(video_a),
            media_type: "video/mp4".into(),
            provider_options: None,
        }],
        provider_options: None,
    };
    let msg_b = Message::User {
        content: vec![ContentPart::File {
            data: FileData::Source(video_b),
            media_type: "video/mp4".into(),
            provider_options: None,
        }],
        provider_options: None,
    };

    // Turn 1 caches file-1 for video A.
    drain_ok(
        &executor,
        responses_request(&base_url, transport, vec![msg_a.clone()]),
    )
    .await;
    // Turn 2 reuses file-1, freshly uploads file-2 for video B, hits 404 on file-1,
    // and must re-upload ONLY video A (-> file-3) while keeping file-2 cached.
    drain_ok(
        &executor,
        responses_request(&base_url, transport, vec![msg_a, msg_b]),
    )
    .await;

    server.await.unwrap();
    assert_eq!(
        file_uploads.load(Ordering::SeqCst),
        3,
        "freshly uploaded video B must not be evicted when only cached file-1 expires"
    );
    let bodies = response_bodies.lock().await;
    assert_eq!(bodies.len(), 3);
    assert_eq!(bodies[1]["input"][0]["content"][0]["file_id"], "file-1");
    assert_eq!(bodies[1]["input"][1]["content"][0]["file_id"], "file-2");
    assert_eq!(bodies[2]["input"][0]["content"][0]["file_id"], "file-3");
    assert_eq!(bodies[2]["input"][1]["content"][0]["file_id"], "file-2");
}

#[tokio::test]
async fn responses_http_400_downgrades_required_tool_choice_with_real_request_source_and_caches() {
    use maka_agent_ports::model::{FrozenPrompt, MaterializedPrompt, RequestSource};
    use maka_capabilities::http::UploadCleanup;

    struct CountingCleanup(Arc<AtomicUsize>);
    impl UploadCleanup for CountingCleanup {
        fn close(
            &self,
        ) -> futures_util::future::BoxFuture<'_, Result<(), maka_capabilities::http::Error>>
        {
            self.0.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(()) })
        }
    }

    struct ReopenFrozen {
        reopened: Arc<AtomicUsize>,
        closed: Arc<AtomicUsize>,
    }
    impl FrozenPrompt for ReopenFrozen {
        fn authorize(
            &self,
            _cancellation: CancellationToken,
        ) -> futures_util::future::BoxFuture<'_, Result<(), maka_agent_ports::model::Error>>
        {
            Box::pin(async { Ok(()) })
        }
        fn authorization_failure(&self) -> Option<maka_agent_ports::model::Error> {
            None
        }
        fn open(
            &self,
            _cancellation: CancellationToken,
        ) -> futures_util::future::BoxFuture<
            '_,
            Result<MaterializedPrompt, maka_agent_ports::model::Error>,
        > {
            let count = self.reopened.fetch_add(1, Ordering::SeqCst) + 1;
            let closed = self.closed.clone();
            Box::pin(async move {
                Ok(MaterializedPrompt {
                    prompt: vec![Message::User {
                        content: vec![ContentPart::text(format!("reopened-prompt-{count}"))],
                        provider_options: None,
                    }]
                    .into(),
                    cleanup: Arc::new(CountingCleanup(closed)),
                })
            })
        }
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}/v1");

    let captured_bodies = Arc::new(tokio::sync::Mutex::new(Vec::<Value>::new()));
    let srv_bodies = captured_bodies.clone();
    let server = tokio::spawn(async move {
        for idx in 0..3 {
            let (mut socket, _) = listener.accept().await.unwrap();
            let (_head, _, captured) =
                read_request_head_and_count_body(&mut socket, 256 * 1024).await;
            srv_bodies
                .lock()
                .await
                .push(serde_json::from_slice(&captured).unwrap());
            if idx == 0 {
                let body = r#"{"error":{"message":"tool_choice required is not supported","type":"invalid_request_error"}}"#;
                let resp = format!(
                    "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                socket.write_all(resp.as_bytes()).await.unwrap();
            } else {
                socket
                    .write_all(sse_ok_response().as_bytes())
                    .await
                    .unwrap();
            }
        }
    });

    let executor = ModelExecutor::new(Duration::from_secs(30)).expect("executor");
    let reopened = Arc::new(AtomicUsize::new(0));
    let closed = Arc::new(AtomicUsize::new(0));
    let tool = Arc::new(maka_agent_facts::tools::ToolDefinition {
        name: "SendUser".into(),
        description: "Send a message".into(),
        input_schema: json!({"type": "object"}),
        output_schema: None,
        freeform: None,
        provider: None,
    });

    let make_req = |text: &str| {
        let mut req = responses_request(
            &base_url,
            MediaTransportCapabilities::default(),
            vec![Message::User {
                content: vec![ContentPart::text(text)],
                provider_options: None,
            }],
        );
        req.tools = vec![tool.clone()];
        req.tool_choice = maka_model::ToolChoiceMode::Required;
        req
    };

    // Turn 1: hits HTTP 400 on tool_choice: "required", reopens real RequestSource, retries with "auto" + reopened prompt.
    let source1 = RequestSource {
        cleanup: Arc::new(CountingCleanup(closed.clone())),
        frozen: Arc::new(ReopenFrozen {
            reopened: reopened.clone(),
            closed: closed.clone(),
        }),
    };
    let req1 = make_req("initial-prompt-1");
    let binding1 = executor.binding(&req1.provider).unwrap();
    let mut stream1 = executor
        .stream_with_source(
            req1,
            CancellationToken::new(),
            None,
            binding1,
            Some(source1),
        )
        .await
        .expect("stream1 opened");
    while let Some(item) = stream1.next().await {
        item.expect("stream1 event ok");
    }

    // Turn 2: uses cached (transport, url, model, thinking_active) downgrade directly without hitting 400.
    let req2 = make_req("initial-prompt-2");
    let binding2 = executor.binding(&req2.provider).unwrap();
    let mut stream2 = executor
        .stream_with_source(req2, CancellationToken::new(), None, binding2, None)
        .await
        .expect("stream2 opened");
    while let Some(item) = stream2.next().await {
        item.expect("stream2 event ok");
    }

    server.await.unwrap();
    assert_eq!(
        reopened.load(Ordering::SeqCst),
        1,
        "HTTP 400 retry must reopen frozen RequestSource exactly once"
    );
    assert!(
        closed.load(Ordering::SeqCst) >= 2,
        "both initial and reopened upload leases must be closed"
    );
    let bodies = captured_bodies.lock().await;
    assert_eq!(bodies.len(), 3);
    assert_eq!(bodies[0]["tool_choice"], json!("required"));
    assert_eq!(
        bodies[0]["input"][0]["content"][0]["text"],
        json!("initial-prompt-1")
    );
    assert_eq!(bodies[1]["tool_choice"], json!("auto"));
    assert_eq!(
        bodies[1]["input"][0]["content"][0]["text"],
        json!("reopened-prompt-1"),
        "retry must stream the reopened prompt rather than the closed arena"
    );
    assert_eq!(bodies[2]["tool_choice"], json!("auto"));
    assert_eq!(
        bodies[2]["input"][0]["content"][0]["text"],
        json!("initial-prompt-2")
    );
}
