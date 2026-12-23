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

use bytes::{Bytes, BytesMut};
use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};
use futures_util::{SinkExt, StreamExt};
use maka_network::{DeflateConfig, Error, OFFER_HEADER, Policy, connect_websocket};
use reqwest::header::HeaderMap;
use std::io::Cursor;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use tokio_tungstenite::tungstenite::{
    Message,
    error::{CapacityError, Error as WsError, ProtocolError},
    handshake::derive_accept_key,
    protocol::frame::{
        Frame, FrameHeader,
        coding::{Data, OpCode},
    },
};

const TAIL: [u8; 4] = [0x00, 0x00, 0xff, 0xff];
const SERVER_ACCEPT_HEADER: &str =
    "permessage-deflate; client_no_context_takeover; server_no_context_takeover";

struct RawHandshake {
    extensions: Option<String>,
}

async fn server_handshake(
    stream: &mut TcpStream,
    response_extensions: Option<&str>,
) -> RawHandshake {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 1024];
    loop {
        let n = stream.read(&mut tmp).await.unwrap();
        assert!(n > 0, "unexpected EOF during handshake");
        buf.extend_from_slice(&tmp[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    let text = String::from_utf8(buf).unwrap();
    let mut key = None;
    let mut extensions = None;
    for line in text.split("\r\n").skip(1) {
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("sec-websocket-key") {
                key = Some(value.trim().to_string());
            } else if name.eq_ignore_ascii_case("sec-websocket-extensions") {
                extensions = Some(value.trim().to_string());
            }
        }
    }
    let accept = derive_accept_key(key.expect("missing Sec-WebSocket-Key").as_bytes());
    let mut response = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n"
    );
    if let Some(ext) = response_extensions {
        response.push_str(&format!("Sec-WebSocket-Extensions: {ext}\r\n"));
    }
    response.push_str("\r\n");
    stream.write_all(response.as_bytes()).await.unwrap();
    stream.flush().await.unwrap();
    RawHandshake { extensions }
}

async fn read_client_frame(stream: &mut TcpStream, read_buf: &mut BytesMut) -> Frame {
    loop {
        let mut cursor = Cursor::new(read_buf.as_ref());
        if let Some((header, payload_len)) = FrameHeader::parse(&mut cursor).unwrap() {
            let header_len = cursor.position() as usize;
            let payload_len = payload_len as usize;
            let total = header_len + payload_len;
            if read_buf.len() >= total {
                let _ = read_buf.split_to(header_len);
                let mut payload = read_buf.split_to(payload_len);
                let mask = header.mask.expect("client frame must be masked");
                for (idx, byte) in payload.iter_mut().enumerate() {
                    *byte ^= mask[idx % 4];
                }
                return Frame::from_payload(header, payload.freeze());
            }
        }
        let mut tmp = [0u8; 8192];
        let n = stream.read(&mut tmp).await.unwrap();
        assert!(n > 0, "unexpected EOF while reading client frame");
        read_buf.extend_from_slice(&tmp[..n]);
    }
}

async fn write_server_frame(stream: &mut TcpStream, frame: Frame) {
    let mut raw = Vec::new();
    frame.format(&mut raw).unwrap();
    stream.write_all(&raw).await.unwrap();
    stream.flush().await.unwrap();
}

fn deflate_with(compress: &mut Compress, input: &[u8], reset_after: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut scratch = [0u8; 4096];
    let mut offset = 0;
    while offset < input.len() {
        let before_in = compress.total_in();
        let before_out = compress.total_out();
        let status = compress
            .compress(&input[offset..], &mut scratch, FlushCompress::None)
            .unwrap();
        let consumed = (compress.total_in() - before_in) as usize;
        let written = (compress.total_out() - before_out) as usize;
        offset += consumed;
        out.extend_from_slice(&scratch[..written]);
        if matches!(status, Status::BufError) && consumed == 0 && written == 0 {
            break;
        }
    }
    loop {
        let before_out = compress.total_out();
        let status = compress
            .compress(&[], &mut scratch, FlushCompress::Sync)
            .unwrap();
        let written = (compress.total_out() - before_out) as usize;
        out.extend_from_slice(&scratch[..written]);
        if matches!(status, Status::Ok) && written < scratch.len()
            || matches!(status, Status::BufError) && written == 0
        {
            break;
        }
    }
    assert!(out.ends_with(&TAIL), "missing RFC 7692 trailer");
    out.truncate(out.len() - TAIL.len());
    if reset_after {
        compress.reset();
    }
    out
}

