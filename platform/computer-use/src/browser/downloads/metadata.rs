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

//! Lightweight Chrome extension download observer backed by ExtensionBrowserProvider events.

use super::*;
use cua_driver_core::browser::{
    ExtensionBrowserProvider, ExtensionDownloadInfo, ExtensionProviderEvent,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

#[derive(Default)]
struct State {
    downloads: HashMap<u64, ExtensionDownloadInfo>,
    disconnected: Option<String>,
}

#[derive(Clone)]
pub(in crate::browser) struct Metadata {
    scope: uuid::Uuid,
    provider: Arc<ExtensionBrowserProvider>,
    state: Arc<Mutex<State>>,
    changed: Arc<Notify>,
}

pub(super) struct MetadataOwner {
    metadata: Metadata,
    worker: JoinHandle<()>,
}

impl Metadata {
    pub(super) fn scope(&self) -> String {
        self.scope.to_string()
    }

    pub(super) async fn synchronize(&self) -> Result<(), ToolError> {
        if let Ok(list) = self.provider.list_downloads().await {
            let mut state = self.state.lock().unwrap();
            for item in list {
                state.downloads.insert(item.id, item);
            }
        }
        Ok(())
    }

    pub(super) fn path(&self, id: &str) -> Option<String> {
        let num = id.parse::<u64>().ok()?;
        self.state
            .lock()
            .unwrap()
            .downloads
            .get(&num)
            .and_then(|d| d.filename.clone())
    }

    pub(super) async fn wait_for_url(
        &self,
        url: &str,
        timeout: Duration,
        stop: &CancellationToken,
    ) -> Result<ExtensionDownloadInfo, ToolError> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let _ = self.synchronize().await;
            {
                let state = self.state.lock().unwrap();
                if let Some(reason) = &state.disconnected {
                    return Err(failed(reason));
                }
                if let Some(found) = state.downloads.values().find(|d| {
                    let matches =
                        d.url.as_deref() == Some(url) || d.final_url.as_deref() == Some(url);
                    matches && matches!(d.state.as_deref(), Some("complete" | "interrupted"))
                }) {
                    if found.state.as_deref() == Some("interrupted") {
                        return Err(failed(format!(
                            "Download interrupted: {}",
                            found.error.as_deref().unwrap_or("unknown")
                        )));
                    }
                    return Ok(found.clone());
                }
            }
            if stop.is_cancelled() {
                return Err(failed("Download cancelled"));
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Err(failed(
                    "Timed out waiting for extension download to complete",
                ));
            }
            let wait = (deadline - now).min(Duration::from_millis(250));
            tokio::select! {
                _ = stop.cancelled() => return Err(failed("Download cancelled")),
                _ = self.changed.notified() => {}
                _ = tokio::time::sleep(wait) => {}
            }
        }
    }
}

impl MetadataOwner {
    pub(super) fn start(provider: Arc<ExtensionBrowserProvider>) -> Self {
        let state = Arc::new(Mutex::new(State::default()));
        let changed = Arc::new(Notify::new());
        let mut rx = provider.subscribe_events();
        let st = state.clone();
        let ch = changed.clone();
        let worker = tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(ExtensionProviderEvent::DownloadChanged(payload)) => {
                        if let Some(dl) = payload.get("download").and_then(|v| {
                            serde_json::from_value::<ExtensionDownloadInfo>(v.clone()).ok()
                        }) {
                            st.lock().unwrap().downloads.insert(dl.id, dl);
                        } else if let Some(delta) = payload.get("delta")
                            && let Some(id) = delta.get("id").and_then(Value::as_u64)
                        {
                            let mut guard = st.lock().unwrap();
                            let entry =
                                guard.downloads.entry(id).or_insert(ExtensionDownloadInfo {
                                    id,
                                    url: None,
                                    final_url: None,
                                    filename: None,
                                    mime: None,
                                    state: None,
                                    error: None,
                                    total_bytes: None,
                                    bytes_received: None,
                                    start_time: None,
                                    end_time: None,
                                });
                            if let Some(s) = delta.pointer("/state/current").and_then(Value::as_str)
                            {
                                entry.state = Some(s.to_owned());
                            }
                            if let Some(f) =
                                delta.pointer("/filename/current").and_then(Value::as_str)
                            {
                                entry.filename = Some(f.to_owned());
                            }
                            if let Some(e) = delta.pointer("/error/current").and_then(Value::as_str)
                            {
                                entry.error = Some(e.to_owned());
                            }
                        }
                        ch.notify_waiters();
                    }
                    Ok(ExtensionProviderEvent::Disconnected { reason }) => {
                        st.lock().unwrap().disconnected = Some(reason);
                        ch.notify_waiters();
                        break;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                        st.lock().unwrap().disconnected = Some("extension disconnected".into());
                        ch.notify_waiters();
                        break;
                    }
                    _ => {}
                }
            }
        });
        Self {
            metadata: Metadata {
                scope: uuid::Uuid::new_v4(),
                provider,
                state,
                changed,
            },
            worker,
        }
    }

    pub(super) fn metadata(&self) -> Metadata {
        self.metadata.clone()
    }

    pub(super) async fn close(&mut self) -> Result<(), ToolError> {
        self.worker.abort();
        Ok(())
    }
}

pub(super) struct Completion {
    metadata: Metadata,
    url: String,
    timeout: Duration,
}

impl Metadata {
    pub(super) fn completion(&self, url: String, timeout: Duration) -> Completion {
        Completion {
            metadata: self.clone(),
            url,
            timeout,
        }
    }
}

impl Completion {
    pub(super) async fn wait(
        &self,
        stop: &CancellationToken,
    ) -> Result<ExtensionDownloadInfo, ToolError> {
        self.metadata
            .wait_for_url(&self.url, self.timeout, stop)
            .await
    }
}
