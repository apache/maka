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

use crate::{
    HOST_ALPN, PeerEndpoint, Relay, Result,
    peer::{PAIRING_INFO_ALPN, PEER_ACCESS_REVOKED_CODE, export_sas},
};
use iroh::{Watcher, endpoint::Connection};
use maka_host_runtime::application::host::{
    AuthenticatedPeerStream, Host, PeerId, remote_access::PathSource,
};
use maka_remote_pairing::parse_peer_id;
use std::{
    collections::{BTreeMap, HashMap},
    num::NonZeroUsize,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::join,
    sync::{broadcast, mpsc},
    task::{Id, JoinSet},
    time::{Instant, sleep_until, timeout_at},
};
use tokio_util::sync::CancellationToken;

pub type PeerStreamIngress = mpsc::Receiver<AuthenticatedPeerStream>;

type AlpnHandler = Box<
    dyn Fn(Connection) -> std::pin::Pin<Box<dyn Future<Output = Result<()>> + Send>> + Send + Sync,
>;

pub struct HostPeerTransport {
    protocols: HashMap<Vec<u8>, AlpnHandler>,
    peer: Arc<PeerEndpoint>,
    host: Arc<Host>,
    revoked: broadcast::Receiver<PeerId>,
    max_connections: NonZeroUsize,
    pairing_timeout: Duration,
    admission: Admission,
}

#[derive(Clone)]
enum Admission {
    PairingWindow,
    #[cfg(feature = "relay-server")]
    Directory(Arc<DirectoryAdmission>),
}

#[cfg(feature = "relay-server")]
struct DirectoryAdmission {
    client: crate::maka_server::MakaServerClient,
    token: String,
    root_id: crate::maka_server::RegisteredRootId,
    host_peer_id: crate::maka_server::ServerPeerId,
}

impl HostPeerTransport {
    pub async fn bind(host: &Arc<Host>, relays: &[Relay], relay_only: bool) -> Result<Self> {
        let revoked = host.subscribe_revoked_peers();
        let peer = PeerEndpoint::bind_alpn(
            host.device_identity(),
            relays,
            relay_only,
            vec![PAIRING_INFO_ALPN.to_vec(), HOST_ALPN.to_vec()],
        )
        .await?;
        Ok(Self {
            protocols: HashMap::new(),
            peer: Arc::new(peer),
            host: host.clone(),
            revoked,
            max_connections: NonZeroUsize::new(64).unwrap(),
            pairing_timeout: Duration::from_secs(120),
            admission: Admission::PairingWindow,
        })
    }

    pub fn with_alpn<F, Fut>(mut self, alpn: &[u8], handler: F) -> Result<Self>
    where
        F: Fn(Connection) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<()>> + Send + 'static,
    {
        if matches!(alpn, HOST_ALPN | PAIRING_INFO_ALPN) || self.protocols.contains_key(alpn) {
            return Err("ALPN already registered".into());
        }
        self.protocols
            .insert(alpn.to_vec(), Box::new(move |conn| Box::pin(handler(conn))));
        let mut alpns = vec![PAIRING_INFO_ALPN.to_vec(), HOST_ALPN.to_vec()];
        alpns.extend(self.protocols.keys().cloned());
        self.peer.endpoint.set_alpns(alpns);
        Ok(self)
    }

    pub fn with_connection_limits(mut self, max: NonZeroUsize, pairing_timeout: Duration) -> Self {
        self.max_connections = max;
        self.pairing_timeout = pairing_timeout;
        self
    }

    #[cfg(feature = "relay-server")]
    pub fn require_directory_grant(
        mut self,
        client: crate::maka_server::MakaServerClient,
        token: String,
    ) -> Result<Self> {
        self.admission = Admission::Directory(Arc::new(DirectoryAdmission {
            client,
            token,
            root_id: self.host.root_id().parse()?,
            host_peer_id: self
                .host
                .device_identity()
                .public_key()
                .to_string()
                .try_into()?,
        }));
        Ok(self)
    }

    /// Reuse the registered Host endpoint and its authenticated identity for outbound calls.
    pub fn dialer(&self) -> Arc<PeerEndpoint> {
        self.peer.clone()
    }

    fn source(&self) -> PathSource {
        match &self.admission {
            Admission::PairingWindow => PathSource::ManualPublic,
            #[cfg(feature = "relay-server")]
            Admission::Directory(_) => PathSource::ServerDefault,
        }
    }

