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

//! Host-owned model I/O shared by built-in and JavaScript adapters.
use futures_util::future::BoxFuture;
use maka_agent_facts::model::error::ProviderFailure;
use maka_agent_facts::model::error::ProviderFailureReason;
use maka_agent_ports::model::Connect;
use maka_agent_ports::model::Error;
use maka_agent_ports::model::Socket;
use maka_agent_ports::model::Transport;
use maka_capabilities::http;
use std::{
    collections::{HashMap, hash_map::RandomState},
    hash::BuildHasher,
    sync::{Arc, Mutex},
};
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;

/// The pool owns connections; this handle admits I/O only while its call lives.
pub(super) struct Call {
    pub transport: Arc<Network>,
    pub events: Option<Arc<dyn maka_agent_ports::model::Events>>,
    pub cancellation: CancellationToken,
    pub source: Option<maka_agent_ports::model::RequestSource>,
    pub authorize: Option<crate::SendAuthorization>,
}

impl Call {
    pub(super) async fn authorize_send(&self, stop: &CancellationToken) -> Result<(), Error> {
        if let Some(source) = &self.source {
            source.frozen.authorize(stop.clone()).await?;
        }
        if let Some(check) = &self.authorize {
            tokio::select! {
                biased;
                _ = stop.cancelled() => return Err(Error::Cancelled),
                result = check() => result?,
            }
        }
        Ok(())
    }
}
impl Transport for Call {
    fn identity(&self) -> u64 {
        self.transport.identity()
    }
    fn request(
        &self,
        request: http::Request,
        cancellation: CancellationToken,
    ) -> BoxFuture<'_, Result<http::Response, Error>> {
        Box::pin(async move {
            let stop = self.cancellation.child_token();
            let pending = self
                .transport
                .request_http(request, stop.clone(), Some(self));
            tokio::pin!(pending);
            let response = tokio::select! {
                biased;
                _ = self.cancellation.cancelled() => {
                    stop.cancel();
                    pending.as_mut().await?
                },
                _ = cancellation.cancelled() => {
                    stop.cancel();
                    pending.as_mut().await?
                },
                response = &mut pending => response?,
            };
            if stop.is_cancelled() {
                response.body.cancel();
                response
                    .body
                    .close()
                    .await
                    .map_err(|_| cleanup_unconfirmed())?;
                return Err(Error::Cancelled);
            }
            if let Some(events) = &self.events {
                events.progress()
            }
            Ok(http::Response {
                head: response.head,
                body: Arc::new(CallBody {
                    body: response.body,
                    events: self.events.clone(),
                    cancellation: self.cancellation.clone(),
                    request_cancellation: cancellation,
                }),
            })
        })
    }
    fn connect(&self, request: Connect) -> BoxFuture<'_, Result<Arc<dyn Socket>, Error>> {
        Box::pin(async move {
            if let Some(source) = &self.source {
                source.frozen.authorize(self.cancellation.clone()).await?;
            }
            let socket = tokio::select! {
                biased;
                _ = self.cancellation.cancelled() => return Err(Error::Cancelled),
                socket = self.transport.connect(request) => socket?,
            };
            if let Some(events) = &self.events {
                events.progress()
            }
            // Accepted sockets belong to the adapter session and may outlive
            // this request. Each new call supplies its own cancellation context.
            Ok(socket)
        })
    }
    fn send_text(
        &self,
        socket: Arc<dyn Socket>,
        chunks: maka_agent_ports::model::TextStream,
    ) -> BoxFuture<'_, Result<(), Error>> {
        Box::pin(async move {
            self.authorize_send(&self.cancellation).await?;
            if self.cancellation.is_cancelled() {
                return Err(Error::Cancelled);
            }
            self.transport.send_text(socket, chunks).await
        })
    }
}
struct CallBody {
    body: Arc<dyn http::Body>,
    events: Option<Arc<dyn maka_agent_ports::model::Events>>,
    cancellation: CancellationToken,
    request_cancellation: CancellationToken,
}
impl http::Body for CallBody {
    fn next(&self) -> BoxFuture<'_, Result<Option<Vec<u8>>, http::Error>> {
        Box::pin(async move {
            let result = tokio::select! {
                biased;
                _ = self.cancellation.cancelled() => {
                    self.body.cancel();
                    self.body.close().await?;
                    return Err(http::Error::Denied);
                },
                _ = self.request_cancellation.cancelled() => {
                    self.body.cancel();
                    self.body.close().await?;
                    return Err(http::Error::Denied);
                },
                result = self.body.next() => result?,
            };
            if let Some(events) = &self.events {
                events.progress()
            }
            Ok(result)
        })
    }
    fn cancel(&self) {
        self.body.cancel();
    }
    fn close(&self) -> BoxFuture<'_, Result<(), http::Error>> {
        self.body.close()
    }
}

