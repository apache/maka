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

//! In-memory tab ownership preventing concurrent sessions from colliding on the same tab.

use super::provider::Provider;
use super::*;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum BrowserIdentity {
    Cdp {
        port: u16,
        debugger: String,
    },
    Extension {
        adapter: String,
        extension: String,
        instance: String,
        generation: String,
    },
}

impl BrowserIdentity {
    pub(super) fn new(provider: &BrowserConnection, generation: &str) -> Result<Self, ToolError> {
        let url = Cdp::url(generation, provider)?;
        Ok(Self::Cdp {
            port: url.port_or_known_default().unwrap(),
            debugger: match url.query() {
                Some(query) => format!("{}?{query}", url.path()),
                None => url.path().to_owned(),
            },
        })
    }

    pub(super) fn of(provider: &Provider, generation: &str) -> Result<Self, ToolError> {
        match provider {
            Provider::Cdp(cdp) => Self::new(cdp, generation),
            Provider::Extension { connection, .. } => {
                let id = connection.identity();
                Ok(Self::Extension {
                    adapter: id.adapter.clone(),
                    extension: id.extension_id.clone(),
                    instance: id.instance_id.clone(),
                    generation: id.generation.clone(),
                })
            }
        }
    }

    pub(super) fn tab(&self, id: &str) -> TabIdentity {
        TabIdentity {
            browser: self.clone(),
            tab: id.to_owned(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct TabIdentity {
    pub(super) browser: BrowserIdentity,
    pub(super) tab: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Origin {
    AgentCreated,
    UserClaimed,
}

pub(super) struct Lease {
    pub(super) owner: uuid::Uuid,
    pub(super) origin: Origin,
    pub(super) provider: Option<Provider>,
    pub(super) generation: String,
}

#[derive(Default)]
pub(crate) struct Host {
    pub(super) tabs: HashMap<TabIdentity, Lease>,
    pub(super) owned_inputs: HashMap<TabIdentity, std::sync::Arc<super::owned_input::Resource>>,
    pub(super) downloads: super::downloads::Store,
    pub(super) closed: HashSet<TabIdentity>,
}

impl Host {
    pub(super) fn visible(&self, tab: &TabIdentity, owner: uuid::Uuid) -> bool {
        !self.closed.contains(tab) && self.tabs.get(tab).is_none_or(|lease| lease.owner == owner)
    }

    pub(super) fn check_tab_owner(
        &self,
        tab: &TabIdentity,
        owner: uuid::Uuid,
    ) -> Result<(), ToolError> {
        if let Some(lease) = self.tabs.get(tab)
            && lease.owner != owner
        {
            return Err(failed("Tab is owned by another session"));
        }
        Ok(())
    }

    pub(super) fn use_tab(
        &mut self,
        tab: &TabIdentity,
        owner: uuid::Uuid,
    ) -> Result<(), ToolError> {
        self.check_tab_owner(tab, owner)?;
        self.closed.remove(tab);
        self.tabs.entry(tab.clone()).or_insert(Lease {
            owner,
            origin: Origin::UserClaimed,
            provider: None,
            generation: String::new(),
        });
        Ok(())
    }

    pub(super) fn created(
        &mut self,
        tab: TabIdentity,
        owner: uuid::Uuid,
        provider: Provider,
        generation: String,
    ) {
        self.closed.remove(&tab);
        self.tabs.insert(
            tab,
            Lease {
                owner,
                origin: Origin::AgentCreated,
                provider: Some(provider),
                generation,
            },
        );
    }

    pub(super) fn check_owned_input(&self, identity: &TabIdentity) -> Result<(), ToolError> {
        if let Some(existing) = self.owned_inputs.get(identity) {
            existing.check_settled()?;
        }
        Ok(())
    }

    pub(super) fn reserve_owned_input(
        &mut self,
        identity: &TabIdentity,
        pending: std::sync::Arc<super::owned_input::Resource>,
    ) -> Result<(), ToolError> {
        self.check_owned_input(identity)?;
        self.owned_inputs.insert(identity.clone(), pending);
        Ok(())
    }

    pub(super) fn take_agent_created(
        &mut self,
        owner: uuid::Uuid,
    ) -> Vec<(TabIdentity, Provider, String)> {
        let mut to_close = Vec::new();
        self.tabs.retain(|id, lease| {
            if lease.owner != owner {
                return true;
            }
            if lease.origin == Origin::AgentCreated
                && let Some(provider) = lease.provider.take()
            {
                to_close.push((id.clone(), provider, std::mem::take(&mut lease.generation)));
            }
            false
        });
        for (id, _, _) in &to_close {
            self.closed.insert(id.clone());
        }
        to_close
    }
}
