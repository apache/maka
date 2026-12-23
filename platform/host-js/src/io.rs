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

//! Host-owned HTTP, WebSocket, and bidirectional stdio process I/O for trusted
//! JS Host plugins. Every handle is bound to the activation's shutdown token
//! and drained/terminated deterministically on module close.

use base64::Engine as _;
use futures_util::{
    SinkExt, StreamExt,
    stream::{SplitSink, SplitStream},
};
use maka_host_runtime::application::Result;
use rustls_platform_verifier::BuilderVerifierExt;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::{Mutex as AsyncMutex, mpsc, watch},
};
use tokio_tungstenite::{
    Connector, MaybeTlsStream, WebSocketStream,
    tungstenite::{
        Message,
        client::IntoClientRequest,
        http::{HeaderName, HeaderValue},
        protocol::{CloseFrame, frame::coding::CloseCode},
    },
};
use tokio_util::sync::CancellationToken;

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

fn ws_tls_config() -> Result<Arc<rustls::ClientConfig>> {
    static CONFIG: OnceLock<std::result::Result<Arc<rustls::ClientConfig>, String>> =
        OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let config = rustls::ClientConfig::builder_with_provider(Arc::new(
                rustls::crypto::aws_lc_rs::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("TLS protocol configuration failed: {e}"))?
            .with_platform_verifier()
            .map_err(|e| format!("platform TLS verifier failed: {e}"))?
            .with_no_client_auth();
            Ok(Arc::new(config))
        })
        .clone()
}

struct WsHandle {
    sink: AsyncMutex<SplitSink<WsStream, Message>>,
    stream: AsyncMutex<SplitStream<WsStream>>,
    closed: CancellationToken,
}

enum ProcessEvent {
    Stdout(Vec<u8>),
    Stderr(Vec<u8>),
    Exit { code: Option<i32>, success: bool },
}

struct ProcessHandle {
    stdin: AsyncMutex<Option<maka_process::pipe::Input>>,
    events: AsyncMutex<Option<mpsc::Receiver<ProcessEvent>>>,
    stop: CancellationToken,
    done: watch::Receiver<bool>,
}

pub(crate) struct IoState {
    shutdown: CancellationToken,
    http: reqwest::Client,
    next_id: AtomicU64,
    websockets: Mutex<HashMap<u64, Arc<WsHandle>>>,
    processes: Mutex<HashMap<u64, Arc<ProcessHandle>>>,
}