    pub async fn wait_for_relay(&self) -> Result<Vec<maka_remote_pairing::RelayEndpoint>> {
        let routes = self.peer.wait_for_relay().await?;
        self.host.set_native_relays(self.source(), routes.clone())?;
        Ok(routes)
    }

    pub async fn close(&self) {
        self.peer.close().await;
    }

    /// Hand off one stream at a time to Host admission. QUIC owns buffering
    /// and flow control for streams that have not been handed off yet.
    pub fn ingress() -> (mpsc::Sender<AuthenticatedPeerStream>, PeerStreamIngress) {
        mpsc::channel(1)
    }

    /// Observe new authenticated connections (e.g. to display their pairing
    /// SAS). The observer must enqueue without blocking. Host owns admission.
    pub async fn serve(
        mut self,
        ingress: mpsc::Sender<AuthenticatedPeerStream>,
        cancel: CancellationToken,
        mut on_connection: impl FnMut(&PeerId, String),
    ) -> Result<()> {
        let mut pending = JoinSet::new();
        let mut streams = JoinSet::new();
        let mut protocols = JoinSet::new();
        let (observe, observations) = mpsc::channel(16);
        let observe_stop = CancellationToken::new();
        let mut observer = JoinSet::new();
        observer.spawn({
            let host = self.host.clone();
            let stop = observe_stop.clone();
            async move {
                if let Err(error) = host.observe_peer_handshakes(observations, stop).await {
                    tracing::warn!(%error, "peer handshake observations unavailable");
                }
            }
        });
        let mut active: BTreeMap<PeerId, HashMap<Id, Connection>> = BTreeMap::new();
        let mut home = self.peer.endpoint.home_relay_status();
        let mut sleep_tick = tokio::time::interval(crate::SLEEP_WATCH_TICK);
        sleep_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut last_wall = std::time::SystemTime::now();
        let mut last_mono = std::time::Instant::now();
        let result: Result<()> = async {
            self.host.set_native_relays(self.source(), self.peer.connected_relays(&home.get()))?;
            loop {
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => return Ok(()),
                    () = ingress.closed() => return Ok(()),
                    _ = sleep_tick.tick() => {
                        let now_wall = std::time::SystemTime::now();
                        let now_mono = std::time::Instant::now();
                        let resumed = crate::sleep_resume_detected(
                            last_wall,
                            now_wall,
                            last_mono,
                            now_mono,
                            crate::SLEEP_WATCH_TICK,
                        );
                        last_wall = now_wall;
                        last_mono = now_mono;
                        if resumed {
                            tracing::info!("sleep resume detected on Host peer transport; refreshing network routes");
                            self.peer.network_change().await;
                        }
                    }
                    statuses = home.updated() => {
                        self.host.set_native_relays(self.source(), self.peer.connected_relays(&statuses?))?;
                    }
                    revoked = self.revoked.recv() => match revoked {
                        Ok(peer) => {
                            if let Some(connections) = active.remove(&peer) {
                                for conn in connections.into_values() {
                                    conn.close(PEER_ACCESS_REVOKED_CODE.into(), b"peer access revoked");
                                }
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(count)) => {
                            tracing::warn!(count, "missed peer revocations; closing all peer connections");
                            for conn in std::mem::take(&mut active).into_values().flat_map(HashMap::into_values) {
                                conn.close(0u32.into(), b"peer revocation receiver lagged");
                            }
                            // This drops both in-flight handshakes and connections
                            // completed by handshake tasks but not yet registered.
                            pending = JoinSet::new();
                        }
                        Err(broadcast::error::RecvError::Closed) => return Ok(()),
                    },
                    Some(outcome) = pending.join_next() => {
                        let (handshake, mut during_handshake, deadline) = outcome?;
                        let conn: Connection = match handshake {
                            Ok(conn) => conn,
                            Err(error) => {
                                tracing::debug!(%error, "peer handshake rejected");
                                continue;
                            }
                        };
                        if !matches!(conn.alpn(), HOST_ALPN | PAIRING_INFO_ALPN) {
                            if let Some(handler) = self.protocols.get(conn.alpn()) {
                                protocols.spawn(handler(conn));
                            }
                            continue;
                        }
                        let canonical = hex::encode(conn.remote_id().as_bytes());
                        let client_key = match parse_peer_id(&canonical) {
                            Ok(key) => key,
                            Err(error) => {
                                tracing::debug!(%error, "invalid authenticated peer key");
                                conn.close(0u32.into(), b"invalid peer key");
                                continue;
                            }
                        };
                        let peer_id = PeerId::new(canonical)?;
                        if reject_handshake(&conn, &mut during_handshake, &peer_id) {
                            continue;
                        }
                        let ingress = ingress.clone();
                        let peer = peer_id.clone();
                        let transport = conn.clone();
                        let host = self.host.clone();
                        let admission = self.admission.clone();
                        if matches!(admission, Admission::PairingWindow)
                            || self.host.allows_shared_pairing()
                        {
                            let sas = export_sas(&conn, &self.peer.local_key, &client_key)?;
                            let observation = self.host.peer_handshake_observation(peer_id.clone(), sas.clone());
                            // Advisory only; neither SQLite nor a full queue may stall ingress.
                            let _ = observe.try_send(observation);
                            on_connection(&peer_id, sas);
                        }
                        let task = streams.spawn(async move {
                            serve_connection(transport, &peer, ingress, &host, admission, deadline).await;
                            peer
                        });
                        active.entry(peer_id).or_default().insert(task.id(), conn);
                    }
                    Some(outcome) = streams.join_next_with_id() => {
                        let (id, peer) = outcome?;
                        if let Some(connections) = active.get_mut(&peer) {
                            connections.remove(&id);
                            if connections.is_empty() {
                                active.remove(&peer);
                            }
                        }
                    }
                    Some(outcome) = protocols.join_next() => {
                        if let Err(error) = outcome? {
                            tracing::debug!(%error, "peer protocol handler failed");
                        }
                    }
                    incoming = self.peer.endpoint.accept() => match incoming {
                        Some(incoming) if pending.len() + streams.len() + protocols.len() >= self.max_connections.get() => {
                            incoming.refuse();
                        }
                        Some(incoming) => {
                            let during_handshake = self.revoked.resubscribe();
                            let deadline = Instant::now() + self.pairing_timeout;
                            pending.spawn(async move {
                                let handshake: Result<Connection> = async {
                                    Ok(timeout_at(deadline, incoming).await??)
                                }.await;
                                (handshake, during_handshake, deadline)
                            });
                        }
                        None => return Ok(()),
                    },
                }
            }
        }.await;
        observe_stop.cancel();
        self.host.stop_remote_path(self.source());
        self.peer.close().await;
        pending.shutdown().await;
        if tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(outcome) = protocols.join_next().await {
                if let Err(error) = outcome {
                    tracing::debug!(%error, "peer protocol handler panicked during drain");
                }
            }
        })
        .await
        .is_err()
        {
            protocols.shutdown().await;
        }
        let drained: Result<()> = async {
            while let Some(outcome) = streams.join_next().await {
                outcome?;
            }
            Ok(())
        }
        .await;
        let observed = observer
            .join_next()
            .await
            .expect("one observation worker")
            .map_err(Into::into);
        result.and(drained).and(observed)
    }
}

