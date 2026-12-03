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
use maka_host_runtime::application::host::{AuthenticatedPeerStream, Host, PeerId};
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

pub struct HostPeerTransport {
    peer: Arc<PeerEndpoint>,
    host: Arc<Host>,
    revoked: broadcast::Receiver<PeerId>,
    max_connections: NonZeroUsize,
    pairing_timeout: Duration,
    admission: Admission,
}

#[derive(Clone, Copy)]
enum Admission {
    PairingWindow,
    ExistingGrant,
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
            peer: Arc::new(peer),
            host: host.clone(),
            revoked,
            max_connections: NonZeroUsize::new(64).unwrap(),
            pairing_timeout: Duration::from_secs(120),
            admission: Admission::PairingWindow,
        })
    }

    pub fn with_connection_limits(mut self, max: NonZeroUsize, pairing_timeout: Duration) -> Self {
        self.max_connections = max;
        self.pairing_timeout = pairing_timeout;
        self
    }

    /// Directory enrollment grants access before dialing, so no pairing window is needed.
    pub fn require_existing_grant(mut self) -> Self {
        self.admission = Admission::ExistingGrant;
        self
    }

    /// Reuse the registered Host endpoint and its authenticated identity for outbound calls.
    pub fn dialer(&self) -> Arc<PeerEndpoint> {
        self.peer.clone()
    }

    pub async fn wait_for_relay(&self) -> Result<Vec<maka_remote_pairing::RelayEndpoint>> {
        let routes = self.peer.wait_for_relay().await?;
        self.host.set_native_relays(routes.clone())?;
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
            self.host.set_native_relays(self.peer.connected_relays(&home.get()))?;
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
                        self.host.set_native_relays(self.peer.connected_relays(&statuses?))?;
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
                        let admission = self.admission;
                        if matches!(admission, Admission::PairingWindow) {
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
                    incoming = self.peer.endpoint.accept() => match incoming {
                        Some(incoming) if pending.len() + streams.len() >= self.max_connections.get() => {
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
        let withdraw = self.host.set_native_relays(Vec::new());
        self.peer.close().await;
        pending.shutdown().await;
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
        result
            .and(withdraw.map_err(Into::into))
            .and(drained)
            .and(observed)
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
    if matches!(admission, Admission::ExistingGrant) {
        match host.has_peer_access(peer_id).await {
            Ok(true) => serve_streams(&conn, peer_id, ingress).await,
            Ok(false) => conn.close(
                PEER_ACCESS_REVOKED_CODE.into(),
                b"peer has no directory grant",
            ),
            Err(error) => {
                tracing::warn!(%error, "could not check directory peer access");
                conn.close(0u32.into(), b"could not check peer access");
            }
        }
        return;
    }
    let streams = serve_streams(&conn, peer_id, ingress);
    tokio::pin!(streams);
    let granted = tokio::select! {
        () = &mut streams => return,
        granted = async {
            sleep_until(deadline).await;
            host.has_peer_access(peer_id).await
        } => granted,
    };
    match granted {
        Ok(true) => streams.await,
        Ok(false) => conn.close(0u32.into(), b"peer pairing window expired"),
        Err(error) => {
            tracing::warn!(%error, "could not check peer access at the pairing deadline");
            conn.close(0u32.into(), b"could not check peer access");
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

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::{
        Endpoint, EndpointAddr, RelayMode, TransportAddr,
        endpoint::{ConnectionError, presets},
    };
    use std::net::SocketAddr;

    #[tokio::test]
    async fn lag_during_handshake_closes_without_revoking_the_peer() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let direct = || {
                Endpoint::builder(presets::Minimal)
                    .crypto_provider(crate::tls::provider())
                    .relay_mode(RelayMode::Disabled)
                    .clear_ip_transports()
                    .bind_addr(SocketAddr::from(([127, 0, 0, 1], 0)))
                    .unwrap()
            };
            let host = direct()
                .alpns(vec![HOST_ALPN.to_vec()])
                .bind()
                .await
                .unwrap();
            let client = direct().bind().await.unwrap();
            let address = EndpointAddr::new(host.id())
                .with_addrs([TransportAddr::Ip(host.bound_sockets()[0])]);
            let (client_conn, host_conn) =
                tokio::join!(client.connect(address, HOST_ALPN), async {
                    host.accept().await.unwrap().await
                },);
            let client_conn = client_conn.unwrap();
            let host_conn = host_conn.unwrap();
            let peer = PeerId::new(client.id().to_string()).unwrap();
            let unrelated = PeerId::new(host.id().to_string()).unwrap();
            let (tx, mut rx) = broadcast::channel(1);
            tx.send(unrelated.clone()).unwrap();
            tx.send(unrelated).unwrap();

            assert!(reject_handshake(&host_conn, &mut rx, &peer));
            let ConnectionError::ApplicationClosed(close) = client_conn.closed().await else {
                panic!("expected an application close");
            };
            assert_eq!(close.error_code.into_inner(), 0);
        })
        .await
        .expect("the loopback peer did not observe the handshake close");
    }
}
