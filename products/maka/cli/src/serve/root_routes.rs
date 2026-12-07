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

use maka_agent_api::contract::cross_root::{DELIVER, ENDPOINT, LIST, READ};
use maka_host_runtime::application::{
    Attachments, PeerRootSummary, RootCallError, RootIngressGrant, RootRouter,
    host::{Client, PeerId},
    transport::wire::Reply,
};
use maka_plugin_core::operation::{OperationCleanup, OperationOutcome, OperationResult, Receipt};
use maka_remote_pairing::directory::{RevokedHost, ServerHostEntry};
use maka_remote_transport::PeerEndpoint;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    pin::Pin,
    sync::{Arc, RwLock},
};
use tokio::sync::broadcast;
use uuid::Uuid;

#[derive(Clone)]
struct HostRoute {
    peer: PeerId,
    name: String,
    online: bool,
    revision: u64,
}

pub(crate) struct DirectoryRouter {
    hosts: RwLock<BTreeMap<String, HostRoute>>,
    dialer: RwLock<Option<Arc<PeerEndpoint>>>,
    online_tx: broadcast::Sender<String>,
}

impl Default for DirectoryRouter {
    fn default() -> Self {
        let (online_tx, _) = broadcast::channel(64);
        Self {
            hosts: RwLock::new(BTreeMap::new()),
            dialer: RwLock::new(None),
            online_tx,
        }
    }
}

impl DirectoryRouter {
    pub(super) fn replace_hosts(
        &self,
        local_root: &str,
        hosts: Vec<ServerHostEntry>,
        revoked_hosts: &[RevokedHost],
        revoked: &BTreeSet<PeerId>,
    ) -> Result<BTreeMap<PeerId, String>, String> {
        let revoked_roots: BTreeSet<_> = revoked_hosts.iter().map(|host| &host.root_id).collect();
        let mut routes = BTreeMap::new();
        for host in hosts {
            if host.root_id.as_str() == local_root
                || host.revoked_at_ms.is_some()
                || revoked_roots.contains(&host.root_id)
            {
                continue;
            }
            let peer = PeerId::new(host.peer_id.into()).map_err(|error| error.to_string())?;
            if !revoked.contains(&peer) {
                routes.insert(
                    String::from(host.root_id),
                    HostRoute {
                        peer,
                        name: host.display_name,
                        online: host.online,
                        revision: host.revision,
                    },
                );
            }
        }
        let grants = routes
            .iter()
            .map(|(root, route)| (route.peer.clone(), root.clone()))
            .collect();
        let newly_online: Vec<String> = {
            let mut guard = self.hosts.write().unwrap();
            let woke = routes
                .iter()
                .filter(|(root, next)| {
                    next.online
                        && !guard
                            .get(*root)
                            .is_some_and(|prev| prev.online && prev.revision == next.revision)
                })
                .map(|(root, _)| root.clone())
                .collect();
            *guard = routes;
            woke
        };
        for root in newly_online {
            let _ = self.online_tx.send(root);
        }
        Ok(grants)
    }

    pub(super) fn remove_peers(&self, revoked: &[PeerId]) {
        self.hosts
            .write()
            .unwrap()
            .retain(|_, route| !revoked.contains(&route.peer));
    }

    pub(super) fn clear_hosts(&self) {
        self.hosts.write().unwrap().clear();
    }

    pub(super) fn set_dialer(&self, dialer: Option<Arc<PeerEndpoint>>) {
        *self.dialer.write().unwrap() = dialer;
    }

    pub(super) async fn network_change(&self) {
        let dialer = self.dialer.read().unwrap().clone();
        if let Some(dialer) = dialer {
            dialer.network_change().await;
        }
    }
}

impl RootRouter for DirectoryRouter {
    fn ingress_grant(&self) -> Option<RootIngressGrant> {
        Some(RootIngressGrant {
            endpoint: ENDPOINT,
            methods: &[DELIVER, READ, LIST],
        })
    }

    fn peers(&self) -> Vec<PeerRootSummary> {
        self.hosts
            .read()
            .unwrap()
            .iter()
            .map(|(root_id, route)| PeerRootSummary {
                root_id: root_id.clone(),
                name: route.name.clone(),
                online: route.online,
            })
            .collect()
    }

