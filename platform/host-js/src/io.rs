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
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
    sync::{
        Arc, Mutex,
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
    MaybeTlsStream, WebSocketStream,
    tungstenite::{
        Message,
        client::IntoClientRequest,
        http::{HeaderName, HeaderValue},
        protocol::{CloseFrame, frame::coding::CloseCode},
    },
};
use tokio_util::sync::CancellationToken;

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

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
    events: AsyncMutex<mpsc::Receiver<ProcessEvent>>,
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

    pub(crate) async fn fetch(
        &self,
        url: String,
        method: Option<String>,
        headers: BTreeMap<String, String>,
        body: Option<String>,
        timeout_ms: Option<u64>,
    ) -> Result<Value> {
        if self.shutdown.is_cancelled() {
            return Err("plugin activation is closing".into());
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
            req = req.body(body);
        }
        let timeout = Duration::from_millis(timeout_ms.unwrap_or(30_000).max(1));
        req = req.timeout(timeout);
        let response = tokio::select! {
            _ = self.shutdown.cancelled() => return Err("plugin activation is closing".into()),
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
        let text = tokio::select! {
            _ = self.shutdown.cancelled() => return Err("plugin activation is closing".into()),
            res = response.text() => res.map_err(|e| format!("fetch body failed: {e}"))?,
        };
        Ok(json!({
            "status": status,
            "ok": ok,
            "headers": resp_headers,
            "body": text,
        }))
    }

    pub(crate) async fn ws_connect(
        &self,
        url: String,
        headers: BTreeMap<String, String>,
        protocols: Vec<String>,
    ) -> Result<Value> {
        if self.shutdown.is_cancelled() {
            return Err("plugin activation is closing".into());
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
                .map_err(|e| format!("invalid WebSocket protocol list: {e}"))?;
            request
                .headers_mut()
                .insert("sec-websocket-protocol", header_value);
        }
        let (ws, response) = tokio::select! {
            _ = self.shutdown.cancelled() => return Err("plugin activation is closing".into()),
            res = tokio_tungstenite::connect_async(request) => {
                res.map_err(|e| format!("WebSocket connect failed: {e}"))?
            }
        };
        let protocol = response
            .headers()
            .get("sec-websocket-protocol")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let (sink, stream) = ws.split();
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let handle = Arc::new(WsHandle {
            sink: AsyncMutex::new(sink),
            stream: AsyncMutex::new(stream),
            closed: self.shutdown.child_token(),
        });
        if self.shutdown.is_cancelled() {
            let _ = handle.sink.lock().await.close().await;
            return Err("plugin activation is closing".into());
        }
        self.websockets.lock().unwrap().insert(id, handle);
        Ok(json!({
            "socketId": id,
            "protocol": protocol,
        }))
    }

    pub(crate) async fn ws_send(
        &self,
        socket_id: u64,
        data: String,
        binary: bool,
    ) -> Result<Value> {
        let handle = self
            .websockets
            .lock()
            .unwrap()
            .get(&socket_id)
            .cloned()
            .ok_or("unknown or closed WebSocket")?;
        let message = if binary {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(data)
                .map_err(|e| format!("invalid base64 WebSocket payload: {e}"))?;
            Message::Binary(bytes.into())
        } else {
            Message::Text(data.into())
        };
        let mut sink = handle.sink.lock().await;
        tokio::select! {
            _ = handle.closed.cancelled() => Err("WebSocket is closed".into()),
            res = sink.send(message) => res.map(|()| Value::Null).map_err(|e| format!("WebSocket send failed: {e}")),
        }
    }

    pub(crate) async fn ws_recv(&self, socket_id: u64) -> Result<Value> {
        let handle = self
            .websockets
            .lock()
            .unwrap()
            .get(&socket_id)
            .cloned()
            .ok_or("unknown or closed WebSocket")?;
        let mut stream = handle.stream.lock().await;
        loop {
            let next = tokio::select! {
                _ = handle.closed.cancelled() => {
                    self.websockets.lock().unwrap().remove(&socket_id);
                    return Ok(json!({ "kind": "closed", "code": null, "reason": "closing" }));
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
                    let _ = handle.sink.lock().await.send(Message::Pong(payload)).await;
                }
                Some(Ok(Message::Pong(_))) | Some(Ok(Message::Frame(_))) => {}
                Some(Ok(Message::Close(frame))) => {
                    handle.closed.cancel();
                    self.websockets.lock().unwrap().remove(&socket_id);
                    let (code, reason) = match frame {
                        Some(f) => (Some(u16::from(f.code)), Some(f.reason.to_string())),
                        None => (None, None),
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
                    return Ok(json!({ "kind": "closed", "code": null, "reason": null }));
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
        let mut sink = handle.sink.lock().await;
        let _ = sink.send(Message::Close(frame)).await;
        let _ = sink.close().await;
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
        let executable = if command.contains('/') || command.contains('\\') {
            let path = PathBuf::from(&command);
            if path.is_absolute() {
                path
            } else {
                std::env::current_dir()
                    .map_err(|e| format!("unable to resolve executable path: {e}"))?
                    .join(path)
            }
        } else {
            which::which(&command)
                .map_err(|_| format!("executable not found in PATH: {command}"))?
        };
        let cwd = match cwd {
            Some(dir) => {
                let path = PathBuf::from(dir);
                if path.is_absolute() {
                    path
                } else {
                    std::env::current_dir()
                        .map_err(|e| format!("unable to resolve cwd: {e}"))?
                        .join(path)
                }
            }
            None => {
                std::env::current_dir().map_err(|e| format!("unable to read current dir: {e}"))?
            }
        };
        let mut plan = maka_process::Command::new(executable, cwd);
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
        let stop = self.shutdown.child_token();
        let (tx, rx) = mpsc::channel::<ProcessEvent>(64);
        let (done_tx, done_rx) = watch::channel(false);

        let mut child = spawned.child;
        let mut stdout = spawned.stdout;
        let mut stderr = spawned.stderr;
        let task_stop = stop.clone();
        tokio::spawn(async move {
            let tx_out = tx.clone();
            let out_task = tokio::spawn(async move {
                let mut buf = [0u8; 8192];
                loop {
                    match stdout.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if tx_out
                                .send(ProcessEvent::Stdout(buf[..n].to_vec()))
                                .await
                                .is_err()
                            {
                                break;
                            }
                        }
                    }
                }
            });
            let tx_err = tx.clone();
            let err_task = tokio::spawn(async move {
                let mut buf = [0u8; 8192];
                loop {
                    match stderr.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if tx_err
                                .send(ProcessEvent::Stderr(buf[..n].to_vec()))
                                .await
                                .is_err()
                            {
                                break;
                            }
                        }
                    }
                }
            });

            let status = tokio::select! {
                status = child.wait() => status.ok(),
                _ = task_stop.cancelled() => {
                    let _ = child.terminate().await;
                    tokio::time::timeout(Duration::from_secs(3), child.wait())
                        .await
                        .ok()
                        .and_then(|res| res.ok())
                }
            };
            let _ = out_task.await;
            let _ = err_task.await;
            let (code, success) = match status {
                Some(s) => (s.code(), s.success()),
                None => (None, false),
            };
            let _ = tx.send(ProcessEvent::Exit { code, success }).await;
            let _ = done_tx.send(true);
        });

        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let handle = Arc::new(ProcessHandle {
            stdin: AsyncMutex::new(Some(spawned.stdin)),
            events: AsyncMutex::new(rx),
            stop,
            done: done_rx,
        });
        if self.shutdown.is_cancelled() {
            handle.stop.cancel();
            let mut done = handle.done.clone();
            while !*done.borrow_and_update() {
                if done.changed().await.is_err() {
                    break;
                }
            }
            return Err("plugin activation is closing".into());
        }
        self.processes.lock().unwrap().insert(id, handle);
        Ok(json!({
            "processId": id,
            "pid": pid,
        }))
    }

    pub(crate) async fn process_write(
        &self,
        process_id: u64,
        data: Option<String>,
        binary: bool,
        close: bool,
    ) -> Result<Value> {
        let handle = self
            .processes
            .lock()
            .unwrap()
            .get(&process_id)
            .cloned()
            .ok_or("unknown or exited process")?;
        let mut stdin_guard = handle.stdin.lock().await;
        if let Some(data) = data {
            let stdin = stdin_guard
                .as_mut()
                .ok_or("process stdin is already closed")?;
            let bytes = if binary {
                base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .map_err(|e| format!("invalid base64 stdin payload: {e}"))?
            } else {
                data.into_bytes()
            };
            tokio::select! {
                _ = handle.stop.cancelled() => return Err("process is closing".into()),
                res = stdin.write_all(&bytes) => res.map_err(|e| format!("process write failed: {e}"))?,
            }
            let _ = stdin.flush().await;
        }
        if close {
            stdin_guard.take();
        }
        Ok(Value::Null)
    }

    pub(crate) async fn process_read(&self, process_id: u64) -> Result<Value> {
        let handle = self
            .processes
            .lock()
            .unwrap()
            .get(&process_id)
            .cloned()
            .ok_or("unknown or exited process")?;
        let mut rx = handle.events.lock().await;
        let event = tokio::select! {
            _ = self.shutdown.cancelled() => {
                self.processes.lock().unwrap().remove(&process_id);
                return Ok(json!({ "kind": "exit", "code": null, "success": false }));
            }
            ev = rx.recv() => ev,
        };
        match event {
            Some(ProcessEvent::Stdout(bytes)) => Ok(encode_chunk("stdout", bytes)),
            Some(ProcessEvent::Stderr(bytes)) => Ok(encode_chunk("stderr", bytes)),
            Some(ProcessEvent::Exit { code, success }) => {
                self.processes.lock().unwrap().remove(&process_id);
                Ok(json!({ "kind": "exit", "code": code, "success": success }))
            }
            None => {
                self.processes.lock().unwrap().remove(&process_id);
                Ok(json!({ "kind": "exit", "code": null, "success": false }))
            }
        }
    }

    pub(crate) async fn process_kill(&self, process_id: u64) -> Result<Value> {
        let Some(handle) = self.processes.lock().unwrap().remove(&process_id) else {
            return Ok(Value::Null);
        };
        handle.stop.cancel();
        handle.stdin.lock().await.take();
        let mut done = handle.done.clone();
        while !*done.borrow_and_update() {
            if done.changed().await.is_err() {
                break;
            }
        }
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
            let mut sink = handle.sink.lock().await;
            let _ = sink.close().await;
        }

        let processes: Vec<Arc<ProcessHandle>> = self
            .processes
            .lock()
            .unwrap()
            .drain()
            .map(|(_, h)| h)
            .collect();
        for handle in processes {
            handle.stop.cancel();
            handle.stdin.lock().await.take();
            let mut done = handle.done.clone();
            while !*done.borrow_and_update() {
                if done.changed().await.is_err() {
                    break;
                }
            }
        }
    }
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
