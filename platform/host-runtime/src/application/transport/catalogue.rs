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

//! Read-only facts from actual captured Host registrations.
use super::{Endpoints, wire};
use crate::application::Result;
use maka_plugin_core::{
    composition::InstanceId,
    contract::{Contract, Interface, Transport},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use tokio::io::{AsyncRead, AsyncWrite, BufReader};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Description {
    pub provider: InstanceId,
    pub export: String,
    pub contract: Contract,
    /// None is a checked declaration without a current executable registration.
    pub registration_epoch: Option<Uuid>,
}
impl Description {
    fn validate_metadata(&self, name: &str) -> Result<()> {
        if name.is_empty()
            || self.registration_epoch.is_some_and(|epoch| epoch.is_nil())
            || self.provider.validate().is_err()
            || self.export.is_empty()
            || self.contract.transport != Transport::Remote
            || !matches!(self.contract.interface, Interface::Service { .. })
        {
            return Err("invalid Host endpoint description".into());
        }
        Ok(())
    }
}
/// This catalogue is received over the embedding's authenticated bootstrap.
/// It grants no admission and never constructs a Host Binding from metadata.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalogue {
    endpoints: BTreeMap<String, Description>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    startup_error: Option<String>,
}
#[derive(Clone, Debug)]
pub struct Selection {
    pub(super) endpoint: String,
    pub(super) description: Description,
}
impl Selection {
    pub fn description(&self) -> &Description {
        &self.description
    }
}
impl Catalogue {
    pub fn captured(endpoints: &Endpoints) -> Self {
        Self {
            endpoints: endpoints.descriptions(),
            startup_error: endpoints.startup_error.clone(),
        }
    }
    /// Diagnostic only; endpoint registration and admission stay independent.
    pub fn startup_error(&self) -> Option<&str> {
        self.startup_error.as_deref()
    }

    pub fn epochs(&self) -> BTreeMap<String, Option<Uuid>> {
        self.endpoints
            .iter()
            .map(|(name, description)| (name.clone(), description.registration_epoch))
            .collect()
    }
    pub fn check_names<'a>(&self, names: impl Iterator<Item = &'a String>) -> Result<()> {
        if !self.endpoints.keys().eq(names) {
            return Err("Host endpoint catalogue differs from configured selections".into());
        }
        Ok(())
    }
    pub fn describe(&self, endpoint: &str) -> Result<&Description> {
        self.endpoints
            .get(endpoint)
            .ok_or("Host endpoint not found".into())
    }
    pub fn select(&self, endpoint: &str) -> Result<Selection> {
        let description = self.describe(endpoint)?.clone();
        if description.registration_epoch.is_none() {
            return Err("Host endpoint is unavailable".into());
        }
        Ok(Selection {
            endpoint: endpoint.into(),
            description,
        })
    }
    /// Preserve buffered bytes from the exact same physical bootstrap stream.
    /// Receiving metadata does not authorize calls or retarget an old selection.
    pub async fn read<R: AsyncRead + Unpin>(reader: R) -> Result<(Self, BufReader<R>)> {
        let mut reader = wire::Reader::new(reader);
        let catalogue: Self = reader.read().await?;
        let catalogue = catalogue.checked().await?;
        Ok((catalogue, reader.inner))
    }
    pub fn validate(&self) -> Result<()> {
        maka_plugin_core::with_validation_cache(|| {
            for (name, description) in &self.endpoints {
                description.validate_metadata(name)?;
                description.contract.validate().map_err(|e| e.to_string())?;
            }
            Ok(())
        })
    }

    pub(crate) async fn checked_refresh(self, current: &Self) -> Result<Self> {
        for (name, description) in &self.endpoints {
            if current
                .endpoints
                .get(name)
                .is_none_or(|old| old.contract != description.contract)
            {
                return self.checked().await;
            }
            description.validate_metadata(name)?;
        }
        Ok(self)
    }

    /// Schema compilation must not occupy the async caller's poll stack.
    pub(crate) async fn checked(self) -> Result<Self> {
        tokio::task::spawn_blocking(move || {
            self.validate()?;
            Ok(self)
        })
        .await
        .map_err(|error| format!("Host catalogue validation task: {error}"))?
    }
    /// Only the trusted embedding publishes the actual captured catalogue.
    pub async fn write<W: AsyncWrite + Unpin>(&self, writer: &mut W) -> Result<()> {
        wire::write(writer, self).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn catalogue(epoch: Uuid) -> Catalogue {
        serde_json::from_value(json!({"endpoints": {"svc": {
            "provider": [Uuid::from_u128(1)],
            "export": "svc",
            "registration_epoch": epoch,
            "contract": {
                "name": "example", "version": 1, "transport": "remote",
                "interface": {"kind": "service", "methods": {
                    "read": {"mode": "query", "input": {"type": "string"},
                             "output": {"type": "integer"}, "resources": {}}
                }}
            }
        }}}))
        .unwrap()
    }

    #[tokio::test]
    async fn refresh_checks_metadata_and_changed_schemas_before_accepting_new_registrations() {
        let current = catalogue(Uuid::new_v4()).checked().await.unwrap();
        let epoch = Uuid::new_v4();
        let next = catalogue(epoch).checked_refresh(&current).await.unwrap();
        assert_eq!(
            next.describe("svc").unwrap().registration_epoch,
            Some(epoch)
        );
        assert!(
            catalogue(Uuid::nil())
                .checked_refresh(&current)
                .await
                .is_err()
        );

        let mut changed = serde_json::to_value(&next).unwrap();
        changed["endpoints"]["svc"]["contract"]["interface"]["methods"]["read"]["output"] =
            json!({"type": "invalid"});
        let changed: Catalogue = serde_json::from_value(changed).unwrap();
        assert!(changed.checked_refresh(&current).await.is_err());
    }
}
