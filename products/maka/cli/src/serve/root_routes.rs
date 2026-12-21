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
    Attachments, PeerRootSummary, RootCallError, RootIngressGrant, RootRouter, RootStream,
    host::{PeerId, call_root_client, open_root_stream, remote_access::PathSource},
};
use maka_remote_pairing::RelayEndpoint;
use maka_remote_pairing::directory::{RevokedHost, ServerHostEntry};
use maka_remote_transport::{PeerConnection, PeerEndpoint};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    pin::Pin,
    sync::{
        Arc, RwLock,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::sync::broadcast;
use uuid::Uuid;

#[derive(Clone)]
struct HostRoute {
    relay_urls: Vec<RelayEndpoint>,
    peer: PeerId,
    name: String,
    online: bool,
    revision: u64,
}

struct Dialer {
    endpoint: Arc<PeerEndpoint>,
    generation: u64,
}

#[derive(Clone, PartialEq, Eq)]
struct RouteKey {
    peer: PeerId,
    relay: RelayEndpoint,
    dialer_gen: u64,
}

#[derive(Clone)]
struct CachedConnection {
    id: u64,
    key: RouteKey,
    connection: PeerConnection,
}

pub(crate) struct DirectoryRouter {
    hosts: RwLock<BTreeMap<String, HostRoute>>,
    dialers: RwLock<BTreeMap<PathSource, Dialer>>,
    dialer_gen: AtomicU64,
    next_conn_id: AtomicU64,
    connections: RwLock<BTreeMap<String, CachedConnection>>,
    connect_locks: std::sync::Mutex<BTreeMap<String, Arc<tokio::sync::Mutex<()>>>>,
    online_tx: broadcast::Sender<String>,
}

impl Default for DirectoryRouter {
    fn default() -> Self {
        let (online_tx, _) = broadcast::channel(64);
        Self {
            hosts: RwLock::new(BTreeMap::new()),
            dialers: RwLock::default(),
            dialer_gen: AtomicU64::new(0),
            next_conn_id: AtomicU64::new(1),
            connections: RwLock::new(BTreeMap::new()),
            connect_locks: std::sync::Mutex::new(BTreeMap::new()),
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
                        relay_urls: host.relay_urls,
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
            let evicted: Vec<PeerConnection> = {
                let dialers = self.dialers.read().unwrap();
                let mut conns = self.connections.write().unwrap();
                let mut removed = Vec::new();
                conns.retain(|root, cached| {
                    let keep = routes
                        .get(root)
                        .and_then(|host| Self::select(host, &dialers))
                        .is_some_and(|(key, _)| key == cached.key);
                    if !keep {
                        removed.push(cached.connection.clone());
                    }
                    keep
                });
                removed
            };
            *guard = routes;
            drop(guard);
            for conn in evicted {
                conn.close();
            }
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
        let evicted: Vec<PeerConnection> = {
            let mut conns = self.connections.write().unwrap();
            let mut removed = Vec::new();
            conns.retain(|_, cached| {
                let keep = !revoked.contains(&cached.key.peer);
                if !keep {
                    removed.push(cached.connection.clone());
                }
                keep
            });
            removed
        };
        for conn in evicted {
            conn.close();
        }
    }

    pub(super) fn clear_hosts(&self) {
        self.hosts.write().unwrap().clear();
        let evicted: Vec<PeerConnection> = std::mem::take(&mut *self.connections.write().unwrap())
            .into_values()
            .map(|cached| cached.connection)
            .collect();
        for conn in evicted {
            conn.close();
        }
    }

    pub(super) fn dialer(&self, source: PathSource) -> Option<Arc<PeerEndpoint>> {
        self.dialers
            .read()
            .unwrap()
            .get(&source)
            .map(|dialer| dialer.endpoint.clone())
    }

    pub(super) fn dialer_needs_grant_rotation(
        &self,
        source: PathSource,
        now_unix_secs: u64,
        next_relays: &[maka_remote_transport::Relay],
    ) -> bool {
        self.dialer(source)
            .is_some_and(|ep| ep.grant_needs_rotation(now_unix_secs, next_relays))
    }

    pub(super) fn dialer_has_newer_valid_grant(
        &self,
        source: PathSource,
        now_unix_secs: u64,
        next_relays: &[maka_remote_transport::Relay],
    ) -> bool {
        self.dialer(source)
            .is_some_and(|ep| ep.has_newer_valid_grant(now_unix_secs, next_relays))
    }

    pub(super) fn set_dialer(&self, source: PathSource, endpoint: Option<Arc<PeerEndpoint>>) {
        let mut dialers = self.dialers.write().unwrap();
        let old = dialers.remove(&source);
        if let Some(endpoint) = endpoint {
            dialers.insert(
                source,
                Dialer {
                    endpoint,
                    generation: self.dialer_gen.fetch_add(1, Ordering::Relaxed),
                },
            );
        }
        if let Some(old) = old {
            let mut evicted = Vec::new();
            self.connections.write().unwrap().retain(|_, cached| {
                if cached.key.dialer_gen == old.generation {
                    evicted.push(cached.connection.clone());
                    false
                } else {
                    true
                }
            });
            drop(dialers);
            for connection in evicted {
                connection.close();
            }
        }
    }

    fn select(
        host: &HostRoute,
        dialers: &BTreeMap<PathSource, Dialer>,
    ) -> Option<(RouteKey, Arc<PeerEndpoint>)> {
        dialers.values().find_map(|dialer| {
            let relay = dialer.endpoint.shared_relay(&host.relay_urls)?.clone();
            Some((
                RouteKey {
                    peer: host.peer.clone(),
                    relay,
                    dialer_gen: dialer.generation,
                },
                dialer.endpoint.clone(),
            ))
        })
    }

    async fn acquire_connection(
        &self,
        root: &str,
        replace_id: Option<u64>,
    ) -> Result<(PeerId, u64, PeerConnection, bool), RootCallError> {
        let lookup = || {
            let hosts = self.hosts.read().unwrap();
            let host = hosts.get(root).ok_or_else(|| {
                RootCallError::Unavailable(format!(
                    "Root {root} is absent from the enrolled directory"
                ))
            })?;
            Self::select(host, &self.dialers.read().unwrap()).ok_or_else(|| {
                RootCallError::Unavailable(format!("Root {root} has no shared relay"))
            })
        };
        let cached = |key: &RouteKey| {
            self.connections
                .read()
                .unwrap()
                .get(root)
                .filter(|cached| cached.key == *key && replace_id != Some(cached.id))
                .cloned()
        };
        if let Some(hit) = cached(&lookup()?.0) {
            return Ok((hit.key.peer, hit.id, hit.connection, true));
        }

        let lock = {
            let mut locks = self.connect_locks.lock().unwrap();
            locks.retain(|_, mutex| Arc::strong_count(mutex) > 1);
            locks
                .entry(root.to_owned())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
                .clone()
        };
        let _guard = lock.lock().await;

        let (selected, dialer) = lookup()?;
        if let Some(hit) = cached(&selected) {
            return Ok((hit.key.peer, hit.id, hit.connection, true));
        }
        let peer = selected.peer.clone();
        let key = maka_remote_pairing::parse_peer_id(peer.as_str())
            .map_err(|e| RootCallError::Rejected(e.to_string()))?;
        let connection = dialer
            .connect_route(&key, &selected.relay)
            .await
            .map_err(|e| RootCallError::Unavailable(e.to_string()))?;
        let hosts = self.hosts.read().unwrap();
        let dialers = self.dialers.read().unwrap();
        let still_valid = hosts
            .get(root)
            .and_then(|host| Self::select(host, &dialers))
            .is_some_and(|(key, _)| key == selected);
        if !still_valid {
            connection.close();
            return Err(RootCallError::Unavailable(format!(
                "Root {root} is absent from the enrolled directory"
            )));
        }
        let id = self.next_conn_id.fetch_add(1, Ordering::Relaxed);
        self.connections.write().unwrap().insert(
            root.to_owned(),
            CachedConnection {
                id,
                key: selected,
                connection: connection.clone(),
            },
        );
        Ok((peer, id, connection, false))
    }

    fn evict_connection(&self, root: &str, conn_id: u64) {
        let mut conns = self.connections.write().unwrap();
        if conns.get(root).is_some_and(|cached| cached.id == conn_id) {
            conns.remove(root);
        }
    }

    pub(super) async fn network_change(&self) {
        let dialers: Vec<_> = self
            .dialers
            .read()
            .unwrap()
            .values()
            .map(|d| d.endpoint.clone())
            .collect();
        for dialer in dialers {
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
            let (mut peer, mut conn_id, mut connection, was_cached) =
                self.acquire_connection(root, None).await?;
            let mut client = match connection.connect_client().await {
                Ok(client) => client,
                Err(_err) if was_cached => {
                    self.evict_connection(root, conn_id);
                    let fresh = self.acquire_connection(root, Some(conn_id)).await?;
                    peer = fresh.0;
                    conn_id = fresh.1;
                    connection = fresh.2;
                    connection
                        .connect_client()
                        .await
                        .map_err(|e| RootCallError::Unavailable(e.to_string()))?
                }
                Err(err) => {
                    self.evict_connection(root, conn_id);
                    return Err(RootCallError::Unavailable(err.to_string()));
                }
            };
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
                call_root_client(&client, endpoint, method, input, attachments, mutation).await
            } else {
                Err(RootCallError::Rejected(format!(
                    "authenticated target did not publish Root {root}"
                )))
            };
            let cleanup = client.close().await.map_err(RootCallError::Unavailable);
            if matches!(result, Err(RootCallError::Unavailable(_))) || cleanup.is_err() {
                self.evict_connection(root, conn_id);
            }
            let value = result?;
            cleanup?;
            Ok(value)
        })
    }

    fn open_stream<'a>(
        &'a self,
        root: &'a str,
        channel: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<RootStream, RootCallError>> + Send + 'a>> {
        Box::pin(async move {
            let (mut peer, mut conn_id, mut connection, was_cached) =
                self.acquire_connection(root, None).await?;
            let raw = match connection.open_bi().await {
                Ok(stream) => stream,
                Err(_err) if was_cached => {
                    self.evict_connection(root, conn_id);
                    let fresh = self.acquire_connection(root, Some(conn_id)).await?;
                    peer = fresh.0;
                    conn_id = fresh.1;
                    connection = fresh.2;
                    connection
                        .open_bi()
                        .await
                        .map_err(|e| RootCallError::Unavailable(e.to_string()))?
                }
                Err(err) => {
                    self.evict_connection(root, conn_id);
                    return Err(RootCallError::Unavailable(err.to_string()));
                }
            };
            let still_authorized = self
                .hosts
                .read()
                .unwrap()
                .get(root)
                .is_some_and(|route| route.peer == peer);
            if !still_authorized {
                return Err(RootCallError::Unavailable(format!(
                    "Root {root} is absent from the enrolled directory"
                )));
            }
            match open_root_stream(Box::new(raw), root, channel).await {
                Ok(stream) => Ok(stream),
                Err(err @ RootCallError::Unavailable(_)) => {
                    self.evict_connection(root, conn_id);
                    Err(err)
                }
                Err(err) => Err(err),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_remote_pairing::DeviceIdentity;
    use maka_remote_pairing::RelayEndpoint;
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
            authorization_id: None,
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
            authorization_id: None,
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
            authorization_id: None,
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
