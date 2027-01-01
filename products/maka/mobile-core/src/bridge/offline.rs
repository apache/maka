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

use super::{Bridge, State, error};
use crate::offline::{Access, Action, Owner, Routes, Task};
use serde_json::Value;

impl Bridge {
    pub(super) fn offline_access(&self, state: &State) -> Access {
        let mut routes = std::collections::BTreeMap::<Owner, Routes>::new();
        for host in state
            .profiles
            .values()
            .filter(|p| !state.revoked(p.root_id()))
        {
            let row = routes
                .entry(Owner {
                    root_id: host.root_id().into(),
                    peer: host.host_peer_id().into(),
                })
                .or_default();
            row.direct = Some(host.pairing_id().to_string());
            row.name = host.host_name().into();
        }
        let mut pending_enrollment = None;
        if let Some(server) = state.server.as_ref().filter(|s| !s.sync.denied()) {
            let enrollment = server.connection.enrollment_id();
            if let Some(directory) = state.directory() {
                for host in &directory.hosts {
                    if state.revoked(host.root_id.as_str()) {
                        continue;
                    }
                    if let Some(binding) =
                        super::consent::Scope::notification_binding(enrollment, host)
                    {
                        let row = routes
                            .entry(Owner {
                                root_id: host.root_id.as_str().into(),
                                peer: host.peer_id.to_string(),
                            })
                            .or_default();
                        row.server = Some((enrollment.to_string(), binding));
                        row.name = host.display_name.clone();
                    }
                }
            } else {
                pending_enrollment = Some(enrollment.to_string());
            }
        }
        Access {
            device: self.peer_id.to_string(),
            routes,
            pending_enrollment,
        }
    }

    pub(super) async fn offline(&self, task: Task) -> Result<Value, String> {
        let Some(keys) = crate::platform::platform().offline_keys() else {
            return Ok(Value::Null);
        };
        if let Task::Chat {
            session_id,
            action:
                Action::Recover {
                    operation_id,
                    root_id,
                },
            ..
        } = &task
        {
            let value = self
                .operations
                .journal
                .settled_value(*operation_id, root_id.clone(), "agent", "send")
                .await
                .map_err(error)?;
            if !value.is_some_and(|v| {
                v["sessionId"].as_str() == Some(session_id.as_str())
                    && matches!(v["kind"].as_str(), Some("queued" | "started" | "posted"))
            }) {
                return Ok(Value::Null);
            }
        }
        let _edit = if matches!(task, Task::Index) {
            Some(self.profile_edits.lock().await)
        } else {
            None
        };
        let mut guard = self.offline_io.clone().lock_owned().await;
        let (access, revision) = {
            let state = self.state.lock().await;
            (self.offline_access(&state), state.offline_revision)
        };
        let path = self
            .profile_path
            .parent()
            .expect("profile directory")
            .to_owned();
        let result = tokio::task::spawn_blocking(move || guard.run(&path, keys, access, task))
            .await
            .map_err(error)??;
        if self.state.lock().await.offline_revision != revision {
            return Err("Offline authorization changed".into());
        }
        Ok(result)
    }

    pub(super) async fn sync_offline(&self) {
        if self.offline(Task::Reconcile).await.is_err() {
            log::error!("Could not update offline authorization");
        }
    }
}