fn inflate_with(decompress: &mut Decompress, input: &[u8], reset_after: bool) -> Vec<u8> {
    let mut combined = Vec::with_capacity(input.len() + TAIL.len());
    combined.extend_from_slice(input);
    combined.extend_from_slice(&TAIL);

    let mut out = Vec::new();
    let mut scratch = [0u8; 8192];
    let mut offset = 0;
    loop {
        let before_in = decompress.total_in();
        let before_out = decompress.total_out();
        let status = decompress
            .decompress(&combined[offset..], &mut scratch, FlushDecompress::Sync)
            .unwrap();
        let consumed = (decompress.total_in() - before_in) as usize;
        let written = (decompress.total_out() - before_out) as usize;
        offset += consumed;
        out.extend_from_slice(&scratch[..written]);
        if matches!(status, Status::StreamEnd)
            || (offset == combined.len() && written < scratch.len())
            || (consumed == 0 && written == 0)
        {
            break;
        }
    }
    assert_eq!(offset, combined.len());
    if reset_after {
        decompress.reset(false);
    }
    out
}

fn large_responses_json(turn: usize) -> String {
    let mut items = Vec::with_capacity(180);
    for idx in 0..180 {
        items.push(format!(
            r#"{{"type":"message","id":"msg_{turn}_{idx}","role":"assistant","status":"completed","content":[{{"type":"output_text","text":"Applying RFC 7692 permessage-deflate to Responses WebSocket frames keeps initial large context payloads compact while preserving streaming semantics for turn {turn} step {idx}."}}]}}"#
        ));
    }
    format!(
        r#"{{"type":"response.create","model":"gpt-5.4","store":false,"previous_response_id":"resp_{turn}","input":[{}]}}"#,
        items.join(",")
    )
}

