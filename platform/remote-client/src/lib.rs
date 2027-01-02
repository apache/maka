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

//! Remote Maka Host access without linking the Host runtime.

mod client;
mod fleet;
mod journal;
mod link;
mod pairing;
mod progress;
mod root;
mod server_read;
mod store;

pub use client::{
    Attachments, PreparedMutation, ReadResource, RemoteCallHandle, RemoteClientError,
    RemoteDeploymentRef, RemoteHostConnection, RemoteSubscription, ServerConnectFailure,
};
pub use fleet::{FleetRouter, PreparedRootMutation, RootTransport};
pub use journal::{JournalPayload, OperationState, PendingOperation, PendingOperationJournal};
pub use pairing::{PairingDevice, PendingPairing, RedeemedPairing, RelayAuthorization};
pub use progress::DialStage;
pub use root::{InvalidRootId, RootId};
pub use server_read::{
    MakaServerReadClient, MirrorReadFilter, MirrorRequest, ServerConnection, ServerDeviceDenial,
    ServerDirectory, ServerEnrollment, ServerReadError, sign_device_enrollment_proof,
};
pub use store::{HostProfile, SavedHosts};

pub use maka_remote_pairing::{
    DeviceIdentity, PairingNameError, RelayEndpoint, directory::*, validate_pairing_name,
};
pub use maka_remote_transport::{
    ConnectionStats, NetworkChangeWatcher, OPEN_BI_TIMEOUT, PathSummary, QUIC_KEEP_ALIVE_INTERVAL,
    QUIC_MAX_IDLE_TIMEOUT, SLEEP_WATCH_TICK, ServerProfile, ServerRelayTarget,
    StreamBudgetExhausted, TlsTrust, sleep_resume_detected, transport_diagnostic,
};
