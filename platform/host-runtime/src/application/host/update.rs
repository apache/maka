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

use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub type Handler =
    for<'a> fn(Context<'a>, Request) -> futures_util::future::BoxFuture<'a, super::Result<Status>>;

pub struct Context<'a> {
    host: &'a super::Host,
    peer_id: super::PeerId,
}

impl Context<'_> {
    pub fn generation(&self) -> Option<&str> {
        self.host.options.generation.as_deref()
    }

    pub fn root(&self) -> &std::path::Path {
        self.host.root.canonical_path()
    }

    pub async fn authorize(&self) -> super::Result<tokio::sync::MutexGuard<'_, ()>> {
        let gate = self.host.access_gate.lock().await;
        if self.host.peer_grant(&self.peer_id).await? != Some(super::PeerGrant::Device) {
            return Err("Host update access denied".into());
        }
        Ok(gate)
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Request {
    Status,
    Check,
    Apply {
        target: Target,
        version: String,
        when_idle: bool,
    },
    Cancel {
        target: Target,
    },
    SetPolicy {
        target: Target,
        policy: Policy,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Target {
    pub deployment_id: Uuid,
    pub config_revision: u64,
    pub policy_revision: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Policy {
    Manual,
    Nightly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    Idle,
    Waiting,
    Updating,
    Failed,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Status {
    pub target: Target,
    pub policy: Policy,
    pub current_version: String,
    pub available_version: Option<String>,
    pub phase: Phase,
    pub last_error: Option<String>,
    pub active_calls: usize,
    pub nightly_supported: bool,
    pub can_cancel: bool,
}

impl super::Host {
    pub fn supports_host_update(&self) -> bool {
        self.options.update.is_some()
    }

    pub(super) async fn host_update(
        &self,
        authority: super::Authority,
        request: Request,
    ) -> super::Result<Status> {
        let super::Authority::AuthenticatedPeer { peer_id } = authority else {
            return Err("Host updates require an authenticated device".into());
        };
        let context = Context {
            host: self,
            peer_id,
        };
        drop(context.authorize().await?);
        let handle = self.options.update.ok_or("Host updates unavailable")?;
        if matches!(
            request,
            Request::Apply {
                when_idle: false,
                ..
            }
        ) && self.status().active_calls > 0
        {
            return Err("Host has active calls; request an idle update instead".into());
        }
        let mut status = handle(context, request).await?;
        status.active_calls = self.status().active_calls;
        Ok(status)
    }
}