enum HandshakeRevocation {
    Revoked,
    Uncertain,
    Clear,
}

fn handshake_revocation(
    revoked: &mut broadcast::Receiver<PeerId>,
    peer: &PeerId,
) -> HandshakeRevocation {
    loop {
        match revoked.try_recv() {
            Ok(revoked) if revoked == *peer => return HandshakeRevocation::Revoked,
            Ok(_) => {}
            Err(broadcast::error::TryRecvError::Empty) => return HandshakeRevocation::Clear,
            Err(
                broadcast::error::TryRecvError::Closed | broadcast::error::TryRecvError::Lagged(_),
            ) => return HandshakeRevocation::Uncertain,
        }
    }
}

fn reject_handshake(
    conn: &Connection,
    revoked: &mut broadcast::Receiver<PeerId>,
    peer: &PeerId,
) -> bool {
    let (code, reason): (u32, &[u8]) = match handshake_revocation(revoked, peer) {
        HandshakeRevocation::Revoked => (
            PEER_ACCESS_REVOKED_CODE,
            b"peer access revoked during handshake",
        ),
        HandshakeRevocation::Uncertain => (0, b"peer revocation receiver unavailable"),
        HandshakeRevocation::Clear => return false,
    };
    conn.close(code.into(), reason);
    true
}

