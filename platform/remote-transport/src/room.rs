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

use crate::Result;
use serde::{Serialize, de::DeserializeOwned};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    runtime::{Handle, RuntimeFlavor},
};

pub mod mux;
pub const ROOM_ALPN_V3: &[u8] = b"maka-room/v3";
pub const ROOM_ALPN: &[u8] = b"maka-room/v1";
pub const ROOM_ALPN_V2: &[u8] = b"maka-room/v2";
pub const MODEL_SHARE_ALPN_V1: &[u8] = b"maka-model-share/v1";
pub type RoomConnection = iroh::endpoint::Connection;
pub type RoomSendStream = iroh::endpoint::SendStream;
pub type RoomRecvStream = iroh::endpoint::RecvStream;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoomLinkMetrics {
    pub direct: bool,
    pub rtt_ms: u64,
}

pub fn room_link_metrics(conn: &RoomConnection) -> Option<RoomLinkMetrics> {
    conn.paths()
        .iter()
        .find(|path| path.is_selected())
        .map(|path| RoomLinkMetrics {
            direct: path.is_ip(),
            rtt_ms: u64::try_from(path.rtt().as_millis()).unwrap_or(u64::MAX),
        })
}

const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
const BLOCK_IN_PLACE_THRESHOLD: usize = 64 * 1024;

fn room_json_large<T>(len: usize, work: impl FnOnce() -> T) -> T {
    if len < BLOCK_IN_PLACE_THRESHOLD {
        return work();
    }
    match Handle::try_current() {
        Ok(runtime) if runtime.runtime_flavor() == RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(work)
        }
        _ => work(),
    }
}

pub async fn room_send<W: AsyncWrite + Unpin, T: Serialize>(w: &mut W, value: &T) -> Result<()> {
    let frame = serde_json::to_vec(value)?;
    if frame.len() > MAX_FRAME_BYTES {
        return Err("room frame exceeds size limit".into());
    }
    w.write_u32(frame.len() as u32).await?;
    w.write_all(&frame).await?;
    w.flush().await?;
    Ok(())
}

pub async fn room_recv<R: AsyncRead + Unpin, T: DeserializeOwned>(r: &mut R) -> Result<T> {
    room_recv_limited(r, MAX_FRAME_BYTES).await
}