impl Drop for IoState {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

impl IoState {
    pub(crate) fn new(shutdown: CancellationToken) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            shutdown,
            http,
            next_id: AtomicU64::new(1),
            websockets: Mutex::new(HashMap::new()),
            processes: Mutex::new(HashMap::new()),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn fetch(
        &self,
        url: String,
        method: Option<String>,
        headers: BTreeMap<String, String>,
        body: Option<String>,
        body_binary: bool,
        response_binary: bool,
        max_response_bytes: Option<usize>,
        timeout_ms: Option<u64>,
        cancel: CancellationToken,
    ) -> Result<Value> {
        const MAX_RESPONSE_BYTES: usize = 20 * 1024 * 1024;
        // Reserve 512 KiB headroom for multipart/form-data framing on 20 MiB media uploads.
        const MAX_FETCH_BINARY_REQUEST_BYTES: usize = 20 * 1024 * 1024 + 512 * 1024;
        const OFFLOAD_BASE64_THRESHOLD: usize = 256 * 1024;
        if self.shutdown.is_cancelled() {
            return Err("plugin activation is closing".into());
        }
        if cancel.is_cancelled() {
            return Err("Host request was revoked".into());
        }
        let method = match method.as_deref() {
            Some(name) => reqwest::Method::from_bytes(name.as_bytes())
                .map_err(|e| format!("invalid HTTP method: {e}"))?,
            None => reqwest::Method::GET,
        };
        let mut req = self.http.request(method, &url);
        for (k, v) in headers {
            req = req.header(k, v);
        }
        if let Some(body) = body {
            if body_binary {
                let max_b64 = (MAX_FETCH_BINARY_REQUEST_BYTES / 3 + 2) * 4;
                if body.len() > max_b64 {
                    return Err("binary request body exceeds upload limit".into());
                }
                let decoded = if body.len() > OFFLOAD_BASE64_THRESHOLD {
                    tokio::task::spawn_blocking(move || {
                        base64::engine::general_purpose::STANDARD
                            .decode(body.as_bytes())
                            .map_err(|e| format!("invalid base64 request body: {e}"))
                    })
                    .await
                    .map_err(|e| format!("base64 decode task failed: {e}"))??
                } else {
                    base64::engine::general_purpose::STANDARD
                        .decode(body.as_bytes())
                        .map_err(|e| format!("invalid base64 request body: {e}"))?
                };
                if decoded.len() > MAX_FETCH_BINARY_REQUEST_BYTES {
                    return Err("binary request body exceeds upload limit".into());
                }
                req = req.body(decoded);
            } else {
                req = req.body(body);
            }
        }
        let timeout = Duration::from_millis(timeout_ms.unwrap_or(30_000).max(1));
        req = req.timeout(timeout);
        let mut response = tokio::select! {
            _ = self.shutdown.cancelled() => return Err("plugin activation is closing".into()),
            _ = cancel.cancelled() => return Err("Host request was revoked".into()),
            res = req.send() => res.map_err(|e| format!("fetch failed: {e}"))?,
        };
        let status = response.status().as_u16();
        let ok = response.status().is_success();
        let mut resp_headers = BTreeMap::new();
        for (k, v) in response.headers() {
            if let Ok(text) = v.to_str() {
                resp_headers.insert(k.as_str().to_owned(), text.to_owned());
            }
        }
        let body = if response_binary {
            let limit = max_response_bytes
                .unwrap_or(MAX_RESPONSE_BYTES)
                .min(MAX_RESPONSE_BYTES);
            let buf =
                read_bounded_body(&mut response, limit, &self.shutdown, &cancel, "binary").await?;
            if buf.len() > OFFLOAD_BASE64_THRESHOLD {
                tokio::task::spawn_blocking(move || {
                    base64::engine::general_purpose::STANDARD.encode(buf)
                })
                .await
                .map_err(|e| format!("base64 encode task failed: {e}"))?
            } else {
                base64::engine::general_purpose::STANDARD.encode(buf)
            }
        } else if let Some(limit) = max_response_bytes.map(|n| n.min(MAX_RESPONSE_BYTES)) {
            let buf =
                read_bounded_body(&mut response, limit, &self.shutdown, &cancel, "text").await?;
            String::from_utf8(buf)
                .unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned())
        } else {
            tokio::select! {
                _ = self.shutdown.cancelled() => return Err("plugin activation is closing".into()),
                _ = cancel.cancelled() => return Err("Host request was revoked".into()),
                res = response.text() => res.map_err(|e| format!("fetch body failed: {e}"))?,
            }
        };
        Ok(json!({
            "status": status,
            "ok": ok,
            "headers": resp_headers,
            "body": body,
        }))
    }

    pub(crate) async fn ws_connect(
        &self,
        url: String,
        headers: BTreeMap<String, String>,
        protocols: Vec<String>,
        cancel: CancellationToken,
    ) -> Result<Value> {
        if self.shutdown.is_cancelled() {
            return Err("plugin activation is closing".into());
        }
        if cancel.is_cancelled() {
            return Err("Host request was revoked".into());
        }
        let mut request = url
            .into_client_request()
            .map_err(|e| format!("invalid WebSocket URL: {e}"))?;
        for (name, value) in headers {
            let header_name = HeaderName::from_bytes(name.as_bytes())
                .map_err(|e| format!("invalid WebSocket header name: {e}"))?;
            let header_value = HeaderValue::from_str(&value)
                .map_err(|e| format!("invalid WebSocket header value: {e}"))?;
            request.headers_mut().insert(header_name, header_value);
        }
        if !protocols.is_empty() {
            let joined = protocols.join(", ");
            let header_value = HeaderValue::from_str(&joined)
                .map_err(|e| format!("invalid WebSocket protocols: {e}"))?;
            request
                .headers_mut()
                .insert("Sec-WebSocket-Protocol", header_value);
        }
        let connector = Connector::Rustls(ws_tls_config()?);
        let (ws, response) = tokio::select! {
            _ = self.shutdown.cancelled() => return Err("plugin activation is closing".into()),
            _ = cancel.cancelled() => return Err("Host request was revoked".into()),
            res = tokio_tungstenite::connect_async_tls_with_config(
                request,
                None,
                false,
                Some(connector),
            ) => {
                res.map_err(|e| format!("WebSocket connect failed: {e}"))?
            }
        };
        let protocol = response
            .headers()
            .get("Sec-WebSocket-Protocol")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let (sink, stream) = ws.split();
        let handle = Arc::new(WsHandle {
            sink: AsyncMutex::new(sink),
            stream: AsyncMutex::new(stream),
            closed: self.shutdown.child_token(),
        });
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let inserted = {
            let mut map = self.websockets.lock().unwrap();
            if self.shutdown.is_cancelled() {
                false
            } else {
                map.insert(id, handle.clone());
                true
            }
        };
        if !inserted {
            handle.closed.cancel();
            let close_op = async {
                let mut sink = handle.sink.lock().await;
                let _ = sink.close().await;
            };
            let _ = tokio::time::timeout(Duration::from_secs(1), close_op).await;
            return Err("plugin activation is closing".into());
        }
        Ok(json!({ "socketId": id, "protocol": protocol }))
    }

