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

use super::{ApplicationClient, ApplicationHost, Owner, execute};
use maka_app_client::{
    RootConnectionState as FleetConnectionState, RootKind as FleetRootKind,
    RootSubscription as Subscription,
};
use nsh_core::{JsonValue, prelude::*};
use std::sync::Arc;

#[derive(PropEnum)]
pub enum RootKind {
    Local,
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
    pub state: RootConnectionState,
    pub rtt_ms: Option<u32>,
    pub last_error: Option<String>,
    pub connected: bool,
    pub connecting: bool,
    pub mirrored: bool,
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
                FleetRootKind::Remote => RootKind::Remote,
            },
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
            connected: info.connected,
            connecting: info.connecting,
            mirrored: info.mirrored,
            admission: info.admission,
            host_fs: info.kind == FleetRootKind::Local && local_filesystem,
            endpoints: info.endpoints,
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

#[class]
pub struct RootSubscription {
    owner: Arc<Owner>,
    subscription: Arc<Subscription>,
}

impl RootSubscription {
    pub(super) fn new(owner: Arc<Owner>, subscription: Subscription) -> Self {
        Self {
            owner,
            subscription: Arc::new(subscription),
        }
    }
}

impl Drop for RootSubscription {
    fn drop(&mut self) {
        let subscription = self.subscription.clone();
        let _ = self.owner.spawn(async move { subscription.close().await });
    }
}

#[class]
impl RootSubscription {
    pub async fn next(this: Instance<Self>) -> Result<JsonValue, String> {
        let (owner, subscription) =
            this.with(|item| (item.owner.clone(), item.subscription.clone()));
        drop(this);
        execute(owner, async move {
            Ok(subscription.next().await?.unwrap_or(JsonValue::Null))
        })
        .await
    }

    pub async fn close(this: Instance<Self>) -> Result<(), String> {
        let (owner, subscription) =
            this.with(|item| (item.owner.clone(), item.subscription.clone()));
        drop(this);
        execute(owner, async move { subscription.close().await }).await
    }
}

#[cfg(test)]
mod tests;
