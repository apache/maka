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

//! Bounded outgoing WebSocket messages with cancellation-safe connection retirement.
use super::websocket_failure;
use bytes::BytesMut;
use futures_util::{SinkExt, StreamExt, future::BoxFuture};
use maka_agent_facts::model::error::{ProviderFailure, ProviderFailureReason};
use maka_agent_ports::model::{Error, Frame, Socket, TextStream};
use maka_capabilities::http::Bytes;
use std::time::Duration;
use tokio::sync::{Mutex, MutexGuard};
use tokio_tungstenite::tungstenite::{
    Error as WireError, Message as Wire,
    protocol::frame::{
        Frame as Fragment,
        coding::{Data, OpCode},
    },
};
use tokio_util::sync::CancellationToken;

const FRAGMENT: usize = 16 * 1024;
const DEFLATE_TRAILER_LEN: usize = 4;
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(30);
const KEEPALIVE_TIMEOUT: Duration = Duration::from_secs(15);

type Writer = futures_util::stream::SplitSink<maka_network::Socket, Wire>;
type Reader = futures_util::stream::SplitStream<maka_network::Socket>;

enum Keepalive {
    Idle,
    AwaitingPong,
}

enum RecvStep {
    Incoming(Result<Option<Wire>, WireError>),
    KeepaliveTick,
}

fn keepalive_timeout_error() -> Error {
    Error::Provider(ProviderFailure::new(
        ProviderFailureReason::Network,
        "model WebSocket keepalive ping timed out",
        false,
        None,
    ))
}

