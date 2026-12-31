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

use super::*;
use std::sync::atomic::AtomicBool;
use tokio::time::{Instant as Deadline, timeout_at};

#[derive(Clone, PartialEq)]
pub(super) struct Binding {
    pub(super) root: String,
    peer: String,
    pairing: uuid::Uuid,
    generation: Option<u64>,
}

pub(super) struct Head {
    binding: Binding,
    page: Value,
}

impl State {
    // Directory membership needs a fresh authorization check. Never bypass it
    // with a saved route, or refresh an ephemeral WebSocket.
    fn refresh_binding(&self, profile: &HostProfile) -> Option<Binding> {
        let root = profile.root_id();
        let peer = profile.host_peer_id();
        if self.revoked(root)
            || self.directory_host(root).is_some()
            || self
                .server
                .as_ref()
                .is_some_and(|s| !matches!(s.sync, DirectorySync::Ready(_)))
            || self.reconnect_paused(root, peer)
            || !matches!(
                self.admissions.get(root),
                None | Some(Admission::Error {
                    can_retry: true,
                    ..
                })
            )
        {
            return None;
        }
        let generation = match self.connections.get(root) {
            Some(active)
                if active.authority == Authority::Independent
                    && active.info["transport"] == "quic"
                    && active.info["endpoints"]
                        .as_array()?
                        .iter()
                        .any(|e| e == "agent") =>
            {
                Some(active.id)
            }
            Some(_) => return None,
            None if profile.relays().is_empty() => return None,
            None => None,
        };
        Some(Binding {
            root: root.into(),
            peer: peer.into(),
            pairing: profile.pairing_id(),
            generation,
        })
    }

    fn matches_binding(&self, binding: &Binding) -> bool {
        self.profiles
            .get(&binding.root)
            .and_then(|profile| self.refresh_binding(profile))
            .as_ref()
            == Some(binding)
    }

    pub(super) fn take_session_head(&mut self) -> Value {
        let heads = std::mem::take(&mut self.refreshed);
        Value::Array(
            heads
                .into_values()
                .filter_map(|Head { binding, page }| {
                    self.matches_binding(&binding).then(|| {
                        json!({
                            "rootId": binding.root, "peerId": binding.peer,
                            "generation": binding.generation, "page": page
                        })
                    })
                })
                .collect(),
        )
    }

    pub(super) fn refresh_targets(&mut self) -> Vec<Binding> {
        let mut targets: Vec<_> = self
            .profiles
            .values()
            .filter_map(|p| self.refresh_binding(p))
            .collect();
        // Connected Hosts get the first opportunity; rotating the start makes
        // progress through larger fleets across system-granted windows.
        targets.sort_by_key(|b| b.generation.is_none());
        if !targets.is_empty() {
            let start = self.refresh_cursor % targets.len();
            targets.rotate_left(start);
            self.refresh_cursor = (start + targets.len().min(12)) % targets.len();
            targets.truncate(12);
        }
        targets
    }

    pub(super) fn has_refresh_target(&self) -> bool {
        self.profiles
            .values()
            .any(|p| self.refresh_binding(p).is_some())
    }
}

impl Bridge {
    pub async fn refresh_all(self: &Arc<Self>, cancel: &CancellationToken) -> bool {
        let any = Arc::new(AtomicBool::new(false));
        let completed = any.clone();
        let mut tasks = tokio::task::JoinSet::new();
        let work = async {
            let targets = self.state.lock().await.refresh_targets();
            let mut targets = targets.into_iter();
            loop {
                while tasks.len() < 4 {
                    let Some(binding) = targets.next() else { break };
                    let bridge = self.clone();
                    let cancel = cancel.clone();
                    let completed = completed.clone();
                    tasks.spawn(async move {
                        if bridge.refresh_head(binding, &cancel).await.is_ok() {
                            completed.store(true, Ordering::Relaxed);
                        }
                    });
                }
                if tasks.is_empty() {
                    break;
                }
                if let Some(Err(cause)) = tasks.join_next().await {
                    log::error!("background refresh worker failed: {cause}");
                }
            }
        };
        let _ =
            tokio::time::timeout(Duration::from_secs(20), cancel.run_until_cancelled(work)).await;
        // iOS may suspend us immediately after native completion.
        tasks.shutdown().await;
        any.load(Ordering::Relaxed)
    }