#[tokio::test]
async fn permessage_deflate_negotiates_and_compresses_large_json_both_ways() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let expected_request = large_responses_json(1);
    let expected_reply = large_responses_json(2);
    let server_expected_request = expected_request.clone();
    let server_reply = expected_reply.clone();

    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let handshake = server_handshake(&mut stream, Some(SERVER_ACCEPT_HEADER)).await;
        assert_eq!(handshake.extensions.as_deref(), Some(OFFER_HEADER));

        let mut read_buf = BytesMut::new();
        // 1. Small message must not be compressed (avoids negative compression).
        let small = read_client_frame(&mut stream, &mut read_buf).await;
        assert!(!small.header().rsv1, "small frame should stay uncompressed");
        assert_eq!(small.into_text().unwrap().as_str(), r#"{"type":"ping"}"#);

        // 2. Large JSON message must arrive compressed with high ratio.
        let large = read_client_frame(&mut stream, &mut read_buf).await;
        assert!(large.header().rsv1, "large frame must set RSV1");
        assert!(large.header().is_final);
        let wire_in_len = large.payload().len();
        let mut decompressor = Decompress::new_with_window_bits(false, 15);
        let decoded = inflate_with(&mut decompressor, large.payload(), true);
        assert_eq!(decoded, server_expected_request.as_bytes());
        assert!(
            wire_in_len * 6 < server_expected_request.len(),
            "expected >=6x outbound compression, raw={}, wire={}",
            server_expected_request.len(),
            wire_in_len
        );

        // 3. Server sends a compressed large JSON reply back.
        let mut compressor = Compress::new_with_window_bits(Compression::default(), false, 15);
        let compressed_reply = deflate_with(&mut compressor, server_reply.as_bytes(), true);
        assert!(compressed_reply.len() * 6 < server_reply.len());
        let mut reply_frame = Frame::message(compressed_reply, OpCode::Data(Data::Text), true);
        reply_frame.header_mut().rsv1 = true;
        write_server_frame(&mut stream, reply_frame).await;

        (wire_in_len, server_expected_request.len())
    });

    let policy = Policy::default();
    let mut socket = connect_websocket(
        &policy,
        policy.client_builder(),
        &format!("http://{addr}/responses"),
        HeaderMap::new(),
        1024 * 1024,
    )
    .await
    .unwrap();
    assert_eq!(
        socket.deflate_config(),
        Some(DeflateConfig {
            client_no_context_takeover: true,
            server_no_context_takeover: true,
            client_max_window_bits: 15,
            server_max_window_bits: 15,
        })
    );

    socket
        .send(Message::Text(r#"{"type":"ping"}"#.into()))
        .await
        .unwrap();
    socket
        .send(Message::Text(expected_request.into()))
        .await
        .unwrap();
    let reply = socket.next().await.unwrap().unwrap().into_text().unwrap();
    assert_eq!(reply.as_str(), expected_reply);

    let (wire_len, raw_len) = server.await.unwrap();
    assert!(wire_len * 6 < raw_len);
}

#[tokio::test]
async fn downgrades_gracefully_when_server_omits_permessage_deflate_and_rejects_rsv1() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let payload = large_responses_json(3);
    let server_payload = payload.clone();

    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let handshake = server_handshake(&mut stream, None).await;
        assert_eq!(handshake.extensions.as_deref(), Some(OFFER_HEADER));

        let mut read_buf = BytesMut::new();
        let frame = read_client_frame(&mut stream, &mut read_buf).await;
        assert!(!frame.header().rsv1, "unnegotiated socket must clear RSV1");
        assert_eq!(frame.payload(), server_payload.as_bytes());

        write_server_frame(
            &mut stream,
            Frame::message(server_payload, OpCode::Data(Data::Text), true),
        )
        .await;

        // Sending RSV1=1 on an unnegotiated socket must fail protocol checks.
        let mut illegal =
            Frame::message(Bytes::from_static(b"oops"), OpCode::Data(Data::Text), true);
        illegal.header_mut().rsv1 = true;
        write_server_frame(&mut stream, illegal).await;
    });

    let policy = Policy::default();
    let mut socket = connect_websocket(
        &policy,
        policy.client_builder(),
        &format!("http://{addr}/responses"),
        HeaderMap::new(),
        1024 * 1024,
    )
    .await
    .unwrap();
    assert_eq!(socket.deflate_config(), None);

    socket
        .send(Message::Text(payload.clone().into()))
        .await
        .unwrap();
    let echoed = socket.next().await.unwrap().unwrap().into_text().unwrap();
    assert_eq!(echoed.as_str(), payload);

    let err = socket.next().await.unwrap().unwrap_err();
    assert!(matches!(
        err,
        WsError::Protocol(ProtocolError::NonZeroReservedBits)
    ));
    server.await.unwrap();
}