struct Read {
    socket: Reader,
    // A send may service control frames while the producer waits. If the peer
    // sends application data early, retain one message for the normal reader.
    pending: Option<Result<Option<Wire>, WireError>>,
}
pub(super) struct Connection {
    messages: Mutex<Option<maka_network::DeflateCompressor>>,
    write: Mutex<Option<Writer>>,
    read: Mutex<Option<Read>>,
    cancelled: CancellationToken,
    keepalive_interval: Duration,
    keepalive_timeout: Duration,
}
impl Connection {
    pub(super) fn new(socket: maka_network::Socket) -> Self {
        Self::with_keepalive(socket, KEEPALIVE_INTERVAL, KEEPALIVE_TIMEOUT)
    }
    fn with_keepalive(
        mut socket: maka_network::Socket,
        keepalive_interval: Duration,
        keepalive_timeout: Duration,
    ) -> Self {
        let compressor = socket
            .take_outbound_deflate()
            .filter(maka_network::DeflateCompressor::can_compress);
        let (write, read) = socket.split();
        Self {
            messages: Mutex::new(compressor),
            write: Mutex::new(Some(write)),
            read: Mutex::new(Some(Read {
                socket: read,
                pending: None,
            })),
            cancelled: CancellationToken::new(),
            keepalive_interval,
            keepalive_timeout,
        }
    }
    async fn write_data_frame(
        &self,
        initial: Data,
        payload: Bytes,
        first: &mut bool,
        compressed: bool,
        fin: bool,
    ) -> Result<(), Error> {
        let opcode = if *first { initial } else { Data::Continue };
        let mut frame = Fragment::message(payload, OpCode::Data(opcode), fin);
        if *first && compressed {
            frame.header_mut().rsv1 = true;
        }
        *first = false;
        self.write(Wire::Frame(frame)).await
    }
    fn retire(&self) {
        self.cancelled.cancel();
        // SendLease is dropped after its per-fragment I/O guards. A concurrent
        // reader observes cancellation and drops its own half before returning.
        if let Ok(mut write) = self.write.try_lock() {
            write.take();
        }
        if let Ok(mut read) = self.read.try_lock() {
            read.take();
        }
    }
    async fn write(&self, frame: Wire) -> Result<(), Error> {
        let mut state = StateLease::new(self.write.lock().await, &self.cancelled);
        let Some(write) = state.as_mut() else {
            return Err(Error::Cancelled);
        };
        let result = tokio::select! {
            biased;
            _ = self.cancelled.cancelled() => Err(Error::Cancelled),
            result = write.send(frame) => result.map_err(|cause| websocket_failure("send", cause)),
        };
        if result.is_err() {
            state.take();
        }
        result
    }
    async fn flush_control(&self) -> Result<(), Error> {
        let mut state = StateLease::new(self.write.lock().await, &self.cancelled);
        let Some(write) = state.as_mut() else {
            return Err(Error::Cancelled);
        };
        let result = tokio::select! {
            biased;
            _ = self.cancelled.cancelled() => Err(Error::Cancelled),
            result = write.flush() => result.map_err(|cause| websocket_failure("pong", cause)),
        };
        if result.is_err() {
            state.take();
        }
        result
    }
    async fn next_text(&self, chunks: &mut TextStream) -> Result<Option<Bytes>, Error> {
        loop {
            // Service ping/pong even when Responses has not started reading its
            // reply yet. Never steal an application message from that reader.
            if let Ok(mut state) = self
                .read
                .try_lock()
                .map(|state| StateLease::new(state, &self.cancelled))
                && let Some(read) = state.as_mut()
                && read.pending.is_none()
            {
                let incoming = tokio::select! {
                    biased;
                    _ = self.cancelled.cancelled() => { state.take(); return Err(Error::Cancelled); },
                    incoming = read.socket.next() => incoming,
                    chunk = chunks.next() => return chunk.transpose(),
                };
                match incoming {
                    Some(Ok(Wire::Ping(_))) => {
                        drop(state);
                        self.flush_control().await?;
                        continue;
                    }
                    Some(Ok(Wire::Pong(_))) => continue,
                    Some(Err(error)) => return Err(websocket_failure("send", error)),
                    None | Some(Ok(Wire::Close(_))) => {
                        return Err(Error::Provider(ProviderFailure::new(
                            ProviderFailureReason::Network,
                            "model WebSocket closed during text upload",
                            false,
                            None,
                        )));
                    }
                    incoming => read.pending = Some(incoming.transpose()),
                }
            }
            return tokio::select! {
                biased;
                _ = self.cancelled.cancelled() => Err(Error::Cancelled),
                chunk = chunks.next() => chunk.transpose(),
            };
        }
    }
}
/// When retirement races an active reader/control writer, its final guard
/// releases the buffered half before that operation's future can complete.
struct StateLease<'a, T> {
    state: MutexGuard<'a, Option<T>>,
    cancelled: &'a CancellationToken,
}
impl<'a, T> StateLease<'a, T> {
    fn new(state: MutexGuard<'a, Option<T>>, cancelled: &'a CancellationToken) -> Self {
        Self { state, cancelled }
    }
}
impl<T> std::ops::Deref for StateLease<'_, T> {
    type Target = Option<T>;
    fn deref(&self) -> &Self::Target {
        &self.state
    }
}
impl<T> std::ops::DerefMut for StateLease<'_, T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.state
    }
}
impl<T> Drop for StateLease<'_, T> {
    fn drop(&mut self) {
        if self.cancelled.is_cancelled() {
            self.state.take();
        }
    }
}
/// A cancelled or failed partial message makes the entire connection unusable.
/// No detached producer task or serialized input survives this lease.
struct SendLease<'a> {
    socket: &'a Connection,
    complete: bool,
}
impl Drop for SendLease<'_> {
    fn drop(&mut self) {
        if !self.complete {
            self.socket.retire();
        }
    }
}
impl Socket for Connection {
    fn send(&self, frame: Frame) -> BoxFuture<'_, Result<(), Error>> {
        match frame {
            Frame::Text(text) => self.send_text(Box::pin(futures_util::stream::once(async move {
                Ok(Bytes::from(text))
            }))),
            Frame::Binary(bytes) => Box::pin(async move {
                let mut compressor = tokio::select! {
                    biased;
                    _ = self.cancelled.cancelled() => return Err(Error::Cancelled),
                    order = self.messages.lock() => order,
                };
                let mut lease = SendLease {
                    socket: self,
                    complete: false,
                };
                let bytes = Bytes::from(bytes);
                let mut first = true;
                if bytes.len() >= maka_network::MIN_COMPRESS_BYTES
                    && let Some(deflate) = compressor.as_mut()
                {
                    let mut compressed = BytesMut::new();
                    let mut offset = 0;
                    while offset < bytes.len() {
                        let end = (offset + FRAGMENT).min(bytes.len());
                        deflate
                            .push(&bytes[offset..end], &mut compressed)
                            .map_err(|cause| websocket_failure("send", cause))?;
                        while compressed.len() >= FRAGMENT + DEFLATE_TRAILER_LEN {
                            let chunk = compressed.split_to(FRAGMENT).freeze();
                            self.write_data_frame(Data::Binary, chunk, &mut first, true, false)
                                .await?;
                        }
                        offset = end;
                    }
                    deflate
                        .finish(&mut compressed)
                        .map_err(|cause| websocket_failure("send", cause))?;
                    while compressed.len() > FRAGMENT {
                        let chunk = compressed.split_to(FRAGMENT).freeze();
                        self.write_data_frame(Data::Binary, chunk, &mut first, true, false)
                            .await?;
                    }
                    self.write_data_frame(
                        Data::Binary,
                        compressed.freeze(),
                        &mut first,
                        true,
                        true,
                    )
                    .await?;
                    lease.complete = true;
                    return Ok(());
                }
                let mut offset = 0;
                while offset < bytes.len() {
                    let end = (offset + FRAGMENT).min(bytes.len());
                    let fin = end == bytes.len();
                    self.write_data_frame(
                        Data::Binary,
                        bytes.slice(offset..end),
                        &mut first,
                        false,
                        fin,
                    )
                    .await?;
                    offset = end;
                }
                if first {
                    self.write_data_frame(Data::Binary, Bytes::new(), &mut first, false, true)
                        .await?;
                }
                lease.complete = true;
                Ok(())
            }),
        }
    }
    fn send_text(&self, chunks: TextStream) -> BoxFuture<'_, Result<(), Error>> {
        Box::pin(async move {
            let mut compressor = tokio::select! {
                biased;
                _ = self.cancelled.cancelled() => return Err(Error::Cancelled),
                order = self.messages.lock() => order,
            };
            let mut lease = SendLease {
                socket: self,
                complete: false,
            };
            let mut chunks = chunks;
            let mut first = true;

            if let Some(deflate) = compressor.as_mut() {
                let mut prefix = BytesMut::new();
                let mut eof = false;
                while prefix.len() < maka_network::MIN_COMPRESS_BYTES {
                    let Some(bytes) = self.next_text(&mut chunks).await? else {
                        eof = true;
                        break;
                    };
                    if !bytes.is_empty() {
                        prefix.extend_from_slice(&bytes);
                    }
                }
                if eof && prefix.len() < maka_network::MIN_COMPRESS_BYTES {
                    self.write_data_frame(Data::Text, prefix.freeze(), &mut first, false, true)
                        .await?;
                    lease.complete = true;
                    return Ok(());
                }

                let mut compressed = BytesMut::new();
                let mut push_compressed = |input: &[u8], out: &mut BytesMut| -> Result<(), Error> {
                    deflate
                        .push(input, out)
                        .map_err(|cause| websocket_failure("send", cause))
                };
                let mut offset = 0;
                while offset < prefix.len() {
                    let end = (offset + FRAGMENT).min(prefix.len());
                    push_compressed(&prefix[offset..end], &mut compressed)?;
                    while compressed.len() >= FRAGMENT + DEFLATE_TRAILER_LEN {
                        let chunk = compressed.split_to(FRAGMENT).freeze();
                        self.write_data_frame(Data::Text, chunk, &mut first, true, false)
                            .await?;
                    }
                    offset = end;
                }
                drop(prefix);

                if !eof {
                    while let Some(bytes) = self.next_text(&mut chunks).await? {
                        if bytes.is_empty() {
                            continue;
                        }
                        let mut offset = 0;
                        while offset < bytes.len() {
                            let end = (offset + FRAGMENT).min(bytes.len());
                            push_compressed(&bytes[offset..end], &mut compressed)?;
                            while compressed.len() >= FRAGMENT + DEFLATE_TRAILER_LEN {
                                let chunk = compressed.split_to(FRAGMENT).freeze();
                                self.write_data_frame(Data::Text, chunk, &mut first, true, false)
                                    .await?;
                            }
                            offset = end;
                        }
                    }
                }

                deflate
                    .finish(&mut compressed)
                    .map_err(|cause| websocket_failure("send", cause))?;
                while compressed.len() > FRAGMENT {
                    let chunk = compressed.split_to(FRAGMENT).freeze();
                    self.write_data_frame(Data::Text, chunk, &mut first, true, false)
                        .await?;
                }
                self.write_data_frame(Data::Text, compressed.freeze(), &mut first, true, true)
                    .await?;
                lease.complete = true;
                return Ok(());
            }

            let mut pending = BytesMut::new();
            let mut eof = false;
            loop {
                if pending.is_empty() {
                    let Some(bytes) = self.next_text(&mut chunks).await? else {
                        break;
                    };
                    if bytes.is_empty() {
                        continue;
                    }
                    if bytes.len() >= FRAGMENT {
                        let mut offset = 0;
                        while bytes.len() - offset >= FRAGMENT {
                            let end = offset + FRAGMENT;
                            self.write_data_frame(
                                Data::Text,
                                bytes.slice(offset..end),
                                &mut first,
                                false,
                                false,
                            )
                            .await?;
                            offset = end;
                        }
                        if offset < bytes.len() {
                            pending.extend_from_slice(&bytes[offset..]);
                        }
                    } else {
                        pending.extend_from_slice(&bytes);
                    }
                }
                // Coalesce immediately-ready small chunks (e.g. JSON delimiters) up to
                // FRAGMENT without waiting on a slow producer.
                let mut overflow: Option<Bytes> = None;
                while !pending.is_empty() && pending.len() < FRAGMENT {
                    if self.cancelled.is_cancelled() {
                        return Err(Error::Cancelled);
                    }
                    let ready = futures_util::future::poll_fn(|cx| {
                        std::task::Poll::Ready(chunks.as_mut().poll_next(cx))
                    })
                    .await;
                    match ready {
                        std::task::Poll::Pending => break,
                        std::task::Poll::Ready(None) => {
                            eof = true;
                            break;
                        }
                        std::task::Poll::Ready(Some(Err(cause))) => return Err(cause),
                        std::task::Poll::Ready(Some(Ok(next))) => {
                            if next.is_empty() {
                                continue;
                            }
                            let space = FRAGMENT - pending.len();
                            if next.len() <= space {
                                pending.extend_from_slice(&next);
                            } else {
                                pending.extend_from_slice(&next[..space]);
                                overflow = Some(next.slice(space..));
                                break;
                            }
                        }
                    }
                }
                if !pending.is_empty() {
                    let fin = eof && overflow.is_none();
                    let frame = pending.split().freeze();
                    self.write_data_frame(Data::Text, frame, &mut first, false, fin)
                        .await?;
                    if fin {
                        lease.complete = true;
                        return Ok(());
                    }
                }
                if let Some(rest) = overflow {
                    let mut offset = 0;
                    while rest.len() - offset >= FRAGMENT {
                        let end = offset + FRAGMENT;
                        self.write_data_frame(
                            Data::Text,
                            rest.slice(offset..end),
                            &mut first,
                            false,
                            false,
                        )
                        .await?;
                        offset = end;
                    }
                    if offset < rest.len() {
                        pending.extend_from_slice(&rest[offset..]);
                    }
                }
                if eof {
                    break;
                }
            }
            // Empty stream or trailing full-size frame: terminate with an empty FIN frame.
            self.write_data_frame(Data::Text, Bytes::new(), &mut first, false, true)
                .await?;
            lease.complete = true;
            Ok(())
        })
    }
    fn receive(&self) -> BoxFuture<'_, Result<Option<Frame>, Error>> {
        Box::pin(async move {
            let mut state = StateLease::new(self.read.lock().await, &self.cancelled);
            if self.cancelled.is_cancelled() {
                return Err(Error::Cancelled);
            }
            let mut keepalive = Keepalive::Idle;
            let timer = tokio::time::sleep(self.keepalive_interval);
            tokio::pin!(timer);
            loop {
                let step = {
                    let Some(read) = state.as_mut() else {
                        return Ok(None);
                    };
                    if let Some(incoming) = read.pending.take() {
                        RecvStep::Incoming(incoming)
                    } else {
                        tokio::select! {
                            biased;
                            _ = self.cancelled.cancelled() => {
                                state.take();
                                return Err(Error::Cancelled);
                            }
                            incoming = read.socket.next() => RecvStep::Incoming(incoming.transpose()),
                            () = &mut timer => RecvStep::KeepaliveTick,
                        }
                    }
                };
                let incoming = match step {
                    RecvStep::Incoming(incoming) => incoming,
                    RecvStep::KeepaliveTick => match keepalive {
                        Keepalive::Idle => {
                            match tokio::time::timeout(
                                self.keepalive_timeout,
                                self.write(Wire::Ping(Bytes::new())),
                            )
                            .await
                            {
                                Ok(Ok(())) => {
                                    keepalive = Keepalive::AwaitingPong;
                                    timer.as_mut().reset(
                                        tokio::time::Instant::now() + self.keepalive_timeout,
                                    );
                                    continue;
                                }
                                Ok(Err(error)) => {
                                    if !matches!(error, Error::Cancelled) {
                                        state.take();
                                        drop(state);
                                        self.retire();
                                    }
                                    return Err(error);
                                }
                                Err(_) => {
                                    state.take();
                                    drop(state);
                                    self.retire();
                                    return Err(keepalive_timeout_error());
                                }
                            }
                        }
                        Keepalive::AwaitingPong => {
                            state.take();
                            drop(state);
                            self.retire();
                            return Err(keepalive_timeout_error());
                        }
                    },
                };
                match incoming {
                    Ok(Some(Wire::Text(text))) => return Ok(Some(Frame::Text(text.to_string()))),
                    Ok(Some(Wire::Binary(bytes))) => {
                        return Ok(Some(Frame::Binary(bytes.to_vec())));
                    }
                    Ok(Some(Wire::Ping(_))) => {
                        match tokio::time::timeout(self.keepalive_timeout, self.flush_control())
                            .await
                        {
                            Ok(Ok(())) => {}
                            Ok(Err(error)) => {
                                if !matches!(error, Error::Cancelled) {
                                    state.take();
                                    drop(state);
                                    self.retire();
                                }
                                return Err(error);
                            }
                            Err(_) => {
                                state.take();
                                drop(state);
                                self.retire();
                                return Err(keepalive_timeout_error());
                            }
                        }
                        keepalive = Keepalive::Idle;
                        timer
                            .as_mut()
                            .reset(tokio::time::Instant::now() + self.keepalive_interval);
                    }
                    Ok(Some(Wire::Pong(_))) => {
                        keepalive = Keepalive::Idle;
                        timer
                            .as_mut()
                            .reset(tokio::time::Instant::now() + self.keepalive_interval);
                    }
                    Ok(Some(Wire::Close(close))) => {
                        let interrupted = close.as_ref().is_none_or(|close| {
                            matches!(u16::from(close.code), 1000 | 1001 | 1009 | 1011..=1014)
                        });
                        let detail = close.map_or_else(
                            || "without a close status".into(),
                            |close| {
                                format!("with code {}: {}", u16::from(close.code), close.reason)
                            },
                        );
                        let message = format!("model WebSocket closed {detail}");
                        if !interrupted {
                            return Err(Error::Adapter(message));
                        }
                        return Err(Error::Provider(ProviderFailure::new(
                            ProviderFailureReason::StreamTruncated,
                            message,
                            false,
                            None,
                        )));
                    }
                    Ok(None) => return Ok(None),
                    Err(cause) => return Err(websocket_failure("receive", cause)),
                    Ok(Some(_)) => {
                        return Err(Error::Adapter(
                            "model WebSocket returned an unsupported frame".into(),
                        ));
                    }
                }
            }
        })
    }
    fn close(&self) -> BoxFuture<'_, Result<(), Error>> {
        self.retire();
        Box::pin(async move {
            // Active source ownership lasts for the entire data-message lease,
            // including waits between fragments. Settlement waits for it too.
            let _messages = self.messages.lock().await;
            self.write.lock().await.take();
            self.read.lock().await.take();
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::HeaderMap;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn keepalive_ping_detects_silent_peer_and_retires_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let _ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            // Hold the upgraded socket open without reading or replying to Ping frames.
            tokio::time::sleep(Duration::from_secs(5)).await;
        });

        let policy = maka_network::Policy::default();
        let socket = maka_network::connect_websocket(
            &policy,
            policy.client_builder(),
            &format!("http://{addr}/ws"),
            HeaderMap::new(),
            usize::MAX,
        )
        .await
        .unwrap();
        let conn = Connection::with_keepalive(
            socket,
            Duration::from_millis(40),
            Duration::from_millis(60),
        );

        let started = tokio::time::Instant::now();
        let Err(err) = conn.receive().await else {
            panic!("silent peer must time out");
        };
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "keepalive should fail promptly, elapsed={:?}",
            started.elapsed()
        );
        assert!(matches!(
            err,
            Error::Provider(ref failure)
                if failure.reason() == ProviderFailureReason::Network
                    && failure.message().contains("keepalive ping timed out")
        ));
        assert!(matches!(conn.receive().await, Err(Error::Cancelled)));
        server.abort();
    }

    #[tokio::test]
    async fn keepalive_pong_keeps_slow_stream_alive_until_next_text_frame() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let pings = Arc::new(AtomicUsize::new(0));
        let server_pings = pings.clone();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            while let Some(Ok(msg)) = ws.next().await {
                if let Wire::Ping(payload) = msg {
                    ws.send(Wire::Pong(payload)).await.unwrap();
                    if server_pings.fetch_add(1, Ordering::SeqCst) + 1 >= 2 {
                        ws.send(Wire::Text("delayed-reply".into())).await.unwrap();
                        break;
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        });

        let policy = maka_network::Policy::default();
        let socket = maka_network::connect_websocket(
            &policy,
            policy.client_builder(),
            &format!("http://{addr}/ws"),
            HeaderMap::new(),
            usize::MAX,
        )
        .await
        .unwrap();
        let conn = Connection::with_keepalive(
            socket,
            Duration::from_millis(40),
            Duration::from_millis(500),
        );
        let frame = conn
            .receive()
            .await
            .expect("pong must keep connection alive")
            .expect("delayed text frame");
        assert!(matches!(frame, Frame::Text(text) if text == "delayed-reply"));
        assert!(
            pings.load(Ordering::SeqCst) >= 2,
            "expected active client pings during slow stream, got {}",
            pings.load(Ordering::SeqCst)
        );
        server.await.unwrap();
    }
    const TEST_TAIL: [u8; 4] = [0x00, 0x00, 0xff, 0xff];

    async fn raw_server_handshake(
        stream: &mut tokio::net::TcpStream,
        response_extensions: Option<&str>,
    ) -> Option<String> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio_tungstenite::tungstenite::handshake::derive_accept_key;

        let mut buf = Vec::new();
        let mut tmp = [0u8; 1024];
        loop {
            let n = stream.read(&mut tmp).await.unwrap();
            assert!(n > 0);
            buf.extend_from_slice(&tmp[..n]);
            if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        let text = String::from_utf8(buf).unwrap();
        let mut key = None;
        let mut offered = None;
        for line in text.split("\r\n").skip(1) {
            if let Some((name, value)) = line.split_once(':') {
                if name.eq_ignore_ascii_case("sec-websocket-key") {
                    key = Some(value.trim().to_string());
                } else if name.eq_ignore_ascii_case("sec-websocket-extensions") {
                    offered = Some(value.trim().to_string());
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
        offered
    }

    async fn read_raw_client_message(
        stream: &mut tokio::net::TcpStream,
        read_buf: &mut BytesMut,
    ) -> Vec<Fragment> {
        use std::io::Cursor;
        use tokio::io::AsyncReadExt;
        use tokio_tungstenite::tungstenite::protocol::frame::FrameHeader;

        let mut frames = Vec::new();
        loop {
            let frame = loop {
                let mut cursor = Cursor::new(read_buf.as_ref());
                if let Some((header, payload_len)) = FrameHeader::parse(&mut cursor).unwrap() {
                    let header_len = cursor.position() as usize;
                    let payload_len = payload_len as usize;
                    if read_buf.len() >= header_len + payload_len {
                        let _ = read_buf.split_to(header_len);
                        let mut payload = read_buf.split_to(payload_len);
                        let mask = header.mask.expect("client frame must be masked");
                        for (idx, byte) in payload.iter_mut().enumerate() {
                            *byte ^= mask[idx % 4];
                        }
                        break Fragment::from_payload(header, payload.freeze());
                    }
                }
                let mut tmp = [0u8; 8192];
                let n = stream.read(&mut tmp).await.unwrap();
                assert!(n > 0);
                read_buf.extend_from_slice(&tmp[..n]);
            };
            let is_final = frame.header().is_final;
            frames.push(frame);
            if is_final {
                return frames;
            }
        }
    }

    fn test_inflate_fresh(compressed: &[u8]) -> Vec<u8> {
        use flate2::{Decompress, FlushDecompress, Status};

        let mut combined = Vec::with_capacity(compressed.len() + TEST_TAIL.len());
        combined.extend_from_slice(compressed);
        combined.extend_from_slice(&TEST_TAIL);
        let mut inflate = Decompress::new_with_window_bits(false, 15);
        let mut out = Vec::new();
        let mut scratch = [0u8; 8192];
        let mut offset = 0;
        loop {
            let before_in = inflate.total_in();
            let before_out = inflate.total_out();
            let status = inflate
                .decompress(&combined[offset..], &mut scratch, FlushDecompress::Sync)
                .unwrap();
            let consumed = (inflate.total_in() - before_in) as usize;
            let written = (inflate.total_out() - before_out) as usize;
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
        out
    }

    fn test_deflate_fresh(input: &[u8]) -> Vec<u8> {
        use flate2::{Compress, Compression, FlushCompress, Status};

        let mut deflate = Compress::new_with_window_bits(Compression::default(), false, 15);
        let mut out = Vec::new();
        let mut scratch = [0u8; 4096];
        let mut offset = 0;
        while offset < input.len() {
            let before_in = deflate.total_in();
            let before_out = deflate.total_out();
            let status = deflate
                .compress(&input[offset..], &mut scratch, FlushCompress::None)
                .unwrap();
            let consumed = (deflate.total_in() - before_in) as usize;
            let written = (deflate.total_out() - before_out) as usize;
            offset += consumed;
            out.extend_from_slice(&scratch[..written]);
            if matches!(status, Status::BufError) && consumed == 0 && written == 0 {
                break;
            }
        }
        loop {
            let before_out = deflate.total_out();
            let status = deflate
                .compress(&[], &mut scratch, FlushCompress::Sync)
                .unwrap();
            let written = (deflate.total_out() - before_out) as usize;
            out.extend_from_slice(&scratch[..written]);
            if matches!(status, Status::Ok) && written < scratch.len()
                || matches!(status, Status::BufError) && written == 0
            {
                break;
            }
        }
        assert!(out.ends_with(&TEST_TAIL));
        out.truncate(out.len() - TEST_TAIL.len());
        out
    }

    #[tokio::test]
    async fn connection_streams_compressed_fragments_skips_small_and_resets_context() {
        use tokio::io::AsyncWriteExt;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let large_json = format!(
            r#"{{"type":"response.create","model":"gpt-5.4","input":[{}]}}"#,
            (0..220)
                .map(|i| format!(
                    r#"{{"role":"user","content":"Streaming RFC 7692 permessage-deflate context entry {i} with repeated structured JSON schema fields and tool metadata."}}"#
                ))
                .collect::<Vec<_>>()
                .join(",")
        );

        // Pseudo-random ASCII JSON that compresses to > 16 KiB so outbound
        // streaming must emit multiple continuation frames with RSV1 only on frame 0.
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut high_entropy = String::with_capacity(48 * 1024);
        high_entropy.push_str(r#"{"type":"response.create","blob":""#);
        for _ in 0..42_000 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let ch = b'a' + (state % 26) as u8;
            high_entropy.push(ch as char);
        }
        high_entropy.push_str(r#""}"#);

        let expected_large = large_json.clone();
        let expected_multi = high_entropy.clone();

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let offered = raw_server_handshake(
                &mut stream,
                Some("permessage-deflate; client_no_context_takeover; server_no_context_takeover"),
            )
            .await;
            assert_eq!(offered.as_deref(), Some(maka_network::OFFER_HEADER));
            let mut read_buf = BytesMut::new();

            // 1. Small message (< MIN_COMPRESS_BYTES) stays uncompressed.
            let small_frames = read_raw_client_message(&mut stream, &mut read_buf).await;
            assert_eq!(small_frames.len(), 1);
            assert!(!small_frames[0].header().rsv1);
            assert_eq!(small_frames[0].payload(), br#"{"type":"small"}"#);

            // 2. Large structured JSON compresses >= 6x and inflates cleanly with fresh context.
            let large_frames = read_raw_client_message(&mut stream, &mut read_buf).await;
            assert!(large_frames[0].header().rsv1);
            for cont in &large_frames[1..] {
                assert!(!cont.header().rsv1, "continuation frames must clear RSV1");
                assert_eq!(cont.header().opcode, OpCode::Data(Data::Continue));
            }
            let wire_bytes: Vec<u8> = large_frames
                .iter()
                .flat_map(|f| f.payload().iter().copied())
                .collect();
            assert!(
                wire_bytes.len() * 6 < expected_large.len(),
                "expected >=6x compression for large JSON, raw={}, wire={}",
                expected_large.len(),
                wire_bytes.len()
            );
            assert_eq!(test_inflate_fresh(&wire_bytes), expected_large.as_bytes());

            // 3. Multi-fragment compressed outbound message: RSV1=1 only on frame 0.
            let multi_frames = read_raw_client_message(&mut stream, &mut read_buf).await;
            assert!(
                multi_frames.len() >= 2,
                "expected multiple compressed fragments, got {}",
                multi_frames.len()
            );
            assert_eq!(multi_frames[0].header().opcode, OpCode::Data(Data::Text));
            assert!(multi_frames[0].header().rsv1);
            assert!(!multi_frames[0].header().is_final);
            for cont in &multi_frames[1..multi_frames.len() - 1] {
                assert_eq!(cont.header().opcode, OpCode::Data(Data::Continue));
                assert!(!cont.header().rsv1);
                assert!(!cont.header().is_final);
            }
            let last = multi_frames.last().unwrap();
            assert_eq!(last.header().opcode, OpCode::Data(Data::Continue));
            assert!(!last.header().rsv1);
            assert!(last.header().is_final);
            let multi_wire: Vec<u8> = multi_frames
                .iter()
                .flat_map(|f| f.payload().iter().copied())
                .collect();
            assert_eq!(test_inflate_fresh(&multi_wire), expected_multi.as_bytes());

            // 4. Send compressed fragmented JSON reply back to client.
            let reply_wire = test_deflate_fresh(expected_large.as_bytes());
            let mid = reply_wire.len() / 2;
            let mut f1 = Fragment::message(
                Bytes::copy_from_slice(&reply_wire[..mid]),
                OpCode::Data(Data::Text),
                false,
            );
            f1.header_mut().rsv1 = true;
            let f2 = Fragment::message(
                Bytes::copy_from_slice(&reply_wire[mid..]),
                OpCode::Data(Data::Continue),
                true,
            );
            let mut raw = Vec::new();
            f1.format(&mut raw).unwrap();
            f2.format(&mut raw).unwrap();
            stream.write_all(&raw).await.unwrap();
            stream.flush().await.unwrap();
        });

        let policy = maka_network::Policy::default();
        let socket = maka_network::connect_websocket(
            &policy,
            policy.client_builder(),
            &format!("http://{addr}/responses"),
            HeaderMap::new(),
            1024 * 1024,
        )
        .await
        .unwrap();
        let conn = Connection::new(socket);

        conn.send_text(Box::pin(futures_util::stream::iter([
            Ok(Bytes::from_static(br#"{"type""#)),
            Ok(Bytes::from_static(br#":"small"}"#)),
        ])))
        .await
        .unwrap();

        let large_chunks: Vec<Result<Bytes, Error>> = large_json
            .as_bytes()
            .chunks(1024)
            .map(|c| Ok(Bytes::copy_from_slice(c)))
            .collect();
        conn.send_text(Box::pin(futures_util::stream::iter(large_chunks)))
            .await
            .unwrap();

        let multi_chunks: Vec<Result<Bytes, Error>> = high_entropy
            .as_bytes()
            .chunks(4096)
            .map(|c| Ok(Bytes::copy_from_slice(c)))
            .collect();
        conn.send_text(Box::pin(futures_util::stream::iter(multi_chunks)))
            .await
            .unwrap();

        let reply = conn.receive().await.unwrap().unwrap();
        assert!(matches!(reply, Frame::Text(text) if text == large_json));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn connection_rejects_oversized_zip_bomb_as_non_transient_error() {
        use tokio::io::AsyncWriteExt;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let _ = raw_server_handshake(
                &mut stream,
                Some("permessage-deflate; client_no_context_takeover; server_no_context_takeover"),
            )
            .await;
            let bomb = test_deflate_fresh(&vec![b'Z'; 512 * 1024]);
            let mut frame = Fragment::message(bomb, OpCode::Data(Data::Text), true);
            frame.header_mut().rsv1 = true;
            let mut raw = Vec::new();
            frame.format(&mut raw).unwrap();
            stream.write_all(&raw).await.unwrap();
            stream.flush().await.unwrap();
        });

        let policy = maka_network::Policy::default();
        let socket = maka_network::connect_websocket(
            &policy,
            policy.client_builder(),
            &format!("http://{addr}/responses"),
            HeaderMap::new(),
            4096,
        )
        .await
        .unwrap();
        let conn = Connection::new(socket);
        let Err(err) = conn.receive().await else {
            panic!("zip bomb must be rejected");
        };
        assert!(
            matches!(err, Error::Adapter(ref msg) if msg.contains("receive failed")),
            "expected non-transient adapter error for zip bomb, got {err:?}"
        );
        server.await.unwrap();
    }
}
