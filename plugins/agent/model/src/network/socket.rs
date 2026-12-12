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
    messages: Mutex<()>,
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
        socket: maka_network::Socket,
        keepalive_interval: Duration,
        keepalive_timeout: Duration,
    ) -> Self {
        let (write, read) = socket.split();
        Self {
            messages: Mutex::new(()),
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
                let _order = tokio::select! {
                    biased;
                    _ = self.cancelled.cancelled() => return Err(Error::Cancelled),
                    order = self.messages.lock() => order,
                };
                let mut lease = SendLease {
                    socket: self,
                    complete: false,
                };
                let bytes = Bytes::from(bytes);
                let mut offset = 0;
                while offset < bytes.len() {
                    let end = (offset + FRAGMENT).min(bytes.len());
                    let kind = if offset == 0 {
                        Data::Binary
                    } else {
                        Data::Continue
                    };
                    self.write(Wire::Frame(Fragment::message(
                        bytes.slice(offset..end),
                        OpCode::Data(kind),
                        false,
                    )))
                    .await?;
                    offset = end;
                }
                let kind = if bytes.is_empty() {
                    Data::Binary
                } else {
                    Data::Continue
                };
                self.write(Wire::Frame(Fragment::message(
                    Bytes::new(),
                    OpCode::Data(kind),
                    true,
                )))
                .await?;
                lease.complete = true;
                Ok(())
            }),
        }
    }
    fn send_text(&self, chunks: TextStream) -> BoxFuture<'_, Result<(), Error>> {
        Box::pin(async move {
            let _order = tokio::select! {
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
                            let kind = if first { Data::Text } else { Data::Continue };
                            self.write(Wire::Frame(Fragment::message(
                                bytes.slice(offset..end),
                                OpCode::Data(kind),
                                false,
                            )))
                            .await?;
                            first = false;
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
                    let kind = if first { Data::Text } else { Data::Continue };
                    let fin = eof && overflow.is_none();
                    let frame = pending.split().freeze();
                    self.write(Wire::Frame(Fragment::message(
                        frame,
                        OpCode::Data(kind),
                        fin,
                    )))
                    .await?;
                    first = false;
                    if fin {
                        lease.complete = true;
                        return Ok(());
                    }
                }
                if let Some(rest) = overflow {
                    let mut offset = 0;
                    while rest.len() - offset >= FRAGMENT {
                        let end = offset + FRAGMENT;
                        let kind = if first { Data::Text } else { Data::Continue };
                        self.write(Wire::Frame(Fragment::message(
                            rest.slice(offset..end),
                            OpCode::Data(kind),
                            false,
                        )))
                        .await?;
                        first = false;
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
            let kind = if first { Data::Text } else { Data::Continue };
            self.write(Wire::Frame(Fragment::message(
                Bytes::new(),
                OpCode::Data(kind),
                true,
            )))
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
        let server_listener = TcpListener::from_std(listener.into_std().unwrap()).unwrap();
        let addr = server_listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = server_listener.accept().await.unwrap();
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
            let delay = tokio::time::sleep(Duration::from_millis(200));
            tokio::pin!(delay);
            loop {
                tokio::select! {
                    () = &mut delay => {
                        ws.send(Wire::Text("delayed-reply".into())).await.unwrap();
                        break;
                    }
                    msg = ws.next() => {
                        match msg {
                            Some(Ok(Wire::Ping(payload))) => {
                                server_pings.fetch_add(1, Ordering::SeqCst);
                                ws.send(Wire::Pong(payload)).await.unwrap();
                            }
                            Some(Ok(_)) => {}
                            _ => break,
                        }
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
            Duration::from_millis(80),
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
}