#[tokio::test]
async fn decompresses_fragmented_frames_with_interleaved_ping_and_rejects_bad_frames() {
    // 1. Valid fragmented compressed message with an interleaved Ping control frame.
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let payload = large_responses_json(4);
        let server_payload = payload.clone();

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let _ = server_handshake(&mut stream, Some(SERVER_ACCEPT_HEADER)).await;
            let mut compressor = Compress::new_with_window_bits(Compression::default(), false, 15);
            let compressed = deflate_with(&mut compressor, server_payload.as_bytes(), true);
            assert!(compressed.len() > 30);
            let split1 = compressed.len() / 3;
            let split2 = (compressed.len() * 2) / 3;

            let mut f1 = Frame::message(
                Bytes::copy_from_slice(&compressed[..split1]),
                OpCode::Data(Data::Text),
                false,
            );
            f1.header_mut().rsv1 = true;
            write_server_frame(&mut stream, f1).await;

            // Interleave a Ping mid-message; it must not corrupt message reassembly.
            write_server_frame(&mut stream, Frame::ping(Bytes::from_static(b"hb"))).await;

            let f2 = Frame::message(
                Bytes::copy_from_slice(&compressed[split1..split2]),
                OpCode::Data(Data::Continue),
                false,
            );
            write_server_frame(&mut stream, f2).await;

            let f3 = Frame::message(
                Bytes::copy_from_slice(&compressed[split2..]),
                OpCode::Data(Data::Continue),
                true,
            );
            write_server_frame(&mut stream, f3).await;

            let mut read_buf = BytesMut::new();
            let pong = read_client_frame(&mut stream, &mut read_buf).await;
            assert_eq!(pong.payload(), &b"hb"[..]);
        });

        let policy = Policy::default();
        let mut socket = connect_websocket(
            &policy,
            policy.client_builder(),
            &format!("http://{addr}/ws"),
            HeaderMap::new(),
            1024 * 1024,
        )
        .await
        .unwrap();

        let ping = socket.next().await.unwrap().unwrap();
        assert!(matches!(ping, Message::Ping(ref data) if data == &b"hb"[..]));
        socket.flush().await.unwrap();
        let message = socket.next().await.unwrap().unwrap().into_text().unwrap();
        assert_eq!(message.as_str(), payload);
        server.await.unwrap();
    }

    // 2. Continuation frame with RSV1=1 must be rejected.
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let _ = server_handshake(&mut stream, Some(SERVER_ACCEPT_HEADER)).await;
            let mut compressor = Compress::new_with_window_bits(Compression::default(), false, 15);
            let compressed = deflate_with(&mut compressor, b"hello fragmented deflate world", true);
            let mid = compressed.len() / 2;

            let mut f1 = Frame::message(
                Bytes::copy_from_slice(&compressed[..mid]),
                OpCode::Data(Data::Text),
                false,
            );
            f1.header_mut().rsv1 = true;
            write_server_frame(&mut stream, f1).await;

            let mut f2 = Frame::message(
                Bytes::copy_from_slice(&compressed[mid..]),
                OpCode::Data(Data::Continue),
                true,
            );
            f2.header_mut().rsv1 = true;
            write_server_frame(&mut stream, f2).await;
        });

        let policy = Policy::default();
        let mut socket = connect_websocket(
            &policy,
            policy.client_builder(),
            &format!("http://{addr}/ws"),
            HeaderMap::new(),
            1024 * 1024,
        )
        .await
        .unwrap();
        let err = socket.next().await.unwrap().unwrap_err();
        assert!(matches!(
            err,
            WsError::Protocol(ProtocolError::NonZeroReservedBits)
        ));
        server.await.unwrap();
    }

    // 3. Malformed compressed bytes must be rejected.
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let _ = server_handshake(&mut stream, Some(SERVER_ACCEPT_HEADER)).await;
            let mut bad = Frame::message(
                Bytes::from_static(&[0xff, 0xff, 0xff, 0x00]),
                OpCode::Data(Data::Text),
                true,
            );
            bad.header_mut().rsv1 = true;
            write_server_frame(&mut stream, bad).await;
        });

        let policy = Policy::default();
        let mut socket = connect_websocket(
            &policy,
            policy.client_builder(),
            &format!("http://{addr}/ws"),
            HeaderMap::new(),
            1024 * 1024,
        )
        .await
        .unwrap();
        let err = socket.next().await.unwrap().unwrap_err();
        assert!(matches!(
            err,
            WsError::Io(ref io) if io.kind() == std::io::ErrorKind::InvalidData
        ));
        server.await.unwrap();
    }

    // 4. Zip bomb exceeding max decompressed size must be rejected immediately.
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let _ = server_handshake(&mut stream, Some(SERVER_ACCEPT_HEADER)).await;
            let mut compressor = Compress::new_with_window_bits(Compression::best(), false, 15);
            let bomb_plain = vec![b'A'; 1024 * 1024];
            let bomb_wire = deflate_with(&mut compressor, &bomb_plain, true);
            assert!(
                bomb_wire.len() < 2048,
                "zip bomb wire frame should fit well below limit, len={}",
                bomb_wire.len()
            );
            let mut frame = Frame::message(bomb_wire, OpCode::Data(Data::Text), true);
            frame.header_mut().rsv1 = true;
            write_server_frame(&mut stream, frame).await;
        });

        let policy = Policy::default();
        let mut socket = connect_websocket(
            &policy,
            policy.client_builder(),
            &format!("http://{addr}/ws"),
            HeaderMap::new(),
            4096,
        )
        .await
        .unwrap();
        let err = socket.next().await.unwrap().unwrap_err();
        assert!(matches!(
            err,
            WsError::Capacity(CapacityError::MessageTooLong { max_size: 4096, .. })
        ));
        server.await.unwrap();
    }

    // 5. Unknown extension in 101 response must fail upgrade.
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let _ = server_handshake(&mut stream, Some("bogus-ext")).await;
        });

        let policy = Policy::default();
        let err = connect_websocket(
            &policy,
            policy.client_builder(),
            &format!("http://{addr}/ws"),
            HeaderMap::new(),
            4096,
        )
        .await
        .err()
        .expect("unknown extension must be rejected");
        assert!(matches!(err, Error::InvalidUpgrade));
        server.await.unwrap();
    }
}

