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
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

#[derive(Default)]
struct State {
    downloads: HashMap<u64, ExtensionDownloadInfo>,
    needs_sync: bool,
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

enum MatchOutcome {
    Pending,
    Resolved(ExtensionDownloadInfo),
    Failed(String),
}

fn match_new_download(
    downloads: &HashMap<u64, ExtensionDownloadInfo>,
    baseline_ids: &HashSet<u64>,
    url: &str,
) -> MatchOutcome {
    let matches: Vec<&ExtensionDownloadInfo> = downloads
        .values()
        .filter(|d| !baseline_ids.contains(&d.id))
        .filter(|d| d.url.as_deref() == Some(url) || d.final_url.as_deref() == Some(url))
        .collect();
    if matches.len() > 1 {
        return MatchOutcome::Failed(
            "Multiple concurrent extension downloads matched this URL; cannot determine which completed"
                .into(),
        );
    }
    let Some(found) = matches.into_iter().next() else {
        return MatchOutcome::Pending;
    };
    match found.state.as_deref() {
        Some("complete") => MatchOutcome::Resolved(found.clone()),
        Some("interrupted") => MatchOutcome::Failed(format!(
            "Download interrupted: {}",
            found.error.as_deref().unwrap_or("unknown")
        )),
        _ => MatchOutcome::Pending,
    }
}

impl Metadata {
    pub(super) fn scope(&self) -> String {
        self.scope.to_string()
    }

    pub(super) async fn synchronize(&self) -> Result<(), ToolError> {
        let list = self
            .provider
            .list_downloads()
            .await
            .map_err(super::super::provider::extension_error)?;
        let mut state = self.state.lock().unwrap();
        for item in list {
            state.downloads.insert(item.id, item);
        }
        state.needs_sync = false;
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
        baseline_ids: &HashSet<u64>,
        timeout: Duration,
        stop: &CancellationToken,
    ) -> Result<ExtensionDownloadInfo, ToolError> {
        let deadline = tokio::time::Instant::now() + timeout;
        let mut first_check = true;
        loop {
            let should_sync = {
                let state = self.state.lock().unwrap();
                state.needs_sync
                    || first_check
                    || state
                        .downloads
                        .values()
                        .any(|d| !baseline_ids.contains(&d.id) && d.url.is_none())
            };
            first_check = false;
            if should_sync {
                let _ = self.synchronize().await;
            }
            {
                let state = self.state.lock().unwrap();
                if let Some(reason) = &state.disconnected {
                    return Err(failed(reason));
                }
                match match_new_download(&state.downloads, baseline_ids, url) {
                    MatchOutcome::Resolved(info) => return Ok(info),
                    MatchOutcome::Failed(msg) => return Err(failed(msg)),
                    MatchOutcome::Pending => {}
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
            // Wait primarily on extension downloads.changed events; fallback poll is slow (1s)
            // only to catch Chrome downloads that finish without emitting a delta with URL.
            let wait = (deadline - now).min(Duration::from_secs(1));
            let notified = self.changed.notified();
            tokio::select! {
                _ = stop.cancelled() => return Err(failed("Download cancelled")),
                _ = notified => {}
                _ = tokio::time::sleep(wait) => {
                    self.state.lock().unwrap().needs_sync = true;
                }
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
                        let mut guard = st.lock().unwrap();
                        if let Some(dl) = payload.get("download").and_then(|v| {
                            serde_json::from_value::<ExtensionDownloadInfo>(v.clone()).ok()
                        }) {
                            guard.downloads.insert(dl.id, dl);
                        } else if let Some(delta) = payload.get("delta")
                            && let Some(id) = delta.get("id").and_then(Value::as_u64)
                        {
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
                            if entry.url.is_none() {
                                guard.needs_sync = true;
                            }
                        } else {
                            guard.needs_sync = true;
                        }
                        drop(guard);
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
    baseline_ids: HashSet<u64>,
    timeout: Duration,
}

impl Metadata {
    pub(super) fn completion(&self, url: String, timeout: Duration) -> Completion {
        let baseline_ids = self
            .state
            .lock()
            .unwrap()
            .downloads
            .keys()
            .copied()
            .collect();
        Completion {
            metadata: self.clone(),
            url,
            baseline_ids,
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
            .wait_for_url(&self.url, &self.baseline_ids, self.timeout, stop)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dl(id: u64, url: &str, state: &str) -> ExtensionDownloadInfo {
        ExtensionDownloadInfo {
            id,
            url: Some(url.into()),
            final_url: None,
            filename: Some(format!("/tmp/file-{id}.txt")),
            mime: None,
            state: Some(state.into()),
            error: None,
            total_bytes: None,
            bytes_received: None,
            start_time: None,
            end_time: None,
        }
    }

    #[test]
    fn ignores_prior_baseline_downloads_and_resolves_only_new_match() {
        let mut downloads = HashMap::new();
        downloads.insert(10, dl(10, "https://example.test/a.txt", "complete"));
        let baseline: HashSet<u64> = [10].into_iter().collect();

        assert!(matches!(
            match_new_download(&downloads, &baseline, "https://example.test/a.txt"),
            MatchOutcome::Pending
        ));

        downloads.insert(11, dl(11, "https://example.test/a.txt", "complete"));
        match match_new_download(&downloads, &baseline, "https://example.test/a.txt") {
            MatchOutcome::Resolved(info) => assert_eq!(info.id, 11),
            _ => panic!("expected new download 11 to resolve"),
        }
    }

    #[test]
    fn rejects_ambiguous_concurrent_downloads_for_same_url() {
        let mut downloads = HashMap::new();
        downloads.insert(21, dl(21, "https://example.test/a.txt", "complete"));
        downloads.insert(22, dl(22, "https://example.test/a.txt", "in_progress"));
        let baseline = HashSet::new();

        match match_new_download(&downloads, &baseline, "https://example.test/a.txt") {
            MatchOutcome::Failed(msg) => assert!(msg.contains("Multiple concurrent")),
            _ => panic!("expected ambiguity failure"),
        }
    }
}
