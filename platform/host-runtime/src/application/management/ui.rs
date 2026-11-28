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

use super::*;
use maka_plugin_core::deployment::management::{UiCatalog, UiInstance, UiRead, UiWatch};

pub(super) fn build_ui_catalog(loaded: &LoadedDeployment) -> Result<UiCatalog> {
    let plan = loaded.plan();
    let packages: std::collections::BTreeMap<_, _> = loaded
        .packages()
        .iter()
        .map(|package| (package.application_ref(), package))
        .collect();
    let instances = plan
        .instances()
        .values()
        .filter(|instance| !instance.disabled)
        .filter_map(|instance| instance.ui_entry().map(|entry| (instance, entry)))
        .map(|(instance, entry)| {
            Ok(UiInstance {
                instance: instance.identity.clone(),
                definition_basis: plan
                    .definition_basis(&instance.identity)
                    .map_err(|error| error.to_string())?,
                binding_basis: plan
                    .binding_basis(&instance.identity)
                    .map_err(|error| error.to_string())?,
                path: instance.path.clone(),
                package: instance.package.clone(),
                presentation: packages
                    .get(&instance.package)
                    .map(|package| package.manifest().presentation())
                    .unwrap_or_default(),
                configuration: instance.configuration.clone(),
                module: entry.module.clone(),
                contributions: entry.contributions.clone(),
                imports: instance
                    .bindings
                    .iter()
                    .map(|(name, bindings)| (name.clone(), bindings.len()))
                    .collect(),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(UiCatalog {
        source: loaded.source().reference.clone(),
        ui: plan.ui().cloned(),
        instances,
    })
}

impl Manager {
    pub(super) async fn read_ui(&self, input: Value) -> Result<Value> {
        let request: UiRead = serde_json::from_value(input).map_err(|error| error.to_string())?;
        let source = match request.source {
            Some(source) => source,
            None => self.metadata().await?.source.reference,
        };
        if source.state_domain != self.source.state_domain
            || source.deployment != self.source.deployment
        {
            return Err("foreign managed deployment source".into());
        }
        if let Some(cached) = &self.initial_ui
            && cached.source == source
        {
            return serde_json::to_value(cached.as_ref()).map_err(|error| error.to_string());
        }
        let loaded = self.source_at(Some(source)).await?;
        let catalog = build_ui_catalog(&loaded)?;
        serde_json::to_value(catalog).map_err(|error| error.to_string())
    }

    pub(super) async fn watch(&self, input: Value, context: Context) -> Result<Value> {
        let request: UiWatch = serde_json::from_value(input).map_err(|error| error.to_string())?;
        if request.source.state_domain != self.source.state_domain
            || request.source.deployment != self.source.deployment
        {
            return Err("foreign managed deployment source".into());
        }
        let mut changes = self
            .store
            .subscribe_application(request.source)
            .map_err(|error| error.to_string())?;
        loop {
            let source = tokio::select! {
                biased;
                () = context.scope().cancellation.cancelled() => return Ok(Value::Null),
                source = changes.next() => source.map_err(|error| error.to_string())?,
            };
            context
                .emit(serde_json::to_value(source).map_err(|error| error.to_string())?)
                .await?;
        }
    }
}
