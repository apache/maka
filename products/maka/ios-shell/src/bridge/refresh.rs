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

#[cfg(target_os = "ios")]
mod ios;
#[cfg(target_os = "ios")]
pub(crate) use ios::install;

#[derive(PartialEq)]
struct Binding {
    root: String,
    peer: String,
    pairing: uuid::Uuid,
    generation: Option<u64>,
}

pub(super) struct Head {
    binding: Binding,
    page: Value,
    cancel: CancellationToken,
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
        let Some(Head {
            binding,
            page,
            cancel,
        }) = self.refreshed.take()
        else {
            return Value::Null;
        };
        if cancel.is_cancelled() || !self.matches_binding(&binding) {
            return Value::Null;
        }
        json!({"rootId": binding.root, "peerId": binding.peer, "generation": binding.generation, "page": page})
    }

    #[cfg(any(target_os = "ios", test))]
    fn refresh_target(&self) -> Option<(&HostProfile, Binding)> {
        self.profiles
            .values()
            .filter_map(|p| Some((p, self.refresh_binding(p)?)))
            .max_by_key(|(_, b)| b.generation)
    }
}

#[cfg(any(target_os = "ios", test))]
impl Bridge {
    pub(super) async fn refresh_head(&self, cancel: &CancellationToken) -> Result<(), String> {
        let (binding, calls, profile, credential) = {
            let state = self.state.lock().await;
            let (profile, binding) = state.refresh_target().ok_or("no eligible pairing")?;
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
                binding,
                calls,
                profile.clone(),
                state.credentials.get(profile.root_id()).cloned(),
            )
        };
        // A one-shot dial must not install an admission, replay mutations or
        // leave a monitor behind when the system cancels the task.
        let input = json!({"kind":null,"filter":"all","includeArchived":false,"rootsOnly":true,
            "scope":{"kind":"all"},"titleQuery":"","position":{"kind":"start"}});
        let page = if let Some(calls) = calls {
            calls.query("agent", "list", input).await.map_err(error)?
        } else {
            let connection = profile
                .reconnect(
                    &self.identity,
                    credential.as_deref().map(RelayCredential::authorization),
                )
                .await
                .map_err(error)?;
            let result = connection.query("agent", "list", input).await;
            connection.close().await.map_err(error)?;
            result.map_err(error)?
        };
        if page["revision"].as_str().is_none_or(str::is_empty)
            || !page["sessions"].as_array().is_some_and(|rows| {
                rows.len() <= 32 && rows.iter().all(|row| row["id"].is_string())
            })
        {
            return Err("invalid session head".into());
        }
        let mut state = self.state.lock().await;
        if !state.matches_binding(&binding) {
            return Err("pairing changed".into());
        }
        state.refreshed = Some(Head {
            binding,
            page,
            cancel: cancel.clone(),
        });
        Ok(())
    }
}
