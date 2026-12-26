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

use super::{ApplicationClient, ApplicationHost, Owner, RoomVideo, execute};
use maka_app_client::{
    RootConnectionState as FleetConnectionState, RootKind as FleetRootKind,
    RootSubscription as Subscription,
};
use nsh_core::{JsonValue, prelude::*};
use std::sync::Arc;

#[derive(PropEnum)]
pub enum RootKind {
    Local,
    Wsl,
    Remote,
}

#[derive(PropEnum)]
pub enum RootConnectionState {
    Local,
    Direct,
    Relay,
    Connecting,
    Reconnecting,
    Offline,
}

#[derive(JsObject)]
pub struct RootInfo {
    pub root_id: String,
    pub name: String,
    pub kind: RootKind,
    pub wsl_distro: Option<String>,
    pub state: RootConnectionState,
    pub rtt_ms: Option<u32>,
    pub last_error: Option<String>,
    pub server_connect_failure: Option<String>,
    pub connected: bool,
    pub connecting: bool,
    pub mirrored: bool,
    pub update_supported: bool,
    pub admission: Option<String>,
    pub host_fs: bool,
    pub endpoints: Vec<String>,
}

impl RootInfo {
    pub(super) fn for_shell(info: maka_app_client::RootInfo, local_filesystem: bool) -> Self {
        Self {
            root_id: info.root_id.to_string(),
            name: info.name,
            kind: match info.kind {
                FleetRootKind::Local => RootKind::Local,
                FleetRootKind::Wsl => RootKind::Wsl,
                FleetRootKind::Remote => RootKind::Remote,
            },
            wsl_distro: info.wsl_distro,
            state: match info.state {
                FleetConnectionState::Local => RootConnectionState::Local,
                FleetConnectionState::ConnectedDirect => RootConnectionState::Direct,
                FleetConnectionState::ConnectedRelay => RootConnectionState::Relay,
                FleetConnectionState::Connecting => RootConnectionState::Connecting,
                FleetConnectionState::Reconnecting => RootConnectionState::Reconnecting,
                FleetConnectionState::Offline => RootConnectionState::Offline,
            },
            rtt_ms: info.rtt_ms,
            last_error: info.last_error,
            server_connect_failure: info
                .server_connect_failure
                .map(|failure| failure.code().into()),
            connected: info.connected,
            connecting: info.connecting,
            mirrored: info.mirrored,
            update_supported: info.update_supported,
            admission: info.admission,
            host_fs: matches!(info.kind, FleetRootKind::Local | FleetRootKind::Wsl)
                && local_filesystem,
            endpoints: info.endpoints,
        }
    }
}

#[derive(PropEnum)]
pub enum WslEnvironmentState {
    Standby,
    Connecting,
    Connected,
    Reconnecting,
    Error,
}

#[derive(JsObject)]
pub struct WslEnvironmentInfo {
    pub distro: String,
    pub wsl_version: u32,
    pub is_default: bool,
    pub state: WslEnvironmentState,
    pub progress_phase: Option<String>,
    pub received_bytes: Option<f64>,
    pub total_bytes: Option<f64>,
    pub root_id: Option<String>,
    pub last_error: Option<String>,
}

impl WslEnvironmentInfo {
    pub(super) fn from_fleet(env: maka_app_client::WslEnvironment) -> Self {
        use maka_app_client::{WslEnvironmentState as S, WslProgress as P};
        let (state, progress_phase, received_bytes, total_bytes) = match env.state {
            S::Standby => (WslEnvironmentState::Standby, None, None, None),
            S::Connected => (WslEnvironmentState::Connected, None, None, None),
            S::Reconnecting => (WslEnvironmentState::Reconnecting, None, None, None),
            S::Error => (WslEnvironmentState::Error, None, None, None),
            S::Connecting(progress) => {
                let (phase, received, total) = match progress {
                    P::Probing => ("probing", None, None),
                    P::Downloading { received, total } => (
                        "downloading",
                        Some(received as f64),
                        total.map(|t| t as f64),
                    ),
                    P::Installing => ("installing", None, None),
                    P::Bootstrapping => ("bootstrapping", None, None),
                    P::Connecting => ("connecting", None, None),
                };
                (
                    WslEnvironmentState::Connecting,
                    Some(phase.to_owned()),
                    received,
                    total,
                )
            }
        };
        Self {
            distro: env.distro,
            wsl_version: u32::from(env.wsl_version),
            is_default: env.is_default,
            state,
            progress_phase,
            received_bytes,
            total_bytes,
            root_id: env.root_id.map(|id| id.to_string()),
            last_error: env.last_error,
        }
    }
}

#[derive(JsObject)]
#[prop(exact)]
pub struct ConnectRoot {
    pub root_id: String,
    pub endpoint: String,
    pub bearer: String,
    pub name: Option<String>,
    pub client_instance: Option<String>,
}

pub(super) fn fleet_owner(this: &Instance<ApplicationHost>) -> Result<Arc<Owner>, String> {
    this.with(|host| match host.client {
        ApplicationClient::Root => Ok(host.owner.clone()),
        _ => Err("Root fleet requires the shell's application Host".into()),
    })
}

pub(super) async fn desktop_fleet_owner(
    this: &Instance<ApplicationHost>,
) -> Result<Arc<Owner>, String> {
    let owner = fleet_owner(this)?;
    if !owner.is_desktop_local_host().await {
        return Err("Fleet management requires the primary desktop Host".into());
    }
    Ok(owner)
}

#[class]
pub struct RootSubscription {
    owner: Arc<Owner>,
    subscription: Arc<Subscription>,
    video: Option<RoomVideo>,
}

impl RootSubscription {
    pub(super) fn new(
        owner: Arc<Owner>,
        subscription: Subscription,
        video: Option<RoomVideo>,
    ) -> Self {
        Self {
            owner,
            subscription: Arc::new(subscription),
            video,
        }
    }
}

impl Drop for RootSubscription {
    fn drop(&mut self) {
        if let Some(video) = &self.video {
            video.close();
        }
        let subscription = self.subscription.clone();
        let _ = self.owner.spawn(async move { subscription.close().await });
    }
}

#[class]
impl RootSubscription {
    pub async fn next(this: Instance<Self>) -> Result<JsonValue, String> {
        let (owner, subscription, video) = this.with(|item| {
            (
                item.owner.clone(),
                item.subscription.clone(),
                item.video.clone(),
            )
        });
        drop(this);
        execute(owner.clone(), async move {
            let mut event = subscription.next().await;
            if let Some(video) = video {
                match &mut event {
                    Ok(Some(value)) => video.observe(&owner, value)?,
                    _ => video.close(),
                }
            }
            Ok(event?.unwrap_or(JsonValue::Null))
        })
        .await
    }

    pub async fn close(this: Instance<Self>) -> Result<(), String> {
        this.with(|item| {
            if let Some(video) = &item.video {
                video.close();
            }
        });
        let (owner, subscription) =
            this.with(|item| (item.owner.clone(), item.subscription.clone()));
        drop(this);
        execute(owner, async move { subscription.close().await }).await
    }
}