#[tokio::test]
async fn no_context_takeover_and_context_takeover_with_custom_window_bits() {
    // Part A: no_context_takeover across multiple messages.
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let messages: Vec<String> = (1..=5).map(large_responses_json).collect();
        let server_messages = messages.clone();

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let _ = server_handshake(&mut stream, Some(SERVER_ACCEPT_HEADER)).await;
            let mut read_buf = BytesMut::new();
            for expected in &server_messages {
                let frame = read_client_frame(&mut stream, &mut read_buf).await;
                assert!(frame.header().rsv1);
                // Fresh decompressor per message proves client dropped LZ77 context.
                let mut fresh_inflate = Decompress::new_with_window_bits(false, 15);
                let decoded = inflate_with(&mut fresh_inflate, frame.payload(), true);
                assert_eq!(decoded, expected.as_bytes());

                let mut fresh_deflate =
                    Compress::new_with_window_bits(Compression::default(), false, 15);
                let wire = deflate_with(&mut fresh_deflate, expected.as_bytes(), true);
                let mut reply = Frame::message(wire, OpCode::Data(Data::Text), true);
                reply.header_mut().rsv1 = true;
                write_server_frame(&mut stream, reply).await;
            }
        });

        let policy = Policy::default();
        let mut socket = connect_websocket(
            &policy,
            policy.client_builder(),
            &format!("http://{addr}/ws"),
            HeaderMap::new(),
            1024 * 1024,
        )
        .await
        .unwrap();

        for expected in &messages {
            socket
                .send(Message::Text(expected.clone().into()))
                .await
                .unwrap();
            let reply = socket.next().await.unwrap().unwrap().into_text().unwrap();
            assert_eq!(reply.as_str(), expected);
        }
        server.await.unwrap();
    }

    // Part B: server insists on context takeover with server_max_window_bits=12.
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let shared = "context-takeover-window-12-dictionary-seed-".repeat(80);
        let server_messages: Vec<String> = (0..4)
            .map(|i| format!(r#"{{"turn":{i},"payload":"{shared}"}}"#))
            .collect();
        let expected_messages = server_messages.clone();

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let _ = server_handshake(
                &mut stream,
                Some("permessage-deflate; server_max_window_bits=12"),
            )
            .await;
            let mut read_buf = BytesMut::new();
            let mut persistent_inflate = Decompress::new_with_window_bits(false, 15);
            let mut persistent_deflate =
                Compress::new_with_window_bits(Compression::default(), false, 12);

            let mut wire_sizes = Vec::new();
            for msg in &server_messages {
                let client_frame = read_client_frame(&mut stream, &mut read_buf).await;
                assert!(client_frame.header().rsv1);
                let decoded = inflate_with(&mut persistent_inflate, client_frame.payload(), false);
                assert_eq!(decoded, msg.as_bytes());

                let wire = deflate_with(&mut persistent_deflate, msg.as_bytes(), false);
                wire_sizes.push(wire.len());
                let mut reply = Frame::message(wire, OpCode::Data(Data::Text), true);
                reply.header_mut().rsv1 = true;
                write_server_frame(&mut stream, reply).await;
            }
            assert!(
                wire_sizes[1] < wire_sizes[0],
                "context takeover should shrink subsequent messages: {wire_sizes:?}"
            );
        });

        let policy = Policy::default();
        let mut socket = connect_websocket(
            &policy,
            policy.client_builder(),
            &format!("http://{addr}/ws"),
            HeaderMap::new(),
            1024 * 1024,
        )
        .await
        .unwrap();
        assert_eq!(
            socket.deflate_config(),
            Some(DeflateConfig {
                client_no_context_takeover: false,
                server_no_context_takeover: false,
                client_max_window_bits: 15,
                server_max_window_bits: 12,
            })
        );

        for expected in &expected_messages {
            socket
                .send(Message::Text(expected.clone().into()))
                .await
                .unwrap();
            let reply = socket.next().await.unwrap().unwrap().into_text().unwrap();
            assert_eq!(reply.as_str(), expected);
        }
        server.await.unwrap();
    }
}
#[tokio::test]
async fn rejects_zero_byte_rsv1_empty_extension_header_and_negotiates_case_insensitive_window_bits()
{
    // 1. 0-byte RSV1=1 compressed payload must be rejected as InvalidData.
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let _ = server_handshake(&mut stream, Some(SERVER_ACCEPT_HEADER)).await;
            let mut empty_compressed = Frame::message(Bytes::new(), OpCode::Data(Data::Text), true);
            empty_compressed.header_mut().rsv1 = true;
            write_server_frame(&mut stream, empty_compressed).await;
        });

        let policy = Policy::default();
        let mut socket = connect_websocket(
            &policy,
            policy.client_builder(),
            &format!("http://{addr}/ws"),
            HeaderMap::new(),
            1024 * 1024,
        )
        .await
        .unwrap();
        let err = socket.next().await.unwrap().unwrap_err();
        assert!(matches!(
            err,
            WsError::Io(ref io) if io.kind() == std::io::ErrorKind::InvalidData
        ));
        server.await.unwrap();
    }

    // 2. Empty Sec-WebSocket-Extensions header in 101 response must fail upgrade.
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let _ = server_handshake(&mut stream, Some("   ")).await;
        });

        let policy = Policy::default();
        let err = connect_websocket(
            &policy,
            policy.client_builder(),
            &format!("http://{addr}/ws"),
            HeaderMap::new(),
            4096,
        )
        .await
        .err()
        .expect("empty extension header must be rejected");
        assert!(matches!(err, Error::InvalidUpgrade));
        server.await.unwrap();
    }

    // 3. Case-insensitive negotiation with explicit client_max_window_bits=11.
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let payload = large_responses_json(9);
        let server_payload = payload.clone();

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let handshake = server_handshake(
                &mut stream,
                Some(
                    "PerMessage-Deflate; Client_No_Context_Takeover; Server_No_Context_Takeover; Client_Max_Window_Bits=11",
                ),
            )
            .await;
            assert_eq!(handshake.extensions.as_deref(), Some(OFFER_HEADER));

            let mut read_buf = BytesMut::new();
            let client_frame = read_client_frame(&mut stream, &mut read_buf).await;
            assert!(client_frame.header().rsv1);
            let mut inflate = Decompress::new_with_window_bits(false, 11);
            let decoded = inflate_with(&mut inflate, client_frame.payload(), true);
            assert_eq!(decoded, server_payload.as_bytes());
        });

        let policy = Policy::default();
        let mut socket = connect_websocket(
            &policy,
            policy.client_builder(),
            &format!("http://{addr}/ws"),
            HeaderMap::new(),
            1024 * 1024,
        )
        .await
        .unwrap();
        assert_eq!(
            socket.deflate_config(),
            Some(DeflateConfig {
                client_no_context_takeover: true,
                server_no_context_takeover: true,
                client_max_window_bits: 11,
                server_max_window_bits: 15,
            })
        );
        socket.send(Message::Text(payload.into())).await.unwrap();
        server.await.unwrap();
    }
}