pub async fn room_recv_limited<R: AsyncRead + Unpin, T: DeserializeOwned>(
    r: &mut R,
    max_bytes: usize,
) -> Result<T> {
    let len = r.read_u32().await? as usize;
    if !(1..=max_bytes.min(MAX_FRAME_BYTES)).contains(&len) {
        return Err("invalid room frame length".into());
    }
    let mut frame = Vec::new();
    if r.take(len as u64).read_to_end(&mut frame).await? != len {
        return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
    }
    Ok(room_json_large(frame.len(), || {
        serde_json::from_slice(&frame)
    })?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{HOST_ALPN, PeerEndpoint};
    use maka_remote_pairing::{DeviceIdentity, room_invite::RoomRoutes};
    use tokio::time::{Duration, timeout};

    async fn exchange(home: &PeerEndpoint, routes: &RoomRoutes) -> Result<()> {
        let guest = PeerEndpoint::bind_room(&DeviceIdentity::generate()?, routes).await?;
        let id = home.addr().id.to_string();
        let (client, server) = tokio::try_join!(guest.connect_room(&id, routes), async {
            Ok(home.accept().await.unwrap().await?)
        },)?;
        assert_eq!(server.alpn(), ROOM_ALPN_V2);
        assert_eq!(client.remote_id(), home.addr().id);
        assert_eq!(
            guest.addr().ip_addrs().next().is_none(),
            routes.direct_addrs.is_empty()
        );
        if routes.direct_addrs.is_empty() {
            assert!(
                client
                    .paths()
                    .iter()
                    .any(|path| path.is_selected() && !path.is_ip())
            );
        }
        let (mut send, mut recv) = client.open_bi().await?;
        room_send(&mut send, &"join").await?;
        room_send(&mut send, &42u64).await?;
        let (mut reply, mut request) = server.accept_bi().await?;
        assert_eq!(
            room_recv_limited::<_, String>(&mut request, 6).await?,
            "join"
        );
        assert_eq!(room_recv::<_, u64>(&mut request).await?, 42);
        room_send(&mut reply, &"joined").await?;
        assert_eq!(room_recv::<_, String>(&mut recv).await?, "joined");
        if routes.relays.is_empty() {
            let (dial, accept) = tokio::join!(home.connect_addr(guest.addr(), HOST_ALPN), async {
                guest.accept().await.unwrap().await
            },);
            assert!(dial.is_err() && accept.is_err());
        }
        guest.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn room_direct_udp_uses_its_own_alpn() -> Result<()> {
        timeout(Duration::from_secs(10), async {
            let home = PeerEndpoint::bind_direct(
                &DeviceIdentity::generate()?,
                vec![
                    HOST_ALPN.to_vec(),
                    ROOM_ALPN_V2.to_vec(),
                    ROOM_ALPN.to_vec(),
                ],
            )
            .await?;
            let routes = RoomRoutes {
                relays: vec![],
                direct_addrs: home.addr().ip_addrs().copied().collect(),
            };
            exchange(&home, &routes).await?;
            home.close().await;
            Ok(())
        })
        .await?
    }

    #[tokio::test]
    async fn room_client_falls_back_to_v1_alpn_against_legacy_home() -> Result<()> {
        timeout(Duration::from_secs(10), async {
            let legacy_home =
                PeerEndpoint::bind_direct(&DeviceIdentity::generate()?, vec![ROOM_ALPN.to_vec()])
                    .await?;
            let routes = RoomRoutes {
                relays: vec![],
                direct_addrs: legacy_home.addr().ip_addrs().copied().collect(),
            };
            let guest = PeerEndpoint::bind_room(&DeviceIdentity::generate()?, &routes).await?;
            let id = legacy_home.addr().id.to_string();
            let (client, server) = tokio::try_join!(guest.connect_room(&id, &routes), async {
                loop {
                    if let Ok(conn) = legacy_home.accept().await.unwrap().await {
                        break Result::Ok(conn);
                    }
                }
            })?;
            assert_eq!(server.alpn(), ROOM_ALPN);
            assert_eq!(client.alpn(), ROOM_ALPN);
            guest.close().await;
            legacy_home.close().await;
            Ok(())
        })
        .await?
    }

    #[cfg(feature = "relay-server")]
    #[tokio::test]
    async fn room_relay_and_mixed_routes_connect_without_bearer() -> Result<()> {
        use crate::{
            Relay,
            server::{RelayServer, RelayTls},
        };
        use maka_remote_pairing::RelayEndpoint;
        timeout(Duration::from_secs(10), async {
            let tls = RelayTls::self_signed(vec!["127.0.0.1".into()])?;
            let relay =
                RelayServer::bind(None, Some("127.0.0.1:0".parse()?), None, Some(&tls), None)
                    .await?;
            let route = RelayEndpoint {
                url: format!("https://{}", relay.https_addr().unwrap()),
                cert_sha256: relay.cert_sha256().map(hex::encode),
                quic_port: None,
            };
            let home = PeerEndpoint::bind_alpn(
                &DeviceIdentity::generate()?,
                &[Relay::new(&route, None, None)?],
                false,
                vec![ROOM_ALPN_V2.to_vec(), ROOM_ALPN.to_vec()],
            )
            .await?;
            let mut routes = RoomRoutes::from_endpoints(home.wait_for_relay().await?, vec![]);
            exchange(&home, &routes).await?;
            routes.direct_addrs = home.addr().ip_addrs().copied().collect();
            assert!(!routes.direct_addrs.is_empty());
            exchange(&home, &routes).await?;
            home.close().await;
            relay.shutdown().await
        })
        .await?
    }

    #[tokio::test]
    async fn room_frames_reject_bad_lengths_before_deserializing() {
        for len in [0_u32, 16 * 1024 * 1024 + 1, u32::MAX] {
            let bytes = len.to_be_bytes();
            let error = room_recv_limited::<_, String>(&mut bytes.as_slice(), usize::MAX)
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), "invalid room frame length");
        }
        let mut oversized = b"\x00\x00\x00\x03123".as_slice();
        assert!(
            room_recv_limited::<_, u64>(&mut oversized, 2)
                .await
                .is_err()
        );
        assert_eq!(oversized, b"123");
        let mut truncated = b"\x00\x00\x00\x04123".as_slice();
        let error = room_recv::<_, u64>(&mut truncated).await.unwrap_err();
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::UnexpectedEof
        );
    }
}