    pub(super) async fn background_dial(
        &self,
        mut trace: Trace,
        deadline: Deadline,
        dial: impl Future<Output = Result<RemoteHostConnection, RemoteClientError>>,
    ) -> Result<RemoteHostConnection, RemoteClientError> {
        if trace.epoch != 0 {
            trace.context["backgroundRemainingMs"] = json!(
                deadline
                    .saturating_duration_since(Deadline::now())
                    .as_millis()
            );
        }
        self.dial(&mut trace, DialStage::Endpoint, async {
            timeout_at(deadline, dial)
                .await
                .map_err(|_| std::io::Error::from(ErrorKind::TimedOut))?
        })
        .await
    }

    async fn refresh_head(
        &self,
        binding: Binding,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        // Share one deadline across setup, dial and delivery. Only the dial's
        // timeout belongs inside DialStage::observe; a stalled query isn't a dial failure.
        let deadline = Deadline::now() + Duration::from_secs(5);
        let (calls, profile, credential) = {
            let state = timeout_at(deadline, self.state.lock())
                .await
                .map_err(error)?;
            if !state.matches_binding(&binding) {
                return Err("pairing changed".into());
            }
            let profile = state
                .profiles
                .get(&binding.root)
                .expect("validated pairing");
            let calls = if binding.generation.is_some() {
                Some(
                    self.fleet
                        .remote_calls(&binding.root.parse().map_err(error)?)
                        .map_err(error)?,
                )
            } else {
                None
            };
            (
                calls,
                profile.clone(),
                state.credentials.get(profile.root_id()).cloned(),
            )
        };
        // A one-shot dial must not install an admission, replay mutations or
        // leave a monitor behind when the system cancels the task.
        let input = json!({"kind":null,"filter":"all","includeArchived":false,"rootsOnly":true,
            "scope":{"kind":"all"},"titleQuery":"","position":{"kind":"start"}});
        let (calls, one_shot) = match calls {
            Some(calls) => (calls, None),
            None => {
                let connection = self
                    .background_dial(
                        self.trace("background", &binding.root)
                            .named(profile.host_name())
                            .peer(profile.host_peer_id())
                            .candidates(profile.relays(), profile.direct_endpoints()),
                        deadline,
                        profile.reconnect(
                            &self.identity,
                            credential.as_deref().map(RelayCredential::authorization),
                        ),
                    )
                    .await
                    .map_err(error)?;
                (connection.call_handle(), Some(connection))
            }
        };
        timeout_at(deadline, async {
            let result = calls.query("agent", "list", input).await;
            if let Some(connection) = one_shot {
                // Do not let a stalled close hide an already completed query.
                if let Ok(Err(_cause)) =
                    tokio::time::timeout(Duration::from_millis(250), connection.close()).await
                {
                    log::warn!("background Host close failed");
                }
            }
            let page = result.map_err(error)?;
            if page["revision"].as_str().is_none_or(str::is_empty)
                || !page["sessions"].as_array().is_some_and(|rows| {
                    rows.len() <= 32 && rows.iter().all(|row| row["id"].is_string())
                })
            {
                return Err("invalid session head".into());
            }
            let mut state = self.state.lock().await;
            if cancel.is_cancelled() || !state.matches_binding(&binding) {
                return Err("pairing changed or refresh cancelled".into());
            }
            // At most one page per target, with a fixed process-wide cap.
            if state.refreshed.len() == 12 && !state.refreshed.contains_key(&binding.root) {
                let first = state.refreshed.keys().next().unwrap().clone();
                state.refreshed.remove(&first);
            }
            state
                .refreshed
                .insert(binding.root.clone(), Head { binding, page });
            Ok(())
        })
        .await
        .map_err(error)?
    }
}