    pub(crate) async fn ws_send(
        &self,
        socket_id: u64,
        data: String,
        binary: bool,
        cancel: CancellationToken,
    ) -> Result<Value> {
        let handle = self
            .websockets
            .lock()
            .unwrap()
            .get(&socket_id)
            .cloned()
            .ok_or("unknown or closed WebSocket")?;
        if handle.closed.is_cancelled() {
            return Err("WebSocket is closed".into());
        }
        if cancel.is_cancelled() {
            return Err("Host request was revoked".into());
        }
        let message = if binary {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(&data)
                .map_err(|e| format!("invalid base64 payload: {e}"))?;
            Message::Binary(bytes.into())
        } else {
            Message::Text(data.into())
        };
        let mut sink = tokio::select! {
            _ = handle.closed.cancelled() => return Err("WebSocket is closed".into()),
            _ = cancel.cancelled() => return Err("Host request was revoked".into()),
            guard = handle.sink.lock() => guard,
        };
        tokio::select! {
            _ = handle.closed.cancelled() => Err("WebSocket is closed".into()),
            _ = cancel.cancelled() => Err("Host request was revoked".into()),
            res = sink.send(message) => res.map(|()| Value::Null).map_err(|e| format!("WebSocket send failed: {e}")),
        }
    }

    pub(crate) async fn ws_recv(&self, socket_id: u64, cancel: CancellationToken) -> Result<Value> {
        let handle = self
            .websockets
            .lock()
            .unwrap()
            .get(&socket_id)
            .cloned()
            .ok_or("unknown or closed WebSocket")?;
        if cancel.is_cancelled() {
            return Err("Host request was revoked".into());
        }
        let mut stream = tokio::select! {
            _ = handle.closed.cancelled() => {
                self.websockets.lock().unwrap().remove(&socket_id);
                return Ok(json!({ "kind": "closed", "code": null, "reason": "closing" }));
            }
            _ = cancel.cancelled() => return Err("Host request was revoked".into()),
            guard = handle.stream.lock() => guard,
        };
        loop {
            let next = tokio::select! {
                _ = handle.closed.cancelled() => {
                    self.websockets.lock().unwrap().remove(&socket_id);
                    return Ok(json!({ "kind": "closed", "code": null, "reason": "closing" }));
                }
                _ = cancel.cancelled() => {
                    return Err("Host request was revoked".into());
                }
                item = stream.next() => item,
            };
            match next {
                Some(Ok(Message::Text(text))) => {
                    return Ok(json!({ "kind": "text", "data": text.as_str() }));
                }
                Some(Ok(Message::Binary(bytes))) => {
                    let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
                    return Ok(json!({ "kind": "binary", "data": encoded }));
                }
                Some(Ok(Message::Ping(payload))) => {
                    let pong = async {
                        let mut sink = handle.sink.lock().await;
                        let _ = sink.send(Message::Pong(payload)).await;
                    };
                    tokio::select! {
                        _ = handle.closed.cancelled() => {
                            self.websockets.lock().unwrap().remove(&socket_id);
                            return Ok(json!({ "kind": "closed", "code": null, "reason": "closing" }));
                        }
                        _ = cancel.cancelled() => return Err("Host request was revoked".into()),
                        () = pong => {}
                    }
                }
                Some(Ok(Message::Pong(_))) | Some(Ok(Message::Frame(_))) => {}
                Some(Ok(Message::Close(frame))) => {
                    handle.closed.cancel();
                    self.websockets.lock().unwrap().remove(&socket_id);
                    let (code, reason) = match frame {
                        Some(frame) => (Some(u16::from(frame.code)), frame.reason.to_string()),
                        None => (None, String::new()),
                    };
                    return Ok(json!({ "kind": "closed", "code": code, "reason": reason }));
                }
                Some(Err(err)) => {
                    handle.closed.cancel();
                    self.websockets.lock().unwrap().remove(&socket_id);
                    return Err(format!("WebSocket receive failed: {err}"));
                }
                None => {
                    handle.closed.cancel();
                    self.websockets.lock().unwrap().remove(&socket_id);
                    return Ok(json!({ "kind": "closed", "code": null, "reason": "eof" }));
                }
            }
        }
    }