async fn serve_connection(
    conn: Connection,
    peer_id: &PeerId,
    ingress: mpsc::Sender<AuthenticatedPeerStream>,
    host: &Host,
    admission: Admission,
    deadline: Instant,
) {
    #[cfg(feature = "relay-server")]
    if let Admission::Directory(directory) = &admission {
        use maka_host_runtime::application::host::DirectoryPeerAccess;
        match host.directory_peer_access(peer_id).await {
            Ok(DirectoryPeerAccess::Granted) => {
                host.notify_inbound_peer_connected(peer_id);
                serve_streams(&conn, peer_id, ingress).await;
                return;
            }
            Ok(DirectoryPeerAccess::RosterDenied { locally_blocked }) => {
                // For stale roster entries, whether we contact Server must not reveal local policy.
                let active = tokio::select! {
                    _ = conn.closed() => return,
                    active = directory.verify(peer_id) => active,
                };
                let (code, reason): (u32, &[u8]) = if active
                    && locally_blocked
                    && matches!(
                        host.directory_peer_access(peer_id).await,
                        Ok(DirectoryPeerAccess::RosterDenied {
                            locally_blocked: true
                        })
                    ) {
                    (
                        crate::peer::LOCAL_ACCESS_BLOCKED_CODE,
                        b"local access blocked",
                    )
                } else {
                    (PEER_ACCESS_REVOKED_CODE, b"peer has no directory grant")
                };
                conn.close(code.into(), reason);
                return;
            }
            Ok(DirectoryPeerAccess::NoGrant) if host.allows_shared_pairing() => {}
            Ok(DirectoryPeerAccess::NoGrant) => {
                conn.close(
                    PEER_ACCESS_REVOKED_CODE.into(),
                    b"peer has no directory grant",
                );
                return;
            }
            Err(error) => {
                tracing::warn!(%error, "could not check directory peer access");
                conn.close(0u32.into(), b"could not check peer access");
                return;
            }
        }
    }
    let _ = admission;
    let streams = serve_streams(&conn, peer_id, ingress);
    tokio::pin!(streams);
    // Keep advisory notification off SQLite-blocking admission, and drop both
    // futures before long-lived `streams.await` so neither stays parked on
    // `host.access_gate`.
    let outcome = {
        let notify = async {
            if matches!(host.has_peer_access(peer_id).await, Ok(true)) {
                host.notify_inbound_peer_connected(peer_id);
                true
            } else {
                false
            }
        };
        tokio::pin!(notify);
        let mut notify_done = false;
        let mut notified = false;
        let deadline_check = async {
            sleep_until(deadline).await;
            host.has_peer_access(peer_id).await
        };
        tokio::pin!(deadline_check);
        loop {
            tokio::select! {
                () = &mut streams => break None,
                did_notify = &mut notify, if !notify_done => {
                    notified = did_notify;
                    notify_done = true;
                }
                granted = &mut deadline_check => break Some((granted, notified)),
            }
        }
    };
    let Some((granted, notified)) = outcome else {
        return;
    };
    match granted {
        Ok(true) => {
            if !notified {
                host.notify_inbound_peer_connected(peer_id);
            }
            streams.await
        }
        Ok(false) => conn.close(0u32.into(), b"peer pairing window expired"),
        Err(error) => {
            tracing::warn!(%error, "could not check peer access at the pairing deadline");
            conn.close(0u32.into(), b"could not check peer access");
        }
    }
}

#[cfg(feature = "relay-server")]
impl DirectoryAdmission {
    async fn verify(&self, peer: &PeerId) -> bool {
        let Ok(device_peer_id) = peer.as_str().to_owned().try_into() else {
            return false;
        };
        let request = crate::maka_server::CheckHostDeviceRequest {
            root_id: self.root_id.clone(),
            host_peer_id: self.host_peer_id.clone(),
            device_peer_id,
        };
        match self.client.check_host_device(&self.token, &request).await {
            Ok(active) => active,
            error => {
                tracing::debug!(?error, "could not verify Server device membership");
                false
            }
        }
    }
}

async fn serve_streams(
    conn: &Connection,
    peer_id: &PeerId,
    ingress: mpsc::Sender<AuthenticatedPeerStream>,
) {
    while let Ok((send, recv)) = conn.accept_bi().await {
        let stream = AuthenticatedPeerStream {
            peer_id: peer_id.clone(),
            stream: Box::new(join(recv, send)),
        };
        tokio::select! {
            biased;
            _ = conn.closed() => break,
            result = ingress.send(stream) => if result.is_err() { break; },
        }
    }
}