    fn subscribe_online(&self) -> Option<broadcast::Receiver<String>> {
        Some(self.online_tx.subscribe())
    }

    fn call<'a>(
        &'a self,
        root: &'a str,
        endpoint: &'a str,
        method: &'a str,
        input: Value,
        attachments: Attachments,
        mutation: Option<Uuid>,
    ) -> Pin<Box<dyn Future<Output = Result<Value, RootCallError>> + Send + 'a>> {
        Box::pin(async move {
            let peer = self
                .hosts
                .read()
                .unwrap()
                .get(root)
                .map(|route| route.peer.clone())
                .ok_or_else(|| {
                    RootCallError::Unavailable(format!(
                        "Root {root} is absent from the enrolled directory"
                    ))
                })?;
            let dialer = self.dialer.read().unwrap().clone().ok_or_else(|| {
                RootCallError::Unavailable("enrolled Host transport is starting".into())
            })?;
            let key = maka_remote_pairing::parse_peer_id(peer.as_str())
                .map_err(|e| RootCallError::Rejected(e.to_string()))?;
            let connection = dialer
                .connect(&key)
                .await
                .map_err(|e| RootCallError::Unavailable(e.to_string()))?;
            let result = async {
                let mut client = connection
                    .connect_client()
                    .await
                    .map_err(|e| RootCallError::Unavailable(e.to_string()))?;
                let still_authorized = self
                    .hosts
                    .read()
                    .unwrap()
                    .get(root)
                    .is_some_and(|route| route.peer == peer);
                let result = if !still_authorized {
                    Err(RootCallError::Unavailable(format!(
                        "Root {root} is absent from the enrolled directory"
                    )))
                } else if client.source().state_domain == root {
                    call(&client, endpoint, method, input, attachments, mutation).await
                } else {
                    Err(RootCallError::Rejected(format!(
                        "authenticated target did not publish Root {root}"
                    )))
                };
                let cleanup = client.close().await.map_err(RootCallError::Unavailable);
                let value = result?;
                cleanup?;
                Ok(value)
            }
            .await;
            connection.close();
            result
        })
    }
}