#[tokio::test]
async fn forbids_writes_after_peer_close_and_does_not_duplicate_close_frame() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let _ = server_handshake(&mut stream, Some(SERVER_ACCEPT_HEADER)).await;
        write_server_frame(
            &mut stream,
            Frame::close(Some(tokio_tungstenite::tungstenite::protocol::CloseFrame {
                code: tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Normal,
                reason: "bye".into(),
            })),
        )
        .await;

        let mut read_buf = BytesMut::new();
        let close_reply = read_client_frame(&mut stream, &mut read_buf).await;
        assert_eq!(
            close_reply.header().opcode,
            OpCode::Control(
                tokio_tungstenite::tungstenite::protocol::frame::coding::Control::Close
            )
        );
        // After the single close echo, client must not send a second close frame.
        let mut extra = [0u8; 64];
        let n = stream.read(&mut extra).await.unwrap();
        assert_eq!(n, 0, "expected EOF with no duplicate close frame");
    });

    let policy = Policy::default();
    let mut socket = connect_websocket(
        &policy,
        policy.client_builder(),
        &format!("http://{addr}/ws"),
        HeaderMap::new(),
        1024 * 1024,
    )
    .await
    .unwrap();

    let msg = socket.next().await.unwrap().unwrap();
    assert!(matches!(msg, Message::Close(_)));

    let err = socket
        .send(Message::Text("after-close".into()))
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        WsError::Protocol(ProtocolError::SendAfterClosing)
    ));
    let err = socket.send(Message::Close(None)).await.unwrap_err();
    assert!(matches!(
        err,
        WsError::Protocol(ProtocolError::SendAfterClosing)
    ));

    socket.close().await.unwrap();
    drop(socket);
    server.await.unwrap();
}

