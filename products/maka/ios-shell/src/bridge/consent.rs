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

use super::{ActiveHost, Authority, Bridge, State, error};
use maka_remote_client::{RootId, ServerHostEntry};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, io, path::Path};
use uuid::Uuid;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Scope {
    Direct(Uuid),
    Directory {
        enrollment: Uuid,
        authorization: Uuid,
        peer: String,
    },
}

impl Scope {
    pub(super) fn notification_binding(enrollment: Uuid, host: &ServerHostEntry) -> Option<String> {
        let scope = Self::directory(enrollment, host)?;
        // Don't expose directory identities in system notification identifiers.
        let bytes =
            serde_json::to_vec(&(host.root_id.as_str(), scope)).expect("serializable scope");
        Some(format!("server-{}", hex::encode(Sha256::digest(bytes))))
    }

    fn directory(enrollment: Uuid, host: &ServerHostEntry) -> Option<Self> {
        let authorization = Uuid::parse_str(host.authorization_id.as_deref()?).ok()?;
        (!authorization.is_nil()).then(|| Self::Directory {
            enrollment,
            authorization,
            peer: host.peer_id.to_string(),
        })
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Basis {
    connection_id: String,
    revision: u64,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Grant {
    scope: Scope,
    basis: Basis,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Change {
    root_id: RootId,
    generation: u64,
    basis: Option<Basis>,
}

pub(super) fn load(path: &Path) -> Result<BTreeMap<String, Grant>, String> {
    match std::fs::read(path) {
        Ok(data) => serde_json::from_slice(&data).map_err(error),
        Err(cause) if cause.kind() == io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(cause) => Err(error(cause)),
    }
}

impl State {
    pub(super) fn dictation_scope(&self, root: &str, authority: Authority) -> Option<Scope> {
        match authority {
            Authority::Independent => Some(Scope::Direct(self.profiles.get(root)?.pairing_id())),
            Authority::Server => Scope::directory(
                self.server.as_ref()?.connection.enrollment_id(),
                self.directory_host(root)?,
            ),
        }
    }

    pub(super) fn dictation_choice(&self, root: &str, active: &ActiveHost) -> Option<&Basis> {
        let scope = active.dictation_scope.as_ref()?;
        self.grants
            .get(root)
            .filter(|grant| &grant.scope == scope)
            .map(|grant| &grant.basis)
    }

    #[cfg(any(target_os = "ios", test))]
    pub(super) fn dictation_target(
        &self,
        root: &str,
        generation: u64,
        connection: &str,
        revision: u64,
    ) -> Result<&ActiveHost, &'static str> {
        self.current(root, generation)
            .filter(|active| {
                self.dictation_choice(root, active).is_some_and(|basis| {
                    basis.connection_id == connection && basis.revision == revision
                })
            })
            .ok_or("unavailable")
    }
}

impl Bridge {
    pub(super) async fn set_dictation(&self, change: Change) -> Result<Value, String> {
        let _edit = self.profile_edits.lock().await;
        let root = change.root_id.as_str();
        let next = {
            let state = self.state.lock().await;
            let scope = state
                .current(root, change.generation)
                .and_then(|active| active.dictation_scope.clone())
                .ok_or("Dictation authorization changed")?;
            let mut next = state.grants.clone();
            next.retain(|key, grant| match &grant.scope {
                Scope::Direct(id) => state
                    .profiles
                    .get(key)
                    .is_some_and(|host| host.pairing_id() == *id),
                Scope::Directory { enrollment, .. } => {
                    state.server.as_ref().is_some_and(|server| {
                        server.connection.enrollment_id() == *enrollment
                            && !server.revoked.contains(key)
                    })
                }
            });
            match change.basis {
                Some(basis) => {
                    next.insert(root.to_owned(), Grant { scope, basis });
                }
                None => {
                    next.remove(root);
                }
            }
            next
        };
        let path = self.dictation_path.clone();
        let next = tokio::task::spawn_blocking(move || {
            let mut file =
                tempfile::NamedTempFile::new_in(path.parent().unwrap()).map_err(error)?;
            serde_json::to_writer(&mut file, &next).map_err(error)?;
            file.as_file().sync_all().map_err(error)?;
            file.persist(path).map_err(error)?;
            Ok::<_, String>(next)
        })
        .await
        .map_err(error)??;
        let mut state = self.state.lock().await;
        state.grants = next;
        if let Some(active) = state.connections.get_mut(root) {
            active.dictation.cancel();
            active.dictation = active.retired.child_token();
        }
        let snapshot = self.snapshot(&state);
        self.emit("ios.hostState", snapshot.clone());
        Ok(snapshot)
    }

    #[cfg(any(target_os = "ios", test))]
    pub(super) async fn verify_dictation(
        &self,
        root: &str,
        generation: u64,
        connection: &str,
        revision: u64,
    ) -> Result<(), &'static str> {
        let (server, scope) = {
            let _edit = self.profile_edits.lock().await;
            let state = self.state.lock().await;
            let active = state.dictation_target(root, generation, connection, revision)?;
            if active.authority == Authority::Independent {
                return Ok(());
            }
            let server = &state.server.as_ref().unwrap().connection;
            (server.clone(), state.grants[root].scope.clone())
        };
        let snapshot = server.snapshot().await.map_err(|_| "unavailable")?;
        let peer = self.identity.public_key().to_string();
        if snapshot.revoked_peers.iter().any(|id| id.as_str() == peer)
            || !snapshot
                .devices
                .iter()
                .any(|device| device.peer_id.as_str() == peer && device.revoked_at_ms.is_none())
            || snapshot
                .revoked_hosts
                .iter()
                .any(|host| host.root_id.as_str() == root)
            || !snapshot.hosts.iter().any(|host| {
                host.root_id.as_str() == root
                    && host.revoked_at_ms.is_none()
                    && Scope::directory(server.enrollment_id(), host).as_ref() == Some(&scope)
            })
        {
            return Err("unavailable");
        }
        Ok(())
    }
}
