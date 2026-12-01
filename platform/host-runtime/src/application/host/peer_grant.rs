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

use super::{Configuration, DeploymentRef, Result, publication_grant};
use crate::application::transport::Endpoints;
use maka_config::ConfigurationStore;
use maka_event_log::applications::LoadedDeployment;
use maka_plugin_core::{composition::InstanceId, plan::Provider};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

type Routes<'a> = BTreeMap<&'a str, (&'a InstanceId, &'a str)>;

fn grant(
    source: &DeploymentRef,
    configuration: &Configuration,
    routes: Routes<'_>,
) -> Result<String> {
    let Configuration::PublicHost {
        endpoints, native, ..
    } = configuration;
    // Package revisions and product method ownership are not permissions.
    let native: BTreeSet<_> = native.iter().collect();
    let scope = serde_json::to_vec(&(
        &source.state_domain,
        source.deployment,
        endpoints,
        native,
        routes,
    ))
    .map_err(|error| error.to_string())?;
    Ok(format!(
        "host.peer.v1:{}",
        hex::encode(Sha256::digest(scope))
    ))
}

pub(super) fn captured(
    source: &DeploymentRef,
    configuration: &Configuration,
    endpoints: &Endpoints,
) -> Result<String> {
    grant(source, configuration, endpoints.routes().collect())
}

pub(super) fn planned(loaded: &LoadedDeployment, configuration: &Configuration) -> Result<String> {
    let Configuration::PublicHost { endpoints, .. } = configuration;
    let mut routes = BTreeMap::new();
    for (name, endpoint) in endpoints {
        let bindings = loaded
            .plan()
            .instances()
            .get(&endpoint.consumer)
            .and_then(|consumer| consumer.bindings.get(&endpoint.import));
        let Some([binding]) = bindings.map(Vec::as_slice) else {
            return Err(format!("Host endpoint {name:?} requires one provider").into());
        };
        let Provider::Local { instance, export } = &binding.provider else {
            return Err(format!("Host endpoint {name:?} requires a local provider").into());
        };
        routes.insert(name.as_str(), (instance, export.as_str()));
    }
    grant(&loaded.source().reference, configuration, routes)
}

/// Convert only device grants accepted by the pre-upgrade publication.
/// The caller holds the Root lease and must do this before advancing the source.
pub async fn migrate(
    access: &ConfigurationStore,
    loaded: &LoadedDeployment,
    configuration: &Configuration,
) -> Result<()> {
    let old = publication_grant(&loaded.source().reference, configuration)?;
    let current = planned(loaded, configuration)?;
    access
        .migrate_host_peer_grants(old, current)
        .await
        .map_err(|error| error.to_string())
}
