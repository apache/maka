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

use maka_plugin_core::{composition::InstanceId, deployment::DeploymentRef};
use std::sync::Arc;
use uuid::Uuid;

/// Host-authenticated transport principal for management-scope checks.
/// There is deliberately no serialized representation or guest constructor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostCallerAuthority {
    Local,
    AuthenticatedPeer(super::host::PeerId),
}

/// Equality-only origin captured by the trusted Host policy. This is neither a
/// grant nor a bearer handle. Services still need independent method admission
/// and the original request lifetime before using an associated resource.
/// There is deliberately no serialized representation or guest constructor.
#[derive(Clone, Debug)]
pub struct Caller {
    incarnation: Arc<()>,
    source: DeploymentRef,
    consumer: InstanceId,
    mount: Uuid,
    authenticated_root: Option<String>,
    host_authority: Option<HostCallerAuthority>,
}
impl Caller {
    /// A trusted policy derives these facts from its private channel evidence.
    /// Reuse the same incarnation only within that original approval lifetime.
    /// A fresh marker makes identical external observations a different caller.
    pub fn new(
        incarnation: Arc<()>,
        source: DeploymentRef,
        consumer: InstanceId,
        mount: Uuid,
    ) -> Self {
        Self {
            incarnation,
            source,
            consumer,
            mount,
            authenticated_root: None,
            host_authority: None,
        }
    }
}
impl Caller {
    pub(super) fn with_authenticated_root(mut self, root: Option<String>) -> Self {
        self.authenticated_root = root;
        self
    }

    pub(super) fn with_host_authority(mut self, authority: Option<HostCallerAuthority>) -> Self {
        self.host_authority = authority;
        self
    }

    /// Directory-bound source Root of the authenticated Host peer.
    pub fn authenticated_root(&self) -> Option<&str> {
        self.authenticated_root.as_deref()
    }

    /// Host-authenticated sender principal for live `can_manage_host` verification.
    pub fn host_authority(&self) -> Option<&HostCallerAuthority> {
        self.host_authority.as_ref()
    }
}
impl PartialEq for Caller {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.incarnation, &other.incarnation)
            && self.source == other.source
            && self.consumer == other.consumer
            && self.mount == other.mount
    }
}
impl Eq for Caller {}