#[derive(Default)]
pub(super) struct Pool {
    routes: Mutex<HashMap<maka_network::Policy, Arc<Network>>>,
    identity: RandomState,
}
impl Pool {
    pub fn get(&self, policy: &maka_network::Policy) -> Result<Arc<Network>, Error> {
        let mut routes = self.routes.lock().unwrap();
        if let Some(network) = routes.get(policy) {
            return Ok(network.clone());
        }
        let network = Arc::new(Network {
            policy: policy.clone(),
            tls: maka_network::TlsConfigCache::default(),
            identity: self.identity.hash_one(policy),
        });
        // Settings edits cannot accumulate an unbounded pool of obsolete clients.
        if routes.len() >= 16 {
            routes.clear();
        }
        routes.insert(policy.clone(), network.clone());
        Ok(network)
    }
}
pub(super) struct Network {
    tls: maka_network::TlsConfigCache,
    policy: maka_network::Policy,
    identity: u64,
}
fn headers(values: Vec<(String, String)>) -> Result<reqwest::header::HeaderMap, Error> {
    let mut headers = reqwest::header::HeaderMap::new();
    for (name, value) in values {
        let name = name
            .parse::<reqwest::header::HeaderName>()
            .map_err(|_| Error::Adapter("invalid model HTTP header".into()))?;
        let bytes = value
            .chars()
            .map(u8::try_from)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| Error::Adapter("invalid model HTTP header".into()))?;
        let value = reqwest::header::HeaderValue::from_bytes(&bytes)
            .map_err(|_| Error::Adapter("invalid model HTTP header".into()))?;
        headers
            .try_append(name, value)
            .map_err(|_| Error::Adapter("model HTTP headers cannot be represented".into()))?;
    }
    Ok(headers)
}
impl Transport for Network {
    fn send_text(
        &self,
        socket: Arc<dyn Socket>,
        chunks: maka_agent_ports::model::TextStream,
    ) -> BoxFuture<'_, Result<(), Error>> {
        Box::pin(async move { socket.send_text(chunks).await })
    }
    fn identity(&self) -> u64 {
        self.identity
    }
    fn request(
        &self,
        request: http::Request,
        cancellation: CancellationToken,
    ) -> BoxFuture<'_, Result<http::Response, Error>> {
        Box::pin(self.request_http(request, cancellation, None))
    }
    fn connect(&self, request: Connect) -> BoxFuture<'_, Result<Arc<dyn Socket>, Error>> {
        Box::pin(async move {
            let mut url = reqwest::Url::parse(&request.url)
                .map_err(|_| Error::Adapter("invalid model WebSocket URL".into()))?;
            let scheme = match url.scheme() {
                "ws" | "http" => "http",
                "wss" | "https" => "https",
                _ => return Err(Error::Adapter("invalid model WebSocket scheme".into())),
            };
            url.set_scheme(scheme)
                .map_err(|_| Error::Adapter("invalid model WebSocket scheme".into()))?;
            let request_headers = headers(request.headers)?;
            const MAX_WEBSOCKET_MESSAGE_BYTES: usize = 64 * 1024 * 1024;
            let socket = maka_network::connect_websocket(
                &self.policy,
                self.policy.client_builder(),
                url.as_str(),
                request_headers,
                MAX_WEBSOCKET_MESSAGE_BYTES,
            )
            .await
            .map_err(|error| match error {
                maka_network::Error::UpgradeRejected(status) => Error::Http {
                    status,
                    message: Some("WebSocket upgrade rejected".into()),
                },
                maka_network::Error::InvalidUpgrade => {
                    Error::Adapter("invalid WebSocket upgrade response".into())
                }
                maka_network::Error::Transport(error) => failure(error),
                other => Error::Adapter(format!("model WebSocket connection failed: {other}")),
            })?;
            Ok(Arc::new(Connection::new(socket)) as Arc<dyn Socket>)
        })
    }
}
struct UploadLease {
    connections: maka_network::ConnectionTasks,
    stop: CancellationToken,
    receipt: AsyncMutex<http::upload::Receipt>,
}
impl UploadLease {
    async fn finish(&self) -> Result<(), http::Error> {
        self.stop.cancel();
        // Joining this request's connection drivers drops their upload wrappers;
        // the original receipt also waits for all retained source byte slices.
        self.connections.close().await;
        let mut receipt = self.receipt.lock().await;
        receipt.source_released().await?;
        receipt.finish().await.map(|_| ())
    }
}
impl Drop for UploadLease {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}
fn cleanup_unconfirmed() -> Error {
    Error::CleanupUnconfirmed
}
struct Body {
    response: AsyncMutex<Option<reqwest::Response>>,
    cancelled: CancellationToken,
    upload: UploadLease,
}
impl Drop for Body {
    fn drop(&mut self) {
        self.cancelled.cancel();
    }
}
fn response_error(error: reqwest::Error) -> http::Error {
    match failure(error) {
        Error::Provider(failure) => http::Error::Failed(failure.message().to_owned()),
        _ => http::Error::Invalid("invalid model HTTP stream".into()),
    }
}
impl http::Body for Body {
    fn next(&self) -> BoxFuture<'_, Result<Option<Vec<u8>>, http::Error>> {
        Box::pin(async move {
            let mut response = self.response.lock().await;
            let Some(body) = response.as_mut() else {
                self.upload.finish().await?;
                return Ok(None);
            };
            let result = {
                let chunk = body.chunk();
                tokio::pin!(chunk);
                let mut receipt = self.upload.receipt.lock().await;
                let close_source = receipt.needs_source_close();
                tokio::select! {
                    biased;
                    _ = self.cancelled.cancelled() => Err(http::Error::Denied),
                    result = &mut chunk => result.map_err(response_error),
                    released = receipt.source_released(), if close_source => {
                        released?;
                        receipt.close_source().await?;
                        tokio::select! {
                            biased;
                            _ = self.cancelled.cancelled() => Err(http::Error::Denied),
                            result = &mut chunk => result.map_err(response_error),
                        }
                    }
                }
            };
            match result {
                Ok(Some(bytes)) => Ok(Some(bytes.to_vec())),
                result => {
                    response.take();
                    self.upload.finish().await?;
                    result.map(|_| None)
                }
            }
        })
    }
    fn cancel(&self) {
        self.cancelled.cancel();
        self.upload.stop.cancel();
    }
    fn close(&self) -> BoxFuture<'_, Result<(), http::Error>> {
        self.cancel();
        Box::pin(async move {
            self.response.lock().await.take();
            self.upload.finish().await
        })
    }
}
mod http_request;
mod socket;
use socket::Connection;
fn websocket_failure(operation: &str, cause: tokio_tungstenite::tungstenite::Error) -> Error {
    use tokio_tungstenite::tungstenite::{Error as WsError, error::ProtocolError};
    let transient = match &cause {
        WsError::ConnectionClosed
        | WsError::AlreadyClosed
        | WsError::Protocol(ProtocolError::ResetWithoutClosingHandshake) => true,
        WsError::Io(cause) => transport_cause(cause).0,
        _ => false,
    };
    let message = format!("model WebSocket {operation} failed: {cause}");
    if transient {
        Error::Provider(ProviderFailure::new(
            ProviderFailureReason::Network,
            message,
            false,
            None,
        ))
    } else {
        Error::Adapter(message)
    }
}