    pub(crate) async fn ws_close(
        &self,
        socket_id: u64,
        code: Option<u16>,
        reason: Option<String>,
    ) -> Result<Value> {
        let Some(handle) = self.websockets.lock().unwrap().remove(&socket_id) else {
            return Ok(Value::Null);
        };
        handle.closed.cancel();
        let frame = code.map(|c| CloseFrame {
            code: CloseCode::from(c),
            reason: reason.unwrap_or_default().into(),
        });
        let close_op = async {
            let mut sink = handle.sink.lock().await;
            let _ = sink.send(Message::Close(frame)).await;
            let _ = sink.close().await;
        };
        let _ = tokio::time::timeout(Duration::from_secs(2), close_op).await;
        Ok(Value::Null)
    }

    pub(crate) async fn process_spawn(
        &self,
        command: String,
        args: Vec<String>,
        cwd: Option<String>,
        env: BTreeMap<String, String>,
        clear_env: bool,
    ) -> Result<Value> {
        if self.shutdown.is_cancelled() {
            return Err("plugin activation is closing".into());
        }
        let executable = resolve_program(&command)?;
        let working_dir = match cwd {
            Some(dir) => {
                let path = PathBuf::from(dir);
                if path.is_absolute() {
                    path
                } else {
                    std::env::current_dir()
                        .map_err(|e| format!("cannot determine current directory: {e}"))?
                        .join(path)
                }
            }
            None => std::env::current_dir()
                .map_err(|e| format!("cannot determine current directory: {e}"))?,
        };
        let mut plan = maka_process::Command::new(executable, working_dir);
        if clear_env {
            plan.env_clear();
        }
        for arg in args {
            plan.arg(arg);
        }
        for (k, v) in env {
            plan.env(k, v);
        }
        let spawned = maka_process::pipe::spawn(plan)
            .await
            .map_err(|e| format!("process spawn failed: {e}"))?;
        let pid = spawned.child.id();

        let (tx, rx) = mpsc::channel::<ProcessEvent>(64);
        let stop = self.shutdown.child_token();
        let (done_tx, done_rx) = watch::channel(false);

        let mut stdout = spawned.stdout;
        let mut stderr = spawned.stderr;
        let mut child = spawned.child;

        let tx_out = tx.clone();
        let stop_out = stop.clone();
        let out_task = tokio::spawn(async move {
            let mut buf = [0u8; 8192];
            loop {
                let n = tokio::select! {
                    biased;
                    _ = stop_out.cancelled() => break,
                    res = stdout.read(&mut buf) => match res {
                        Ok(0) | Err(_) => break,
                        Ok(n) => n,
                    },
                };
                tokio::select! {
                    biased;
                    _ = stop_out.cancelled() => break,
                    res = tx_out.send(ProcessEvent::Stdout(buf[..n].to_vec())) => {
                        if res.is_err() {
                            break;
                        }
                    }
                }
            }
        });

        let tx_err = tx.clone();
        let stop_err = stop.clone();
        let err_task = tokio::spawn(async move {
            let mut buf = [0u8; 8192];
            loop {
                let n = tokio::select! {
                    biased;
                    _ = stop_err.cancelled() => break,
                    res = stderr.read(&mut buf) => match res {
                        Ok(0) | Err(_) => break,
                        Ok(n) => n,
                    },
                };
                tokio::select! {
                    biased;
                    _ = stop_err.cancelled() => break,
                    res = tx_err.send(ProcessEvent::Stderr(buf[..n].to_vec())) => {
                        if res.is_err() {
                            break;
                        }
                    }
                }
            }
        });

        let task_stop = stop.clone();
        tokio::spawn(async move {
            let status = tokio::select! {
                _ = task_stop.cancelled() => {
                    let _ = child.terminate().await;
                    let waited = tokio::time::timeout(Duration::from_secs(3), child.wait()).await;
                    out_task.abort();
                    err_task.abort();
                    let _ = out_task.await;
                    let _ = err_task.await;
                    let status = waited.ok().and_then(std::result::Result::ok);
                    let _ = tx.try_send(ProcessEvent::Exit {
                        code: status.and_then(|s| s.code()),
                        success: status.is_some_and(|s| s.success()),
                    });
                    let _ = done_tx.send(true);
                    return;
                }
                res = child.wait() => res.ok(),
            };
            // Both pumps select on task_stop on every read and send, so awaiting
            // each JoinHandle once drains completely on normal exit and returns
            // immediately on kill/close without double-polling a completed handle.
            let _ = out_task.await;
            let _ = err_task.await;
            let exit = ProcessEvent::Exit {
                code: status.and_then(|s| s.code()),
                success: status.is_some_and(|s| s.success()),
            };
            tokio::select! {
                _ = task_stop.cancelled() => {}
                _ = tx.send(exit) => {}
            }
            let _ = done_tx.send(true);
        });

        let handle = Arc::new(ProcessHandle {
            stdin: AsyncMutex::new(Some(spawned.stdin)),
            events: AsyncMutex::new(Some(rx)),
            stop,
            done: done_rx,
        });
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let inserted = {
            let mut map = self.processes.lock().unwrap();
            if self.shutdown.is_cancelled() {
                false
            } else {
                map.insert(id, handle.clone());
                true
            }
        };
        if !inserted {
            Self::terminate_process(handle).await;
            return Err("plugin activation is closing".into());
        }
        Ok(json!({ "processId": id, "pid": pid }))
    }

