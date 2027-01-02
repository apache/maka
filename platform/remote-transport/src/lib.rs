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

mod dns;
mod peer;
mod room;
#[cfg(feature = "server-api-client")]
mod server_api;
#[cfg(feature = "server-api-client")]
pub use server_api::{
    SERVER_API_ALPN, ServerApiRelayTransport, ServerInvitation, ServerProfile, ServerRelayTarget,
    is_authenticated_https_fallback, lookup_relay_grant,
};
mod tls;
pub mod websocket;

#[cfg(feature = "host")]
pub mod host;
#[cfg(feature = "relay-server")]
pub mod maka_server;
#[cfg(feature = "relay-server")]
pub mod network;
#[cfg(feature = "relay-server")]
pub mod server;

pub use iroh::{RelayUrl, endpoint::ConnectionStats};
pub use peer::{
    HOST_ALPN, LocalAccessBlocked, NetworkChangeWatcher, OPEN_BI_TIMEOUT, PathSummary,
    PeerAccessRevoked, PeerConnection, PeerEndpoint, PeerStream, QUIC_KEEP_ALIVE_INTERVAL,
    QUIC_MAX_IDLE_TIMEOUT, Relay, RelayAuthRejected, SLEEP_WATCH_TICK, StreamBudgetExhausted,
    sleep_resume_detected, transport_diagnostic,
};
pub use room::{
    MODEL_SHARE_ALPN_V1, ROOM_ALPN, ROOM_ALPN_V2, ROOM_ALPN_V3, RoomConnection, RoomLinkMetrics,
    RoomRecvStream, RoomSendStream, mux, room_link_metrics, room_recv, room_recv_limited,
    room_send,
};
pub use tls::TlsTrust;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
