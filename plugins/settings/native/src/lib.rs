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

//! Root-owned settings as an ordinary compiled capability, activated only by composition.
mod catalog_models;
pub(crate) mod channels;
mod connections;
pub mod contract;
mod credential;
pub mod dictation;
pub mod model_shares;
pub mod network;
pub mod preferences;
mod service;
mod setup;
mod shell_candidates;
pub mod storage;
pub mod usage;
mod usage_cache;
use futures_util::future::BoxFuture;
use maka_agent_facts::language::LanguagePreference;
use maka_host_runtime::application::{NativeActivation, NativeOwner, NativeRegistry};
use schemars::JsonSchema;
use serde::Deserialize;
use std::sync::Arc;
#[derive(Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Configuration {
    #[serde(default)]
    locale: String,
}

fn configuration_schema() -> serde_json::Value {
    serde_json::to_value(schemars::schema_for!(Configuration))
        .expect("settings configuration schema is serializable")
}

pub const IMPLEMENTATION: &str = "maka.settings";
pub const EXPORT: &str = "Settings";
pub const CHANNEL_RUNTIME_EXPORT: &str = "ChannelRuntime";
pub fn provide(
    registry: &mut NativeRegistry,
    catalog: Arc<maka_providers::catalog::Catalog>,
) -> Result<(), String> {
    provide_with_configuration_root(registry, catalog, None)
}

/// Select a separate trusted configuration Root without copying credentials into
/// the worker State Root. The embedding retains its owner through Host shutdown.
pub fn provide_with_configuration_root(
    registry: &mut NativeRegistry,
    catalog: Arc<maka_providers::catalog::Catalog>,
    configuration_root: Option<Arc<maka_event_log::root::RootOwner>>,
) -> Result<(), String> {
    provide_with_resources(registry, catalog, configuration_root, None)
}

pub fn provide_with_resources(
    registry: &mut NativeRegistry,
    catalog: Arc<maka_providers::catalog::Catalog>,
    configuration_root: Option<Arc<maka_event_log::root::RootOwner>>,
    model_shares: Option<Arc<dyn model_shares::ModelShareNetwork>>,
) -> Result<(), String> {
    for (implementation, export, contract) in [
        (IMPLEMENTATION, EXPORT, contract::contract()),
        ("maka.settings.setup", "Setup", contract::setup_contract()),
        (
            "maka.settings.authentication",
            "Authentication",
            contract::authentication_contract(),
        ),
    ] {
        let catalog = catalog.clone();
        let injected = configuration_root.clone();
        let model_shares = model_shares.clone();
        registry.insert(
            implementation.into(),
            Arc::new(move |context, input| {
                let contract = contract.clone();
                let catalog = catalog.clone();
                let injected = injected.clone();
                let model_shares = model_shares.clone();
                Box::pin(async move {
                    let opened = async {
                        let configuration: Configuration = serde_json::from_value(input)
                            .map_err(|_| "settings_configuration_invalid".to_owned())?;
                        let native_language = maka_agent_facts::language::Language::system();
                        let persistence = context
                            .persistence()
                            .ok_or("settings_requires_persistence")?;
                        let root = persistence
                            .store()
                            .owned_root()
                            .map_err(|_| "settings_root_unavailable")?;
                        let storage_tracker_root_id =
                            (implementation == IMPLEMENTATION).then(|| root.root_id().to_owned());
                        let models_dir = root.canonical_path().join("dictation-models");
                        let store = Arc::new(
                            maka_config::ConfigurationStore::for_root(injected.unwrap_or(root))
                                .await
                                .map_err(|_| "settings_store_unavailable")?,
                        );
                        Ok::<_, String>(Arc::new(service::Settings {
                            source: persistence.source().clone(),
                            catalog,
                            configuration: store,
                            log: persistence.store().clone(),
                            storage_tracker_root_id,
                            model_shares,
                            dictation_models: Arc::new(
                                dictation::models::ManagedModelManager::new(models_dir),
                            ),
                            dictation_sidecar: Arc::new(dictation::sidecar::SidecarManager::new(
                                dictation::sidecar::SidecarRuntimeSpec::discover_default(),
                            )),
                            channel_deployment: Arc::new(channels::DeploymentIndex::new(
                                persistence.plan(),
                            )),
                            usage_limits_cache: Arc::new(usage_cache::UsageLimitsCache::new()),
                            configured_locale: LanguagePreference::from_locale(
                                &configuration.locale,
                            ),
                            native_language,
                        }))
                    }
                    .await;
                    match opened {
                        Ok(owner) => {
                            let mut exports = std::collections::BTreeMap::from([(
                                export.into(),
                                maka_plugin_core::runtime::Published {
                                    contract,
                                    value: owner.clone()
                                        as Arc<dyn maka_host_runtime::application::Handler>,
                                },
                            )]);
                            if implementation == IMPLEMENTATION {
                                exports.insert(
                                    CHANNEL_RUNTIME_EXPORT.into(),
                                    maka_plugin_core::runtime::Published {
                                        contract: contract::channel_runtime_contract(),
                                        value: Arc::new(service::ChannelRuntime(owner.clone()))
                                            as Arc<dyn maka_host_runtime::application::Handler>,
                                    },
                                );
                            }
                            NativeActivation {
                                exports: Ok(exports),
                                owner,
                            }
                        }
                        Err(error) => NativeActivation {
                            exports: Err(error),
                            owner: Arc::new(Uninitialized),
                        },
                    }
                })
            }),
        )?;
    }
    Ok(())
}
struct Uninitialized;
impl NativeOwner for Uninitialized {
    fn prepare_retirement(
        &self,
    ) -> Option<Box<dyn maka_host_runtime::application::NativeRetirement>> {
        Some(Box::new(()))
    }
    fn close(&self) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
}

pub fn native() -> maka_plugin_core::package::NativeDefinition {
    maka_plugin_core::package::NativeDefinition::new(
        IMPLEMENTATION,
        configuration_schema(),
        [
            (EXPORT, contract::contract()),
            (CHANNEL_RUNTIME_EXPORT, contract::channel_runtime_contract()),
        ],
    )
}

pub fn native_authentication() -> maka_plugin_core::package::NativeDefinition {
    maka_plugin_core::package::NativeDefinition::new(
        "maka.settings.authentication",
        configuration_schema(),
        [("Authentication", contract::authentication_contract())],
    )
}

pub fn native_setup() -> maka_plugin_core::package::NativeDefinition {
    maka_plugin_core::package::NativeDefinition::new(
        "maka.settings.setup",
        configuration_schema(),
        [("Setup", contract::setup_contract())],
    )
}