async fn call(
    client: &Client,
    endpoint: &str,
    method: &str,
    input: Value,
    attachments: Attachments,
    mutation: Option<Uuid>,
) -> Result<Value, RootCallError> {
    let mut call = client
        .call_with_id(
            endpoint,
            method.into(),
            input,
            attachments,
            mutation.unwrap_or_else(Uuid::new_v4),
        )
        .await
        .map_err(RootCallError::Unavailable)?;
    call.start().await.map_err(RootCallError::Unavailable)?;
    let first = call.receive().await.map_err(RootCallError::Unavailable)?;
    let reply = if mutation.is_some() && matches!(first, Reply::Prepared { .. }) {
        call.confirm(json!({"source":"enrolled_root"}))
            .await
            .map_err(RootCallError::Unavailable)?
    } else {
        first
    };
    match reply {
        Reply::Finished { result, cleanup } if mutation.is_none() => {
            cleanup.map_err(RootCallError::Unavailable)?;
            result.map_err(RootCallError::Rejected)
        }
        Reply::Mutation { reply, cleanup } => {
            cleanup.map_err(RootCallError::Unavailable)?;
            match reply.receipt {
                Receipt::Recorded {
                    outcome: OperationOutcome::Returned { result },
                    cleanup: OperationCleanup::Confirmed,
                } => match result {
                    OperationResult::Success { value } => Ok(value),
                    OperationResult::Failure { diagnostic } => {
                        Err(RootCallError::Rejected(diagnostic))
                    }
                },
                receipt => Err(RootCallError::Unavailable(format!(
                    "unsettled Root call: {receipt:?}"
                ))),
            }
        }
        Reply::Aborted { reason, cleanup } => {
            cleanup.map_err(RootCallError::Unavailable)?;
            Err(RootCallError::Rejected(reason))
        }
        reply => Err(RootCallError::Unavailable(format!(
            "unexpected Root reply: {reply:?}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_remote_pairing::DeviceIdentity;
    use maka_remote_pairing::directory::RegisteredRootId;

    #[tokio::test]
    async fn replace_hosts_emits_online_on_reconnect_revision_bump_without_spurious_wakes() {
        let router = DirectoryRouter::default();
        let mut rx = router.subscribe_online().unwrap();
        let root_b: RegisteredRootId = "bb".repeat(32).parse().unwrap();
        let root_c: RegisteredRootId = "cc".repeat(32).parse().unwrap();
        let key_b = DeviceIdentity::generate().unwrap().public_key().to_string();
        let key_c = DeviceIdentity::generate().unwrap().public_key().to_string();
        let entry_b = ServerHostEntry {
            root_id: root_b.clone(),
            peer_id: key_b.try_into().unwrap(),
            display_name: "Host B".into(),
            relay_urls: Vec::new(),
            capabilities: Vec::new(),
            last_heartbeat_at_ms: Some(1),
            joined_at_ms: 1,
            revoked_at_ms: None,
            revision: 1,
            online: true,
        };
        let entry_c = ServerHostEntry {
            root_id: root_c.clone(),
            peer_id: key_c.try_into().unwrap(),
            display_name: "Host C".into(),
            relay_urls: Vec::new(),
            capabilities: Vec::new(),
            last_heartbeat_at_ms: Some(1),
            joined_at_ms: 1,
            revoked_at_ms: None,
            revision: 1,
            online: true,
        };
        router
            .replace_hosts(
                "local",
                vec![entry_b.clone(), entry_c.clone()],
                &[],
                &BTreeSet::new(),
            )
            .unwrap();
        let initial: BTreeSet<String> = [rx.try_recv().unwrap(), rx.try_recv().unwrap()].into();
        assert_eq!(
            initial,
            BTreeSet::from([root_b.to_string(), root_c.to_string()])
        );
        assert!(rx.try_recv().is_err());

        // Host B flaps offline -> online between Host A's snapshots (online stays true, revision bumps).
        let mut reconnected_b = entry_b;
        reconnected_b.revision = 4;
        router
            .replace_hosts("local", vec![reconnected_b, entry_c], &[], &BTreeSet::new())
            .unwrap();
        assert_eq!(rx.try_recv().unwrap(), root_b.as_str());
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn revoked_directory_hosts_lose_both_deliver_and_read_routes() {
        let router = DirectoryRouter::default();
        let root: RegisteredRootId = "ab".repeat(32).parse().unwrap();
        let key = DeviceIdentity::generate().unwrap().public_key().to_string();
        let entry = ServerHostEntry {
            root_id: root.clone(),
            peer_id: key.try_into().unwrap(),
            display_name: "Remote".into(),
            relay_urls: Vec::new(),
            capabilities: Vec::new(),
            last_heartbeat_at_ms: Some(1),
            joined_at_ms: 1,
            revoked_at_ms: None,
            revision: 1,
            online: true,
        };
        let tombstone = RevokedHost {
            root_id: root.clone(),
            peer_id: entry.peer_id.clone(),
            revoked_at_ms: 2,
            revision: 2,
        };
        for tombstone_only in [false, true] {
            let grants = router
                .replace_hosts("local", vec![entry.clone()], &[], &BTreeSet::new())
                .unwrap();
            assert_eq!(grants.values().next().unwrap(), root.as_str());
            let mut revoked_entry = entry.clone();
            let revoked_hosts = if tombstone_only {
                std::slice::from_ref(&tombstone)
            } else {
                revoked_entry.revoked_at_ms = Some(2);
                &[]
            };
            let grants = router
                .replace_hosts(
                    "local",
                    vec![revoked_entry],
                    revoked_hosts,
                    &BTreeSet::new(),
                )
                .unwrap();
            assert!(grants.is_empty());
            for method in [DELIVER, READ, LIST] {
                let error = router
                    .call(
                        root.as_str(),
                        ENDPOINT,
                        method,
                        Value::Null,
                        Attachments::new(),
                        None,
                    )
                    .await
                    .unwrap_err();
                assert!(matches!(error, RootCallError::Unavailable(message)
                    if message == format!("Root {root} is absent from the enrolled directory")));
            }
        }
    }
}