fn transient_io(kind: std::io::ErrorKind) -> bool {
    use std::io::ErrorKind;
    matches!(
        kind,
        ErrorKind::ConnectionRefused
            | ErrorKind::UnexpectedEof
            | ErrorKind::ConnectionReset
            | ErrorKind::ConnectionAborted
            | ErrorKind::NotConnected
            | ErrorKind::BrokenPipe
            | ErrorKind::TimedOut
            | ErrorKind::HostUnreachable
            | ErrorKind::NetworkUnreachable
            | ErrorKind::NetworkDown
    )
}

fn transient_h2(error: &h2::Error) -> bool {
    if let Some(io) = error.get_io() {
        return transient_io(io.kind());
    }
    error.is_remote()
        && matches!(
            error.reason(),
            Some(
                h2::Reason::NO_ERROR
                    | h2::Reason::INTERNAL_ERROR
                    | h2::Reason::REFUSED_STREAM
                    | h2::Reason::CANCEL
                    | h2::Reason::ENHANCE_YOUR_CALM
            )
        )
}

fn transport_cause(mut error: &(dyn std::error::Error + 'static)) -> (bool, String) {
    let mut transient = false;
    let mut hyper_timeout = None;
    loop {
        if let Some(hyper_error) = error.downcast_ref::<hyper::Error>() {
            transient |= hyper_error.is_closed()
                || hyper_error.is_incomplete_message()
                || hyper_error.is_timeout();
            // hyper timeout variants (e.g. KeepAliveTimedOut) wrap a generic
            // TimedOut leaf ("operation timed out"); keep the specific cause.
            if hyper_error.is_timeout() {
                hyper_timeout = Some(match std::error::Error::source(hyper_error) {
                    Some(cause) => format!("{hyper_error}: {cause}"),
                    None => hyper_error.to_string(),
                });
            }
        }
        // h2::Error does not implement Error::source(), so inspect its inner I/O
        // and peer reset/GOAWAY causes directly before the chain terminates.
        if let Some(h2_error) = error.downcast_ref::<h2::Error>() {
            transient |= transient_h2(h2_error);
            if let Some(inner) = h2_error.get_io().and_then(std::io::Error::get_ref) {
                error = inner;
                continue;
            }
        }
        let next = if let Some(io) = error.downcast_ref::<std::io::Error>() {
            transient |= transient_io(io.kind());
            // io::Error::source() can skip the wrapped error itself.
            io.get_ref()
                .map(|inner| inner as &(dyn std::error::Error + 'static))
                .or_else(|| error.source())
        } else {
            error.source()
        };
        match next {
            Some(next) => error = next,
            None => {
                return (
                    transient,
                    hyper_timeout.unwrap_or_else(|| error.to_string()),
                );
            }
        }
    }
}

fn transient_connect_proxy(detail: &str) -> bool {
    // hyper-util's TunnelError and SocksError are crate-private, and SocksError
    // does not implement Error::source() for its inner connect/io causes. Match
    // their transient variants only when reqwest::Error::is_connect() proved
    // the failure happened during connection setup.
    // Note: hyper-util collapses all non-200/407 HTTP CONNECT replies (including
    // 403/400/malformed responses) into "unsuccessful", and SOCKS4 collapses
    // upstream failures and rejections into code 91; accepting bounded retries
    // for those matches existing ConnectionRefused/DNS handling.
    matches!(
        detail,
        "tunnel error: unexpected end of file"
            | "tunnel error: unsuccessful"
            | "SOCKS error: failed to create underlying connection"
            | "SOCKS error: io error during SOCKS handshake"
            | "SOCKS error: general server failure"
            | "SOCKS error: network unreachable"
            | "SOCKS error: host unreachable"
            | "SOCKS error: connection refused"
            | "SOCKS error: ttl expired"
            | "SOCKS error: server failed to execute command"
    )
}

pub(super) fn failure(error: reqwest::Error) -> Error {
    let error = error.without_url();
    let (source_transient, detail) = transport_cause(&error);
    if error.is_timeout()
        || error.is_dns()
        || source_transient
        || (error.is_connect() && transient_connect_proxy(&detail))
    {
        let detail = if error.is_connect()
            && error.is_timeout()
            && !detail.to_ascii_lowercase().contains("connect")
        {
            format!("connect timeout: {detail}")
        } else {
            detail
        };
        Error::Provider(ProviderFailure::new(
            ProviderFailureReason::Network,
            format!("model HTTP transport interrupted: {detail}"),
            true,
            None,
        ))
    } else {
        Error::Adapter(format!("model HTTP request failed: {detail}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::atomic::{AtomicUsize, Ordering},
        time::Duration,
    };
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
    };

    const H2_PREFACE: &[u8; 24] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";
    const FRAME_DATA: u8 = 0x00;
    const FRAME_HEADERS: u8 = 0x01;
    const FRAME_RST_STREAM: u8 = 0x03;
    const FRAME_SETTINGS: u8 = 0x04;
    const FRAME_PING: u8 = 0x06;
    const FLAG_END_STREAM: u8 = 0x01;
    const FLAG_ACK: u8 = 0x01;
    const FLAG_END_HEADERS: u8 = 0x04;

    async fn read_h2_frame(stream: &mut TcpStream) -> Option<(u8, u8, u32, Vec<u8>)> {
        let mut header = [0u8; 9];
        if stream.read_exact(&mut header).await.is_err() {
            return None;
        }
        let len = ((header[0] as usize) << 16) | ((header[1] as usize) << 8) | (header[2] as usize);
        let kind = header[3];
        let flags = header[4];
        let stream_id = u32::from_be_bytes([header[5] & 0x7f, header[6], header[7], header[8]]);
        let mut payload = vec![0u8; len];
        if len > 0 && stream.read_exact(&mut payload).await.is_err() {
            return None;
        }
        Some((kind, flags, stream_id, payload))
    }

    async fn write_h2_frame(
        stream: &mut TcpStream,
        kind: u8,
        flags: u8,
        stream_id: u32,
        payload: &[u8],
    ) {
        let len = payload.len();
        let mut header = [0u8; 9];
        header[0] = ((len >> 16) & 0xff) as u8;
        header[1] = ((len >> 8) & 0xff) as u8;
        header[2] = (len & 0xff) as u8;
        header[3] = kind;
        header[4] = flags;
        header[5..9].copy_from_slice(&(stream_id & 0x7fff_ffff).to_be_bytes());
        stream.write_all(&header).await.unwrap();
        if !payload.is_empty() {
            stream.write_all(payload).await.unwrap();
        }
    }

    async fn accept_h2_stream_and_open_200(stream: &mut TcpStream) -> u32 {
        let mut preface = [0u8; 24];
        stream.read_exact(&mut preface).await.unwrap();
        assert_eq!(&preface, H2_PREFACE);
        write_h2_frame(stream, FRAME_SETTINGS, 0, 0, &[]).await;
        loop {
            let (kind, flags, stream_id, _payload) = read_h2_frame(stream).await.unwrap();
            match kind {
                FRAME_SETTINGS if flags & FLAG_ACK == 0 => {
                    write_h2_frame(stream, FRAME_SETTINGS, FLAG_ACK, 0, &[]).await;
                }
                FRAME_HEADERS => {
                    // HPACK static indexed header :status: 200 (0x88); leave stream open.
                    write_h2_frame(stream, FRAME_HEADERS, FLAG_END_HEADERS, stream_id, &[0x88])
                        .await;
                    return stream_id;
                }
                _ => {}
            }
        }
    }

    #[tokio::test]
    async fn http2_keepalive_detects_silent_peer_after_client_drop_and_maps_to_network_failure() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let _stream_id = accept_h2_stream_and_open_200(&mut stream).await;
            std::future::pending::<()>().await;
        });

        let connections = maka_network::ConnectionTasks::default();
        let client = connections
            .client_builder(maka_network::Policy::default().client_builder())
            .http2_prior_knowledge()
            .http2_keep_alive_interval(Duration::from_millis(40))
            .http2_keep_alive_timeout(Duration::from_millis(60))
            .build()
            .unwrap();
        let mut response = tokio::time::timeout(
            Duration::from_secs(2),
            client.get(format!("http://{addr}/v1/responses")).send(),
        )
        .await
        .expect("headers timeout")
        .unwrap();
        assert_eq!(response.version(), reqwest::Version::HTTP_2);
        drop(client);

        let err = tokio::time::timeout(Duration::from_secs(2), response.chunk())
            .await
            .expect("silent H2 peer must time out via keepalive PING after client drop")
            .expect_err("silent H2 peer must fail");
        assert!(matches!(
            failure(err),
            Error::Provider(ref pf)
                if pf.reason() == ProviderFailureReason::Network && pf.replay_safe()
        ));
        drop(response);
        connections.close().await;
        server.abort();
    }

    #[tokio::test]
    async fn http2_keepalive_ping_ack_keeps_slow_stream_alive_after_client_drop() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let pings = Arc::new(AtomicUsize::new(0));
        let server_pings = pings.clone();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let stream_id = accept_h2_stream_and_open_200(&mut stream).await;
            while let Some((kind, flags, _sid, payload)) = read_h2_frame(&mut stream).await {
                if kind == FRAME_PING && flags & FLAG_ACK == 0 {
                    write_h2_frame(&mut stream, FRAME_PING, FLAG_ACK, 0, &payload).await;
                    if server_pings.fetch_add(1, Ordering::SeqCst) + 1 >= 2 {
                        write_h2_frame(&mut stream, FRAME_DATA, FLAG_END_STREAM, stream_id, b"ok")
                            .await;
                        break;
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        });

        let connections = maka_network::ConnectionTasks::default();
        let client = connections
            .client_builder(maka_network::Policy::default().client_builder())
            .http2_prior_knowledge()
            .http2_keep_alive_interval(Duration::from_millis(40))
            .http2_keep_alive_timeout(Duration::from_millis(500))
            .build()
            .unwrap();
        let response = tokio::time::timeout(
            Duration::from_secs(2),
            client.get(format!("http://{addr}/v1/responses")).send(),
        )
        .await
        .expect("headers timeout")
        .unwrap();
        assert_eq!(response.version(), reqwest::Version::HTTP_2);
        drop(client);

        let body = tokio::time::timeout(Duration::from_secs(2), response.text())
            .await
            .expect("H2 PING ACK stream timed out")
            .expect("H2 PING ACK keeps stream alive");
        assert_eq!(body, "ok");
        assert!(
            pings.load(Ordering::SeqCst) >= 2,
            "expected at least 2 H2 PING frames, got {}",
            pings.load(Ordering::SeqCst)
        );
        connections.close().await;
        server.await.unwrap();
    }

    #[tokio::test]
    async fn http2_peer_reset_classification_distinguishes_transient_and_protocol_errors() {
        for (reason_code, expect_retryable) in [
            (u32::from(h2::Reason::INTERNAL_ERROR), true),
            (u32::from(h2::Reason::PROTOCOL_ERROR), false),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                let stream_id = accept_h2_stream_and_open_200(&mut stream).await;
                write_h2_frame(
                    &mut stream,
                    FRAME_RST_STREAM,
                    0,
                    stream_id,
                    &reason_code.to_be_bytes(),
                )
                .await;
                tokio::time::sleep(Duration::from_millis(50)).await;
            });

            let connections = maka_network::ConnectionTasks::default();
            let client = connections
                .client_builder(maka_network::Policy::default().client_builder())
                .http2_prior_knowledge()
                .build()
                .unwrap();
            let mut response = tokio::time::timeout(
                Duration::from_secs(2),
                client.get(format!("http://{addr}/v1/responses")).send(),
            )
            .await
            .expect("headers timeout")
            .unwrap();
            drop(client);

            let err = tokio::time::timeout(Duration::from_secs(2), response.chunk())
                .await
                .expect("reset timeout")
                .expect_err("peer RST_STREAM must fail");
            let classified = failure(err);
            assert_eq!(
                matches!(
                    classified,
                    Error::Provider(ref pf) if pf.reason() == ProviderFailureReason::Network
                ),
                expect_retryable,
                "reason_code={reason_code}, classified={classified:?}"
            );
            drop(response);
            connections.close().await;
            server.await.unwrap();
        }
    }

    #[tokio::test]
    async fn http2_local_upload_failure_is_not_misclassified_as_transient_network_error() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut preface = [0u8; 24];
            stream.read_exact(&mut preface).await.unwrap();
            write_h2_frame(&mut stream, FRAME_SETTINGS, 0, 0, &[]).await;
            while let Some((kind, flags, _sid, _payload)) = read_h2_frame(&mut stream).await {
                if kind == FRAME_SETTINGS && flags & FLAG_ACK == 0 {
                    write_h2_frame(&mut stream, FRAME_SETTINGS, FLAG_ACK, 0, &[]).await;
                }
            }
        });

        let connections = maka_network::ConnectionTasks::default();
        let client = connections
            .client_builder(maka_network::Policy::default().client_builder())
            .http2_prior_knowledge()
            .build()
            .unwrap();
        let failing_body = reqwest::Body::wrap_stream(futures_util::stream::once(async {
            Err::<bytes::Bytes, _>(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "local attachment read failed",
            ))
        }));
        let err = tokio::time::timeout(
            Duration::from_secs(2),
            client
                .post(format!("http://{addr}/v1/responses"))
                .body(failing_body)
                .send(),
        )
        .await
        .expect("upload failure timeout")
        .expect_err("local upload failure must error");
        assert!(
            matches!(failure(err), Error::Adapter(_)),
            "local upload reset must remain non-retryable"
        );
        drop(client);
        connections.close().await;
        server.abort();
    }

    #[tokio::test]
    async fn http2_keepalive_timeout_during_request_preserves_keepalive_diagnostic() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut preface = [0u8; 24];
            stream.read_exact(&mut preface).await.unwrap();
            write_h2_frame(&mut stream, FRAME_SETTINGS, 0, 0, &[]).await;
            // Acknowledge SETTINGS and accept the request headers, then stay silent
            // (no response headers and no PING ACK) so hyper fires KeepAliveTimedOut.
            while let Some((kind, flags, _sid, _payload)) = read_h2_frame(&mut stream).await {
                if kind == FRAME_SETTINGS && flags & FLAG_ACK == 0 {
                    write_h2_frame(&mut stream, FRAME_SETTINGS, FLAG_ACK, 0, &[]).await;
                } else if kind == FRAME_HEADERS {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        });

        let connections = maka_network::ConnectionTasks::default();
        let client = connections
            .client_builder(maka_network::Policy::default().client_builder())
            .http2_prior_knowledge()
            .http2_keep_alive_interval(Duration::from_millis(40))
            .http2_keep_alive_timeout(Duration::from_millis(60))
            .build()
            .unwrap();
        let err = tokio::time::timeout(
            Duration::from_secs(2),
            client
                .post(format!("http://{addr}/v1/responses"))
                .body("hello")
                .send(),
        )
        .await
        .expect("silent H2 peer must time out via keepalive PING")
        .expect_err("silent H2 peer must fail");

        let classified = failure(err);
        assert!(
            matches!(
                classified,
                Error::Provider(ref pf)
                    if pf.reason() == ProviderFailureReason::Network
                        && pf.replay_safe()
                        && pf.message().contains("keep-alive timed out")
                        && !pf.message().ends_with("operation timed out")
            ),
            "expected keep-alive timed out diagnostic, got {classified:?}"
        );
        drop(client);
        connections.close().await;
        server.abort();
    }

    #[tokio::test]
    async fn http_connect_timeout_preserves_connect_timeout_diagnostic() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (_stream, _) = listener.accept().await.unwrap();
            // Hold TCP open without replying to TLS ClientHello so connect_timeout fires.
            tokio::time::sleep(Duration::from_secs(5)).await;
        });

        let client = maka_network::Policy::default()
            .client_builder()
            .connect_timeout(Duration::from_millis(50))
            .build()
            .unwrap();
        let err = tokio::time::timeout(
            Duration::from_secs(2),
            client.get(format!("https://{addr}/v1/responses")).send(),
        )
        .await
        .expect("connect timeout test should finish promptly")
        .expect_err("silent TLS peer must trigger connect timeout");

        let classified = failure(err);
        assert!(
            matches!(
                classified,
                Error::Provider(ref pf)
                    if pf.reason() == ProviderFailureReason::Network
                        && pf.replay_safe()
                        && pf.message().contains("connect timeout")
                        && !pf.message().contains("http2 keep-alive")
            ),
            "expected connect timeout diagnostic, got {classified:?}"
        );
        server.abort();
    }
}
