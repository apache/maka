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

use super::send::NativeMutation;
use super::*;
use maka_agent_facts::durable::UnixMillis;
use maka_agent_state::session_groups::{SessionGroupRecord, SessionGroupStore};

fn normalize_group_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }
    Some(trimmed.to_owned())
}

fn wire_group(record: SessionGroupRecord) -> SessionGroup {
    SessionGroup {
        id: record.id,
        name: record.name,
        created_at: record.created_at,
        updated_at: record.updated_at,
    }
}

impl Owner {
    fn session_group_store(&self) -> Result<SessionGroupStore, String> {
        Ok(SessionGroupStore::new(
            self.store
                .data_writer()
                .map_err(|error| error.to_string())?,
            self.run_owner(),
        ))
    }

    pub(crate) async fn session_groups(&self) -> Result<SessionGroupsView, String> {
        let snapshot = self
            .session_group_store()?
            .list()
            .await
            .map_err(|error| error.to_string())?;
        Ok(SessionGroupsView {
            revision: snapshot.revision,
            groups: snapshot.groups.into_iter().map(wire_group).collect(),
        })
    }

    pub(crate) async fn change_session_group(
        &self,
        input: SessionGroupChange,
        scope: &maka_capabilities::call::Scope,
    ) -> Result<NativeMutation<SessionGroupResult>, String> {
        if self.stop.is_cancelled() || scope.cancellation.is_cancelled() {
            return Err("agent_session_groups_unavailable".into());
        }
        let store = self.session_group_store()?;
        let now_u64 = now();
        let at = UnixMillis(i64::try_from(now_u64).map_err(|_| "agent_clock_invalid")?);
        match input {
            SessionGroupChange::Create { name } => {
                let Some(name) = normalize_group_name(&name) else {
                    return Ok(NativeMutation::Returned(SessionGroupResult::Invalid));
                };
                let id = uuid::Uuid::new_v4().to_string();
                let change = store.prepare_create(id.clone(), name.clone(), at);
                Ok(NativeMutation::Commit {
                    value: SessionGroupResult::Group {
                        group: SessionGroup {
                            id,
                            name,
                            created_at: now_u64,
                            updated_at: now_u64,
                        },
                    },
                    change,
                })
            }
            SessionGroupChange::Rename { group_id, name } => {
                let Some(name) = normalize_group_name(&name) else {
                    return Ok(NativeMutation::Returned(SessionGroupResult::Invalid));
                };
                let Some(existing) = store
                    .get(&group_id)
                    .await
                    .map_err(|error| error.to_string())?
                else {
                    return Ok(NativeMutation::Returned(SessionGroupResult::NotFound));
                };
                if existing.name == name {
                    return Ok(NativeMutation::Returned(SessionGroupResult::Group {
                        group: wire_group(existing),
                    }));
                }
                let change = store.prepare_rename(group_id.clone(), name.clone(), at);
                Ok(NativeMutation::Commit {
                    value: SessionGroupResult::Group {
                        group: SessionGroup {
                            id: existing.id,
                            name,
                            created_at: existing.created_at,
                            updated_at: now_u64,
                        },
                    },
                    change,
                })
            }
            SessionGroupChange::Delete { group_id } => {
                let Some(_) = store
                    .get(&group_id)
                    .await
                    .map_err(|error| error.to_string())?
                else {
                    return Ok(NativeMutation::Returned(SessionGroupResult::NotFound));
                };
                let change = store.prepare_delete(group_id.clone());
                Ok(NativeMutation::Commit {
                    value: SessionGroupResult::Deleted { group_id },
                    change,
                })
            }
            SessionGroupChange::AssignSession {
                session_id,
                group_id,
            } => {
                if !self.owns(&session_id) {
                    return Ok(NativeMutation::Returned(SessionGroupResult::NotFound));
                }
                let Some(record) = self
                    .canonical_catalog()?
                    .record(&session_id)
                    .await
                    .map_err(|error| error.to_string())?
                else {
                    return Ok(NativeMutation::Returned(SessionGroupResult::NotFound));
                };
                if let Some(target_group_id) = &group_id {
                    if record.metadata.archived {
                        return Ok(NativeMutation::Returned(SessionGroupResult::Invalid));
                    }
                    if store
                        .get(target_group_id)
                        .await
                        .map_err(|error| error.to_string())?
                        .is_none()
                    {
                        return Ok(NativeMutation::Returned(SessionGroupResult::NotFound));
                    }
                }
                let change = store.prepare_assign_session(session_id.clone(), group_id.clone(), at);
                Ok(NativeMutation::Commit {
                    value: SessionGroupResult::SessionUpdated {
                        session_id,
                        group_id,
                    },
                    change,
                })
            }
        }
    }
}
