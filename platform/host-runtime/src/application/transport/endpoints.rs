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

//! One captured endpoint set; declarations never become executable bindings.
use super::Grant;
use super::{Description, Endpoint};
use crate::application::Result;
use crate::application::{CapturedImport, Client};
use maka_plugin_core::{composition::InstanceId, contract::Interface};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// One trusted exposure through an explicit Host consumer and declared import.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostEndpoint {
    pub consumer: InstanceId,
    pub import: String,
    pub grant: Grant,
}
impl HostEndpoint {
    pub fn validate(&self) -> Result<()> {
        if self.consumer.validate().is_err()
            || self.import.is_empty()
            || self.grant.methods.is_empty()
            || self.grant.methods.iter().any(|method| method.is_empty())
        {
            return Err("invalid Host endpoint selection or grant".into());
        }
        Ok(())
    }
}
#[derive(Clone)]
pub struct Endpoints {
    entries: BTreeMap<String, Entry>,
    pub(super) startup_error: Option<String>,
}
#[derive(Clone)]
enum Entry {
    Ready(Box<Endpoint>),
    Unavailable {
        description: Description,
        allowed_methods: Option<std::sync::Arc<BTreeSet<String>>>,
    },
}
impl From<BTreeMap<String, Endpoint>> for Endpoints {
    fn from(endpoints: BTreeMap<String, Endpoint>) -> Self {
        Self {
            entries: endpoints
                .into_iter()
                .map(|(name, endpoint)| (name, Entry::Ready(Box::new(endpoint))))
                .collect(),
            startup_error: None,
        }
    }
}
impl Endpoints {
    pub async fn start(
        client: &Client,
        selections: &BTreeMap<String, HostEndpoint>,
    ) -> Result<Endpoints> {
        // Reject malformed selectors and grants before waiting for initialization.
        // These observations own no jobs; all initializers belong to Application.
        drop(Self::capture(client, selections).await?);
        for consumer in selections
            .values()
            .map(|endpoint| &endpoint.consumer)
            .collect::<BTreeSet<_>>()
        {
            // A failed consumer can yield only a declaration in the final capture.
            // Closing or invalid configuration still fails that exact owner request.
            let _ = client.ready_instance(consumer).await;
        }
        Self::capture(client, selections).await
    }
    pub async fn capture(
        client: &Client,
        selections: &BTreeMap<String, HostEndpoint>,
    ) -> Result<Endpoints> {
        if selections.is_empty() {
            return Err("invalid Host endpoint selections".into());
        }
        let mut endpoints = Endpoints::empty();
        for (name, selection) in selections {
            selection.validate()?;
            let captured = client
                .capture_import(selection.consumer.clone(), selection.import.clone())
                .await?;
            endpoints.insert(name.clone(), captured, selection.grant.clone())?;
        }
        endpoints.startup_error = client.snapshot().startup_error;
        endpoints.validate()?;
        Ok(endpoints)
    }

    fn empty() -> Self {
        Self {
            entries: BTreeMap::new(),
            startup_error: None,
        }
    }
    fn insert(&mut self, name: String, import: CapturedImport, grant: Grant) -> Result<()> {
        let entry = match import {
            CapturedImport::Ready(binding) => {
                Entry::Ready(Box::new(Endpoint::new(binding, grant)?))
            }
            CapturedImport::Unavailable {
                provider,
                export,
                contract,
                allowed_methods,
            } => {
                super::policy::check_grant(&contract, allowed_methods.as_deref(), &grant)?;
                Entry::Unavailable {
                    description: Description {
                        provider,
                        export,
                        contract,
                        registration_epoch: None,
                    },
                    allowed_methods,
                }
            }
        };
        if self.entries.insert(name, entry).is_some() {
            return Err("duplicate Application endpoint".into());
        }
        Ok(())
    }
    pub(super) fn validate(&self) -> Result<()> {
        if self.entries.keys().any(|name| name.is_empty()) {
            return Err("invalid Application endpoints".into());
        }
        Ok(())
    }
    pub(super) fn get(&self, name: &str) -> Option<&Endpoint> {
        match self.entries.get(name)? {
            Entry::Ready(endpoint) => Some(endpoint),
            Entry::Unavailable { .. } => None,
        }
    }
    /// Methods authorized for this endpoint by the consumer's declared import surface.
    pub(crate) fn authorized_methods(&self, name: &str) -> Result<BTreeSet<String>> {
        let entry = self
            .entries
            .get(name)
            .ok_or("unknown Application endpoint")?;
        let (contract, allowed) = match entry {
            Entry::Ready(endpoint) => (
                endpoint.binding.contract(),
                endpoint.binding.allowed_methods(),
            ),
            Entry::Unavailable {
                description,
                allowed_methods,
            } => (&description.contract, allowed_methods.as_deref()),
        };
        let Interface::Service { methods } = &contract.interface else {
            return Err("Application endpoint requires a service".into());
        };
        Ok(methods
            .keys()
            .filter(|method| allowed.is_none_or(|subset| subset.contains(method.as_str())))
            .cloned()
            .collect())
    }
    pub fn epochs(&self) -> BTreeMap<String, Option<uuid::Uuid>> {
        self.entries
            .iter()
            .map(|(name, entry)| {
                (
                    name.clone(),
                    match entry {
                        Entry::Ready(endpoint) => Some(endpoint.binding.registration_epoch()),
                        Entry::Unavailable { .. } => None,
                    },
                )
            })
            .collect()
    }
    pub(super) fn descriptions(&self) -> BTreeMap<String, Description> {
        self.entries
            .iter()
            .map(|(name, entry)| {
                (
                    name.clone(),
                    match entry {
                        Entry::Ready(endpoint) => Description {
                            provider: endpoint.binding.provider().instance().clone(),
                            export: endpoint.binding.export().into(),
                            contract: endpoint.binding.contract().clone(),
                            registration_epoch: Some(endpoint.binding.registration_epoch()),
                        },
                        Entry::Unavailable { description, .. } => description.clone(),
                    },
                )
            })
            .collect()
    }
}