    pub(crate) async fn process_write(
        &self,
        process_id: u64,
        data: Option<String>,
        binary: bool,
        close: bool,
        cancel: CancellationToken,
    ) -> Result<Value> {
        let handle = self
            .processes
            .lock()
            .unwrap()
            .get(&process_id)
            .cloned()
            .ok_or("unknown or closed process")?;
        if handle.stop.is_cancelled() {
            return Err("process is closed".into());
        }
        if cancel.is_cancelled() {
            return Err("Host request was revoked".into());
        }
        let bytes = match data {
            Some(data) if binary => base64::engine::general_purpose::STANDARD
                .decode(&data)
                .map_err(|e| format!("invalid base64 payload: {e}"))?,
            Some(data) => data.into_bytes(),
            None => Vec::new(),
        };
        let mut stdin_guard = tokio::select! {
            _ = handle.stop.cancelled() => return Err("process is closed".into()),
            _ = cancel.cancelled() => return Err("Host request was revoked".into()),
            guard = handle.stdin.lock() => guard,
        };
        if !bytes.is_empty() {
            let stdin = stdin_guard.as_mut().ok_or("process stdin is closed")?;
            tokio::select! {
                _ = handle.stop.cancelled() => return Err("process is closed".into()),
                _ = cancel.cancelled() => return Err("Host request was revoked".into()),
                res = stdin.write_all(&bytes) => {
                    res.map_err(|e| format!("process write failed: {e}"))?;
                }
            }
            let _ = stdin.flush().await;
        }
        if close {
            stdin_guard.take();
        }
        Ok(Value::Null)
    }

