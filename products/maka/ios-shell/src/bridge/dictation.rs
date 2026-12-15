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

use super::{Bridge, HostBridge};
use nsh_core::element::{Callback, Instance, JsError, Later, Registry, System};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

mod microphone;

#[nsh_core::element::class]
struct IosDictation {
    host: Option<Arc<Bridge>>,
}

pub(crate) fn registry(bridge: Option<&HostBridge>) -> Registry {
    let mut registry = Registry::ui_set("maka/ios");
    let host = bridge.map(|bridge| bridge.bridge.clone());
    registry.value("iosDictation", move || {
        Instance::new(IosDictation { host: host.clone() })
    });
    registry
}

#[nsh_core::element::class]
impl IosDictation {
    /// Prepares a single-use session without opening the microphone.
    pub fn open(
        &self,
        root: String,
        generation: u64,
        connection: String,
        revision: u64,
        sys: System,
    ) -> Result<DictationSession, JsError> {
        if !sys.access.allows_speech() || !sys.access.allows_host("ios.hostQuery") {
            return Err(JsError::Error("not-allowed".into()));
        }
        Ok(DictationSession {
            target: self.host.clone().map(|host| Target {
                host,
                root,
                generation,
                connection,
                revision,
            }),
            stop: CancellationToken::new(),
            abort: CancellationToken::new(),
        })
    }
}

struct Target {
    host: Arc<Bridge>,
    root: String,
    generation: u64,
    connection: String,
    revision: u64,
}

#[nsh_core::element::class]
struct DictationSession {
    target: Option<Target>,
    stop: CancellationToken,
    abort: CancellationToken,
}

impl Drop for DictationSession {
    fn drop(&mut self) {
        self.abort.cancel();
    }
}

#[nsh_core::element::class]
impl DictationSession {
    /// Ends capture and requests transcription of the recorded audio.
    pub fn stop(&self) {
        self.stop.cancel();
    }

    /// Cancels the session without submitting any pending audio.
    pub fn abort(&self) {
        self.abort.cancel();
    }

    /// Starts capture and resolves with the transcript if consent remains valid.
    pub fn run(&mut self, started: Callback<()>) -> Later<String> {
        let target = self.target.take();
        let stop = self.stop.clone();
        let abort = self.abort.clone();
        Later::new(async move {
            let target = target.ok_or("unavailable")?;
            let runtime = target.host.runtime.clone();
            let (send, listening) = tokio::sync::oneshot::channel();
            let task = runtime.spawn(async move {
                tokio::select! {
                    biased;
                    _ = abort.cancelled() => Err("cancelled"),
                    result = target.transcribe(send, stop, &abort) => result,
                }
            });
            if listening.await.is_ok() {
                started.post(());
            }
            task.await.map_err(|_| "failed")?
        })
    }
}

impl Target {
    async fn transcribe(
        self,
        started: tokio::sync::oneshot::Sender<()>,
        stop: CancellationToken,
        abort: &CancellationToken,
    ) -> Result<String, &'static str> {
        use base64::{Engine, engine::general_purpose::STANDARD};
        use serde_json::json;
        use std::time::Duration;
        let (calls, retired) = {
            let _edit = self.host.profile_edits.lock().await;
            let state = self.host.state.lock().await;
            let active = state.dictation_target(
                &self.root,
                self.generation,
                &self.connection,
                self.revision,
            )?;
            let root = self.root.parse().map_err(|_| "unavailable")?;
            (
                self.host
                    .fleet
                    .remote_calls(&root)
                    .map_err(|_| "unavailable")?,
                active.dictation.clone(),
            )
        };
        let request = async {
            let wav = microphone::record(started, stop, abort.clone(), retired.clone()).await?;
            let audio = tokio::task::spawn_blocking(move || STANDARD.encode(wav))
                .await
                .map_err(|_| "failed")?;
            self.host
                .verify_dictation(&self.root, self.generation, &self.connection, self.revision)
                .await?;
            let mut input = json!({
                "connection": { "connectionId": self.connection, "revision": self.revision }
            });
            input["audio"] = serde_json::Value::String(audio);
            // Cancellation during encoding must win before the billable call opens.
            if abort.is_cancelled() || retired.is_cancelled() {
                return Err("cancelled");
            }
            let query = calls.query("settings", "transcribeDictation", input);
            match tokio::time::timeout(Duration::from_secs(120), query).await {
                Ok(Ok(serde_json::Value::String(text))) => Ok(text),
                _ => Err("transcribe"),
            }
        };
        let text = tokio::select! {
            biased;
            _ = retired.cancelled() => Err("unavailable"),
            result = request => result,
        }?;
        self.host
            .check_active(&self.root, self.generation)
            .await
            .map_err(|_| "unavailable")?;
        Ok(text)
    }
}