#[tokio::test]
async fn auto_flushes_multiple_pongs_from_poll_next_without_manual_flush() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let _ = server_handshake(&mut stream, Some(SERVER_ACCEPT_HEADER)).await;
        write_server_frame(&mut stream, Frame::ping(Bytes::from_static(b"p1"))).await;
        write_server_frame(&mut stream, Frame::ping(Bytes::from_static(b"p2"))).await;

        let mut read_buf = BytesMut::new();
        let pong1 = read_client_frame(&mut stream, &mut read_buf).await;
        let pong2 = read_client_frame(&mut stream, &mut read_buf).await;
        assert_eq!(pong1.payload(), &b"p1"[..]);
        assert_eq!(pong2.payload(), &b"p2"[..]);

        write_server_frame(
            &mut stream,
            Frame::message(
                Bytes::from_static(b"after-pongs"),
                OpCode::Data(Data::Text),
                true,
            ),
        )
        .await;
    });

    let policy = Policy::default();
    let mut socket = connect_websocket(
        &policy,
        policy.client_builder(),
        &format!("http://{addr}/ws"),
        HeaderMap::new(),
        1024 * 1024,
    )
    .await
    .unwrap();

    // Only call next() — never manually call flush() — and still receive the
    // text frame that the server sends only after observing both pongs in order.
    let mut got_pings = Vec::new();
    let text = loop {
        match socket.next().await.unwrap().unwrap() {
            Message::Ping(data) => got_pings.push(data),
            Message::Text(text) => break text,
            other => panic!("unexpected message: {other:?}"),
        }
    };
    assert_eq!(
        got_pings,
        vec![Bytes::from_static(b"p1"), Bytes::from_static(b"p2")]
    );
    assert_eq!(text.as_str(), "after-pongs");
    server.await.unwrap();
}