    pub(crate) async fn process_read(
        &self,
        process_id: u64,
        cancel: CancellationToken,
    ) -> Result<Value> {
        let handle = self
            .processes
            .lock()
            .unwrap()
            .get(&process_id)
            .cloned()
            .ok_or("unknown or closed process")?;
        if cancel.is_cancelled() {
            return Err("Host request was revoked".into());
        }
        let mut events_guard = tokio::select! {
            _ = handle.stop.cancelled() => {
                self.processes.lock().unwrap().remove(&process_id);
                return Ok(json!({ "kind": "exit", "code": null, "success": false }));
            }
            _ = cancel.cancelled() => return Err("Host request was revoked".into()),
            guard = handle.events.lock() => guard,
        };
        let Some(events) = events_guard.as_mut() else {
            self.processes.lock().unwrap().remove(&process_id);
            return Ok(json!({ "kind": "exit", "code": null, "success": false }));
        };
        let next = tokio::select! {
            _ = handle.stop.cancelled() => {
                events_guard.take();
                self.processes.lock().unwrap().remove(&process_id);
                return Ok(json!({ "kind": "exit", "code": null, "success": false }));
            }
            _ = cancel.cancelled() => return Err("Host request was revoked".into()),
            item = events.recv() => item,
        };
        match next {
            Some(ProcessEvent::Stdout(bytes)) => Ok(encode_chunk("stdout", bytes)),
            Some(ProcessEvent::Stderr(bytes)) => Ok(encode_chunk("stderr", bytes)),
            Some(ProcessEvent::Exit { code, success }) => {
                events_guard.take();
                self.processes.lock().unwrap().remove(&process_id);
                Ok(json!({ "kind": "exit", "code": code, "success": success }))
            }
            None => {
                events_guard.take();
                self.processes.lock().unwrap().remove(&process_id);
                Ok(json!({ "kind": "exit", "code": null, "success": false }))
            }
        }
    }

    async fn terminate_process(handle: Arc<ProcessHandle>) {
        handle.stop.cancel();
        // Close stdin and drop output receiver before waiting so full stdout/stderr
        // channels can never deadlock termination.
        handle.stdin.lock().await.take();
        handle.events.lock().await.take();
        let mut done = handle.done.clone();
        while !*done.borrow_and_update() {
            if done.changed().await.is_err() {
                break;
            }
        }
    }

    pub(crate) async fn process_kill(&self, process_id: u64) -> Result<Value> {
        let Some(handle) = self.processes.lock().unwrap().remove(&process_id) else {
            return Ok(Value::Null);
        };
        Self::terminate_process(handle).await;
        Ok(Value::Null)
    }

    pub(crate) async fn close_all(&self) {
        self.shutdown.cancel();

        let sockets: Vec<Arc<WsHandle>> = self
            .websockets
            .lock()
            .unwrap()
            .drain()
            .map(|(_, h)| h)
            .collect();
        for handle in sockets {
            handle.closed.cancel();
            let close_op = async {
                let mut sink = handle.sink.lock().await;
                let _ = sink.close().await;
            };
            let _ = tokio::time::timeout(Duration::from_secs(2), close_op).await;
        }

        let processes: Vec<Arc<ProcessHandle>> = self
            .processes
            .lock()
            .unwrap()
            .drain()
            .map(|(_, h)| h)
            .collect();
        for handle in processes {
            Self::terminate_process(handle).await;
        }
    }
}

async fn read_bounded_body(
    response: &mut reqwest::Response,
    limit: usize,
    shutdown: &CancellationToken,
    cancel: &CancellationToken,
    label: &str,
) -> Result<Vec<u8>> {
    if response
        .content_length()
        .is_some_and(|len| len > limit as u64)
    {
        return Err(format!("{label} response exceeds {limit} byte limit"));
    }
    let mut buf = Vec::new();
    loop {
        let chunk = tokio::select! {
            _ = shutdown.cancelled() => return Err("plugin activation is closing".into()),
            _ = cancel.cancelled() => return Err("Host request was revoked".into()),
            res = response.chunk() => res.map_err(|e| format!("fetch body failed: {e}"))?,
        };
        let Some(chunk) = chunk else {
            break;
        };
        if buf.len().saturating_add(chunk.len()) > limit {
            return Err(format!("{label} response exceeds {limit} byte limit"));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

fn resolve_program(command: &str) -> Result<PathBuf> {
    if command.is_empty() {
        return Err("process command must not be empty".into());
    }
    if command.contains('/') || command.contains('\\') {
        let path = PathBuf::from(command);
        if path.is_absolute() {
            return Ok(path);
        }
        return Ok(std::env::current_dir()
            .map_err(|e| format!("unable to resolve executable path: {e}"))?
            .join(path));
    }
    which::which(command).map_err(|_| format!("executable not found in PATH: {command}"))
}

fn encode_chunk(stream: &str, bytes: Vec<u8>) -> Value {
    match String::from_utf8(bytes) {
        Ok(text) => json!({ "kind": stream, "data": text, "binary": false }),
        Err(err) => {
            let encoded = base64::engine::general_purpose::STANDARD.encode(err.into_bytes());
            json!({ "kind": stream, "data": encoded, "binary": true })
        }
    }
}
