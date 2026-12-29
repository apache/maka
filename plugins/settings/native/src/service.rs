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

use crate::contract::*;
use futures_util::future::BoxFuture;
use maka_agent_facts::configuration::*;
use maka_host_runtime::application::{
    Context, Handler, HandlerError, HandlerResult, HandlerValue, NativeOwner,
};
use serde_json::Value;
use std::sync::Arc;
pub(crate) struct Settings {
    pub source: maka_plugin_core::deployment::DeploymentRef,
    pub catalog: Arc<maka_providers::catalog::Catalog>,
    pub configuration: Arc<maka_config::ConfigurationStore>,
    pub log: Arc<maka_event_log::root_store::RootStore>,
    pub storage_tracker_root_id: Option<String>,
    pub channel_deployment: Arc<super::channels::DeploymentIndex>,
    pub usage_limits_cache:
        Arc<super::usage_cache::UsageLimitsCache<super::usage_cache::UsageLimitsKey>>,
    pub configured_locale: maka_agent_facts::language::LanguagePreference,
    pub native_language: maka_agent_facts::language::Language,
    pub model_shares: Option<Arc<dyn super::model_shares::ModelShareNetwork>>,
    pub voice_assets: Arc<super::dictation::voice_assets_service::VoiceAssetsCoordinator>,
}

fn rejected(reason: ConfigurationRejection) -> Result<Value, String> {
    super::connections::encode(CatalogMutationResult::Rejected { reason })
}

fn catalog_result(result: maka_config::Result<CatalogMutationResult>) -> Result<Value, String> {
    match result {
        Ok(result) => super::connections::encode(result),
        // ConfigurationStore returns Invalid either before admission to SQL or
        // after confirmed rollback of its single transaction. Commit, rollback
        // and owner uncertainty must remain the original operation's Unknown.
        Err(maka_config::ConfigError::Invalid(_)) => rejected(ConfigurationRejection::InvalidInput),
        Err(_) => Err("settings_effect_unknown".into()),
    }
}

fn credential_result(
    result: maka_config::Result<CredentialMutationResult>,
) -> Result<Value, String> {
    match result {
        Ok(result) => super::connections::encode(result),
        Err(maka_config::ConfigError::Invalid(_)) => {
            super::connections::encode(CredentialMutationResult::Rejected {
                reason: ConfigurationRejection::InvalidInput,
            })
        }
        Err(_) => Err("settings_effect_unknown".into()),
    }
}
fn selectable(
    row: &ConnectionCatalogEntry,
    snapshot: Arc<maka_providers::catalog::Snapshot>,
) -> bool {
    row.enabled && maka_providers::definition(&row.provider, snapshot).is_ok()
}
use maka_providers::{model_metadata, model_request};
fn model_choice_from_metadata(
    row: &ConnectionCatalogEntry,
    model: &str,
    overrides: Option<&ModelOverride>,
    metadata: maka_providers::api::ModelMetadata,
) -> ModelChoice {
    let info = metadata.info;
    ModelChoice {
        provider_id: Some(row.provider.name.clone()),
        limits: Some(ModelLimitSettings {
            overrides: ModelLimits {
                context_window: overrides.and_then(|value| value.context_window),
                input_limit: overrides.and_then(|value| value.input_limit),
                max_output_tokens: overrides.and_then(|value| value.max_output_tokens),
                compaction_threshold: overrides.and_then(|value| value.compaction_threshold),
            },
            context_window: info.context_window,
            input_limit: info.input_limit,
            max_output_tokens: info.max_output_tokens,
        }),
        tools: Some(ModelToolPreferences {
            code_mode: overrides.and_then(|value| value.code_mode),
            code_mode_language: overrides.and_then(|value| value.code_mode_language),
            apply_patch: overrides.and_then(|value| value.apply_patch),
        }),
        selection: ModelSelection {
            host_root_id: None,
            service_tier: None,
            connection_id: row.connection_id.clone(),
            model_id: model.into(),
        },
        connection_name: row.name.clone(),
        label: info.display_name.unwrap_or_else(|| model.into()),
        default_thinking_level: metadata.default_thinking_level,
        thinking_levels: metadata.thinking_levels,
    }
}
async fn model_choice(
    row: &ConnectionCatalogEntry,
    model: &str,
    snapshot: Arc<maka_providers::catalog::Snapshot>,
) -> Option<ModelChoice> {
    let overrides = row.model_overrides.as_ref().and_then(|all| all.get(model));
    let metadata = model_metadata(row, model, overrides.cloned(), snapshot)
        .await
        .ok()?;
    Some(model_choice_from_metadata(row, model, overrides, metadata))
}
async fn model_defaults(
    row: &ConnectionCatalogEntry,
    model: &str,
    overrides: Option<&ModelOverride>,
    current: &maka_providers::api::ModelMetadata,
    snapshot: Arc<maka_providers::catalog::Snapshot>,
) -> Option<ModelDefaults> {
    let catalog_matched = snapshot
        .model_base(
            &row.provider.name,
            model,
            overrides.and_then(|value| value.catalog_model.as_ref()),
        )
        .is_some();
    let mut inherited = overrides.cloned().unwrap_or_default();
    inherited.display_name = None;
    inherited.context_window = None;
    inherited.input_limit = None;
    inherited.max_output_tokens = None;
    inherited.compaction_threshold = None;
    inherited.code_mode = None;
    inherited.code_mode_language = None;
    inherited.apply_patch = None;
    inherited.thinking_levels = None;
    inherited.default_thinking_level = None;
    let metadata = match model_metadata(row, model, Some(inherited), snapshot.clone()).await {
        Ok(metadata) => metadata,
        Err(error) => {
            tracing::warn!(%error, model_id = model, connection_id = %row.connection_id, "Model defaults unavailable");
            return None;
        }
    };
    let mut inherited_limits = overrides.cloned().unwrap_or_default();
    inherited_limits.input_limit = None;
    inherited_limits.max_output_tokens = None;
    let definition = match maka_providers::definition(&row.provider, snapshot) {
        Ok(definition) => definition,
        Err(error) => {
            tracing::warn!(%error, model_id = model, connection_id = %row.connection_id, "Model defaults unavailable");
            return None;
        }
    };
    let resolved = match definition
        .prepare(model_request(row, model, Some(inherited_limits)))
        .await
    {
        Ok(resolved) => resolved,
        Err(error) => {
            tracing::warn!(%error, model_id = model, connection_id = %row.connection_id, "Model defaults unavailable");
            return None;
        }
    };
    let max_output_tokens = resolved.info.max_output_tokens.unwrap_or_else(|| {
        let reply = maka_agent_facts::context::effective_output_limit(resolved.main_output_limit);
        let thinking = &resolved.provider_options["anthropic"]["thinking"];
        if matches!(
            resolved.protocol,
            maka_agent_ports::model::ProviderKind::Anthropic
        ) && thinking["type"] == "enabled"
        {
            reply + thinking["budgetTokens"].as_u64().unwrap_or(0)
        } else {
            reply
        }
    });
    Some(ModelDefaults {
        catalog_matched,
        label: metadata.info.display_name.unwrap_or_else(|| model.into()),
        context_window: metadata.info.context_window,
        input_limit: resolved.info.input_limit,
        max_output_tokens: Some(max_output_tokens),
        compaction_threshold: maka_agent_facts::context::default_compaction_threshold(
            current.info.input_limit,
        ),
        code_mode: maka_agent_facts::execution::ToolMode::default()
            == maka_agent_facts::execution::ToolMode::CodeMode,
        code_mode_language: Default::default(),
        apply_patch: maka_agent_facts::execution::EditingTools::for_model(
            model,
            &resolved.base_url,
            None,
        ) == maka_agent_facts::execution::EditingTools::ApplyPatch,
        thinking_levels: metadata.thinking_levels,
        default_thinking_level: metadata
            .default_thinking_level
            .filter(|level| current.thinking_levels.contains(level)),
    })
}
async fn resolved_model(
    catalog: &ConnectionCatalogSnapshot,
    target: &ConnectionTarget,
    preview: Option<ModelOverride>,
    snapshot: Arc<maka_providers::catalog::Snapshot>,
) -> DefaultModel {
    let row = catalog.connections.iter().find(|row| {
        row.connection_id == target.connection_id
            && selectable(row, snapshot.clone())
            && (preview.is_some() || row.enabled_model_ids.contains(&target.model_id))
    });
    if let Some(row) = row {
        let overrides = preview.or_else(|| {
            row.model_overrides
                .as_ref()
                .and_then(|all| all.get(&target.model_id))
                .cloned()
        });
        if let Ok(metadata) =
            model_metadata(row, &target.model_id, overrides.clone(), snapshot.clone()).await
        {
            let defaults = model_defaults(
                row,
                &target.model_id,
                overrides.as_ref(),
                &metadata,
                snapshot,
            )
            .await;
            return DefaultModel::Ready {
                choice: Box::new(model_choice_from_metadata(
                    row,
                    &target.model_id,
                    overrides.as_ref(),
                    metadata,
                )),
                defaults,
            };
        }
    }
    DefaultModel::Unavailable {
        target: target.clone(),
    }
}
async fn default_model(
    catalog: &ConnectionCatalogSnapshot,
    snapshot: Arc<maka_providers::catalog::Snapshot>,
) -> DefaultModel {
    match &catalog.default_target {
        None => DefaultModel::None,
        Some(target) => {
            let row = catalog.connections.iter().find(|row| {
                row.connection_id == target.connection_id
                    && selectable(row, snapshot.clone())
                    && row.enabled_model_ids.contains(&target.model_id)
            });
            let choice = match row {
                Some(row) => model_choice(row, &target.model_id, snapshot).await,
                None => None,
            };
            match choice {
                Some(choice) => DefaultModel::Ready {
                    choice: Box::new(choice),
                    defaults: None,
                },
                None => DefaultModel::Unavailable {
                    target: target.clone(),
                },
            }
        }
    }
}

impl Handler for Settings {
    fn call(
        &self,
        method: String,
        input: Value,
        context: Context,
    ) -> BoxFuture<'static, HandlerResult> {
        let store = self.configuration.clone();
        let public_catalog = self.catalog.clone();
        let log = self.log.clone();
        let channel_deployment = self.channel_deployment.clone();
        let usage_limits_cache = self.usage_limits_cache.clone();
        let configured_locale = self.configured_locale.clone();
        let native_language = self.native_language;
        let model_shares = self.model_shares.clone();
        let voice_assets = self.voice_assets.clone();
        let source = self.source.clone();
        let result = async move {
            match method.as_str() {
                "channelQuery" => {
                    super::channels::read(&store, &source, &channel_deployment, input, context)
                        .await
                }
                "channelSave" => {
                    super::channels::save(&store, &source, &channel_deployment, input, context)
                        .await
                }
                "channelRemove" => super::channels::remove(&store, &source, input, context).await,
                "channelPair" => super::channels::pair(&store, &source, input, context).await,
                "channelBumpGeneration" => {
                    super::channels::bump_generation(&store, &source, input, context).await
                }
                "network" => super::network::read(&store, &log, input).await,
                "updateNetwork" => super::network::update(&store, input, context).await,
                "storageOverview" => super::storage::overview_arc(&log, input).await,
                "storageSessions" => super::storage::sessions(&log, input).await,
                "storageArchivedSessions" => super::storage::archived_sessions(&log, input).await,
                "storageWorktrees" => super::storage::worktrees(&log, input).await,
                "storageCheckpoints" => super::storage::checkpoints(&log, input).await,
                "storageCleanup" => {
                    context.operation().ok_or("settings_mutation_required")?;
                    super::storage::cleanup(&log, &store, input).await
                }
                "usage" => super::usage::page(&log, input).await,
                "usageSummary" => super::usage::summary(&log, input).await,
                "prices" => super::usage::prices(&store, input).await,
                "updatePrice" => {
                    context.operation().ok_or("settings_mutation_required")?;
                    super::usage::update_price(&store, input).await
                }
                "assistantPreferences" => {
                    let snapshot = public_catalog
                        .snapshot
                        .read()
                        .await
                        .as_ref()
                        .map_err(|_| "settings_store_unavailable")?
                        .clone();
                    super::preferences::read(
                        &store,
                        &snapshot,
                        configured_locale,
                        native_language,
                        input,
                    )
                    .await
                }
                "watchAssistantPreferences" => {
                    let snapshot = public_catalog
                        .snapshot
                        .read()
                        .await
                        .as_ref()
                        .map_err(|_| "settings_store_unavailable")?
                        .clone();
                    super::preferences::watch(
                        &store,
                        &snapshot,
                        configured_locale,
                        native_language,
                        input,
                        context,
                    )
                    .await
                }
                "updateAssistantPreferences" => {
                    context.operation().ok_or("settings_mutation_required")?;
                    super::preferences::update(&store, input).await
                }
                "connections" => {
                    let snapshot = public_catalog
                        .snapshot
                        .read()
                        .await
                        .as_ref()
                        .map_err(|_| "settings_store_unavailable")?
                        .clone();
                    super::connections::page(&store, input, snapshot).await
                }
                "connection" => super::connections::detail(&store, input).await,
                "dictationConnections" => super::connections::dictation_connections(&store).await,
                "dictationStatus" => {
                    super::connections::dictation_status(&store, &voice_assets, input).await
                }
                "transcribeDictation" => {
                    let request = serde_json::from_value(input).map_err(|_| "Invalid recording")?;
                    let cancel = context.scope().cancellation.clone();
                    tokio::select! {
                        result = super::connections::transcribe(&store, &voice_assets, request, cancel.clone()) => result,
                        _ = cancel.cancelled() => Err("Dictation cancelled".into()),
                    }
                }
                "polishDictation" => {
                    let request =
                        serde_json::from_value(input).map_err(|_| "settings_input_invalid")?;
                    let snapshot = public_catalog
                        .snapshot
                        .read()
                        .await
                        .as_ref()
                        .map_err(|_| "settings_store_unavailable")?
                        .clone();
                    let cancel = context.scope().cancellation.clone();
                    super::connections::polish_dictation(&store, snapshot, request, cancel).await
                }
                "voiceAssetsStatus" | "voiceAssetInstall" | "voiceAssetRemove" => {
                    dispatch_voice_asset_rpc(
                        method.as_str(),
                        context.operation().is_some(),
                        &store,
                        &voice_assets,
                        input,
                        context.scope().cancellation.clone(),
                    )
                    .await
                }
                "connectionUsageLimits" => {
                    let snapshot = public_catalog
                        .snapshot
                        .read()
                        .await
                        .as_ref()
                        .map_err(|_| "settings_store_unavailable")?
                        .clone();
                    super::connections::usage_limits(
                        &store,
                        &usage_limits_cache,
                        input,
                        snapshot,
                        context.scope().cancellation.clone(),
                    )
                    .await
                }
                "providers" => {
                    let snapshot = public_catalog
                        .snapshot
                        .read()
                        .await
                        .as_ref()
                        .map_err(|_| "settings_store_unavailable")?
                        .clone();
                    super::connections::providers(input, snapshot)
                }
                "provider" => {
                    let snapshot = public_catalog
                        .snapshot
                        .read()
                        .await
                        .as_ref()
                        .map_err(|_| "settings_store_unavailable")?
                        .clone();
                    super::connections::provider(input, snapshot)
                }
                "discoverModels" => {
                    super::setup::discover(&store, &public_catalog, input, context).await
                }
                "loginCredential" => {
                    let snapshot = public_catalog
                        .snapshot
                        .read()
                        .await
                        .as_ref()
                        .map_err(|_| "settings_store_unavailable")?
                        .clone();
                    super::credential::login(&store, snapshot, input, context).await
                }
                "create" => {
                    context.operation().ok_or("settings_mutation_required")?;
                    let Ok(mut input) =
                        serde_json::from_value::<CreateCatalogConnectionInput>(input)
                    else {
                        return rejected(ConfigurationRejection::InvalidInput);
                    };
                    let snapshot = public_catalog
                        .snapshot
                        .read()
                        .await
                        .as_ref()
                        .map_err(|_| "settings_store_unavailable")?
                        .clone();
                    let Ok(definition) =
                        super::connections::definition(&input.connection.provider, snapshot)
                    else {
                        return rejected(ConfigurationRejection::ProviderUnavailable);
                    };
                    let Ok(configuration) = definition.configure(input.connection.configuration)
                    else {
                        return rejected(ConfigurationRejection::InvalidConfiguration);
                    };
                    input.connection.configuration = configuration;
                    catalog_result(store.create_connection(input).await)
                }
                "update" => {
                    context.operation().ok_or("settings_mutation_required")?;
                    let Ok(input) = serde_json::from_value::<UpdateCatalogConnectionInput>(input)
                    else {
                        return rejected(ConfigurationRejection::InvalidInput);
                    };
                    if let Some(configuration) = &input.changes.configuration {
                        let catalog = store
                            .catalog()
                            .await
                            .map_err(|_| "settings_store_unavailable")?;
                        if let Some(row) = catalog.connections.iter().find(|row| {
                            row.connection_id == input.expected.connection_id
                                && row.revision == input.expected.revision
                        }) {
                            let snapshot = public_catalog
                                .snapshot
                                .read()
                                .await
                                .as_ref()
                                .map_err(|_| "settings_store_unavailable")?
                                .clone();
                            let Ok(definition) =
                                super::connections::definition(&row.provider, snapshot)
                            else {
                                return rejected(ConfigurationRejection::ProviderUnavailable);
                            };
                            if definition.validate_configuration(configuration).is_err() {
                                return rejected(ConfigurationRejection::InvalidConfiguration);
                            }
                        }
                    }
                    catalog_result(store.update_connection(input).await)
                }
                "remove" => {
                    context.operation().ok_or("settings_mutation_required")?;
                    let Ok(input) = serde_json::from_value(input) else {
                        return rejected(ConfigurationRejection::InvalidInput);
                    };
                    catalog_result(store.remove_connection(input).await)
                }
                "credentialStatus" => {
                    let input: CredentialVaultQueryInput =
                        serde_json::from_value(input).map_err(|_| "settings_input_invalid")?;
                    super::connections::encode(
                        store
                            .credential_status(input.locator)
                            .await
                            .map_err(|_| "settings_store_unavailable")?,
                    )
                }
                "deleteCredential" => {
                    context.operation().ok_or("settings_mutation_required")?;
                    let Ok(input) = serde_json::from_value(input) else {
                        return super::connections::encode(CredentialMutationResult::Rejected {
                            reason: ConfigurationRejection::InvalidInput,
                        });
                    };
                    credential_result(store.delete_credential(input).await)
                }
                "saveCredential" => {
                    let snapshot = public_catalog
                        .snapshot
                        .read()
                        .await
                        .as_ref()
                        .map_err(|_| "settings_store_unavailable")?
                        .clone();
                    super::credential::save(&store, snapshot, input, context).await
                }
                "saveUsageCredential" => {
                    let snapshot = public_catalog
                        .snapshot
                        .read()
                        .await
                        .as_ref()
                        .map_err(|_| "settings_store_unavailable")?
                        .clone();
                    super::credential::save_usage(&store, snapshot, input, context).await
                }
                "updateModelSettings" => {
                    context.operation().ok_or("settings_mutation_required")?;
                    let input: UpdateModelSettings =
                        serde_json::from_value(input).map_err(|_| "settings_input_invalid")?;
                    let catalog = store
                        .catalog()
                        .await
                        .map_err(|_| "settings_store_unavailable")?;
                    let expected = input.expected;
                    let row = catalog
                        .connections
                        .into_iter()
                        .find(|row| row.connection_id == expected.connection_id);
                    let actual = row.as_ref().map(|row| ConnectionVersionBasis {
                        connection_id: row.connection_id.clone(),
                        revision: row.revision,
                    });
                    let Some(row) = row.filter(|row| row.revision == expected.revision) else {
                        return super::connections::encode(
                            CatalogMutationResult::ConnectionStale { expected, actual },
                        );
                    };
                    if !row.enabled_model_ids.contains(&input.model_id) {
                        return rejected(ConfigurationRejection::InvalidInput);
                    }
                    let mut overrides = row.model_overrides.unwrap_or_default();
                    let model = overrides.entry(input.model_id.clone()).or_default();
                    model.code_mode = input.tools.code_mode;
                    model.code_mode_language = input.tools.code_mode_language;
                    model.apply_patch = input.tools.apply_patch;
                    model.context_window = input.limits.context_window;
                    model.input_limit = input.limits.input_limit;
                    model.max_output_tokens = input.limits.max_output_tokens;
                    model.compaction_threshold = input.limits.compaction_threshold;

                    if *model == ModelOverride::default() {
                        overrides.remove(&input.model_id);
                    }
                    catalog_result(
                        store
                            .update_connection(UpdateCatalogConnectionInput {
                                expected,
                                changes: ConnectionCatalogEntryUpdate {
                                    model_overrides: if overrides.is_empty() {
                                        Patch::Clear
                                    } else {
                                        Patch::Set(overrides)
                                    },
                                    ..Default::default()
                                },
                            })
                            .await,
                    )
                }
                "catalogModels" => {
                    let request: CatalogModelsRead =
                        serde_json::from_value(input).map_err(|_| "settings_input_invalid")?;
                    let snapshot = public_catalog
                        .snapshot
                        .read()
                        .await
                        .as_ref()
                        .map_err(|_| "settings_store_unavailable")?
                        .clone();
                    let page = tokio::task::spawn_blocking(move || {
                        super::catalog_models::page(&snapshot, request)
                    })
                    .await
                    .map_err(|_| "settings_catalog_search_failed")?;
                    super::connections::encode(page)
                }
                "resolveModel" => {
                    let request: ResolveModel =
                        serde_json::from_value(input).map_err(|_| "settings_input_invalid")?;
                    let target = ConnectionTarget {
                        connection_id: request.connection_id,
                        model_id: request.model_id,
                    };
                    let public_guard = public_catalog.snapshot.read().await;
                    let snapshot = public_guard
                        .as_ref()
                        .map_err(|_| "settings_store_unavailable")?
                        .clone();
                    let catalog = store
                        .catalog()
                        .await
                        .map_err(|_| "settings_store_unavailable")?;
                    drop(public_guard);
                    super::connections::encode(
                        resolved_model(&catalog, &target, request.overrides, snapshot).await,
                    )
                }
                "models" => {
                    let input: ModelsRead =
                        serde_json::from_value(input).map_err(|_| "settings_input_invalid")?;
                    let connection_id = match &input {
                        ModelsRead::Start { connection_id, .. } => connection_id.as_deref(),
                        ModelsRead::Continue { cursor, .. } => cursor.connection_id.as_deref(),
                    };
                    let public_guard = public_catalog.snapshot.read().await;
                    let snapshot = public_guard
                        .as_ref()
                        .map_err(|_| "settings_store_unavailable")?
                        .clone();
                    let catalog = store
                        .model_catalog(connection_id)
                        .await
                        .map_err(|_| "settings_store_unavailable")?;
                    drop(public_guard);
                    let start = match input {
                        ModelsRead::Start {
                            query,
                            connection_id,
                        } => ModelCursor {
                            query,
                            connection_id,
                            connection: 0,
                            model: 0,
                        },
                        ModelsRead::Continue { revision, cursor } => {
                            if revision != catalog.revision {
                                return serde_json::to_value(ModelsPage::Changed {
                                    revision: catalog.revision,
                                })
                                .map_err(|_| "settings_output_invalid".into());
                            }
                            if cursor.connection >= catalog.connections.len()
                                || cursor.model
                                    >= catalog.connections[cursor.connection]
                                        .enabled_model_ids
                                        .len()
                            {
                                return Err("settings_cursor_invalid".into());
                            }
                            cursor
                        }
                    };
                    let terms: Vec<_> = start
                        .query
                        .split_whitespace()
                        .map(str::to_lowercase)
                        .collect();
                    let mut choices = Vec::new();
                    let mut next = None;
                    'rows: for (index, row) in catalog
                        .connections
                        .iter()
                        .enumerate()
                        .skip(start.connection)
                    {
                        if start
                            .connection_id
                            .as_ref()
                            .is_some_and(|id| *id != row.connection_id)
                            || !selectable(row, snapshot.clone())
                        {
                            continue;
                        }
                        for (at, model) in row.enabled_model_ids.iter().enumerate().skip(
                            if index == start.connection {
                                start.model
                            } else {
                                0
                            },
                        ) {
                            if choices.len() == 16 {
                                next = Some(ModelCursor {
                                    query: start.query.clone(),
                                    connection_id: start.connection_id.clone(),
                                    connection: index,
                                    model: at,
                                });
                                break 'rows;
                            }
                            let Some(choice) = model_choice(row, model, snapshot.clone()).await
                            else {
                                continue;
                            };
                            let matches = terms.is_empty() || {
                                let label = choice.label.to_lowercase();
                                let model = model.to_lowercase();
                                let connection = choice.connection_name.to_lowercase();
                                terms.iter().all(|term| {
                                    label.contains(term)
                                        || model.contains(term)
                                        || connection.contains(term)
                                })
                            };
                            if matches {
                                choices.push(choice);
                            }
                        }
                    }
                    serde_json::to_value(ModelsPage::Ready {
                        revision: catalog.revision,
                        default_model: Box::new(default_model(&catalog, snapshot).await),
                        choices,
                        next,
                    })
                    .map_err(|_| "settings_output_invalid".into())
                }
                "setDefault" => {
                    context.operation().ok_or("settings_mutation_required")?;
                    let Ok(input) = serde_json::from_value(input) else {
                        return rejected(ConfigurationRejection::InvalidInput);
                    };
                    catalog_result(store.set_default_target(input).await)
                }
                "listModelShares" => super::model_shares::list(model_shares.as_ref(), input).await,
                "watchModelShares" => {
                    super::model_shares::watch(model_shares.as_ref(), input, context).await
                }
                "previewModelShare" => {
                    super::model_shares::preview(model_shares.as_ref(), input).await
                }
                "createModelShareInvite" => {
                    super::model_shares::create_invite(
                        &store,
                        model_shares.as_ref(),
                        input,
                        context,
                    )
                    .await
                }
                "reissueModelShareInvite" => {
                    super::model_shares::reissue_invite(model_shares.as_ref(), input, context).await
                }
                "updateModelShare" => {
                    super::model_shares::update(&store, model_shares.as_ref(), input, context).await
                }
                "revokeModelShare" => {
                    super::model_shares::revoke(model_shares.as_ref(), input, context).await
                }
                "connectModelShare" => {
                    super::model_shares::connect(model_shares.as_ref(), input, context).await
                }
                "removeModelShareSource" => {
                    super::model_shares::remove_source(model_shares.as_ref(), input, context).await
                }
                _ => Err("settings_method_unknown".into()),
            }
        };
        Box::pin(async move {
            let result: std::result::Result<Value, String> = result.await;
            result.map(HandlerValue::Json).map_err(HandlerError::from)
        })
    }
}
pub(crate) struct ChannelRuntime(pub(crate) Arc<Settings>);

impl Handler for ChannelRuntime {
    fn call(
        &self,
        method: String,
        input: Value,
        context: Context,
    ) -> BoxFuture<'static, HandlerResult> {
        let store = self.0.configuration.clone();
        let source = self.0.source.clone();
        let deployment = self.0.channel_deployment.clone();
        let result = async move {
            match method.as_str() {
                "channelWorkerAccounts" => {
                    super::channels::worker_accounts(&store, &source, &deployment, input, context)
                        .await
                }
                "channelCredentialRead" => {
                    super::channels::credential_read(&store, &source, &deployment, input, context)
                        .await
                }
                "channelCredentialWrite" => {
                    super::channels::credential_write(&store, &source, &deployment, input, context)
                        .await
                }
                "channelStatusReport" => {
                    super::channels::status_report(&store, &source, &deployment, input, context)
                        .await
                }
                "channelInboundSubmit" => {
                    super::channels::inbound_submit(&store, &source, &deployment, input, context)
                        .await
                }
                "channelOutboxPull" => {
                    super::channels::outbox_pull(&store, &source, &deployment, input, context).await
                }
                "channelOutboxAck" => {
                    super::channels::outbox_ack(&store, &source, &deployment, input, context).await
                }
                "channelFeedbackAck" => {
                    super::channels::feedback_ack(&store, &source, &deployment, input, context)
                        .await
                }
                "channelMediaPut" => {
                    super::channels::media_put(&store, &source, &deployment, input, context).await
                }
                "channelMediaGet" => {
                    super::channels::media_get(&store, &source, &deployment, input, context).await
                }
                _ => Err("settings_method_unknown".into()),
            }
        };
        Box::pin(async move {
            let result: std::result::Result<Value, String> = result.await;
            result.map(HandlerValue::Json).map_err(HandlerError::from)
        })
    }
}

async fn dispatch_voice_asset_rpc(
    method: &str,
    has_operation: bool,
    store: &maka_config::ConfigurationStore,
    voice_assets: &super::dictation::voice_assets_service::VoiceAssetsCoordinator,
    input: Value,
    cancellation: tokio_util::sync::CancellationToken,
) -> Result<Value, String> {
    match method {
        "voiceAssetsStatus" => super::connections::voice_assets_status(voice_assets, input).await,
        "voiceAssetInstall" => {
            if !has_operation {
                return Err("settings_mutation_required".into());
            }
            super::connections::voice_asset_install(store, voice_assets, input, cancellation).await
        }
        "voiceAssetRemove" => {
            if !has_operation {
                return Err("settings_mutation_required".into());
            }
            super::connections::voice_asset_remove(voice_assets, input).await
        }
        _ => Err("settings_method_unknown".into()),
    }
}

impl NativeOwner for Settings {
    fn prepare_retirement(
        &self,
    ) -> Option<Box<dyn maka_host_runtime::application::NativeRetirement>> {
        Some(Box::new(()))
    }
    fn close(&self) -> BoxFuture<'static, Result<(), String>> {
        let store = self.configuration.clone();
        let usage_limits_cache = self.usage_limits_cache.clone();
        let storage_tracker_root_id = self.storage_tracker_root_id.clone();
        let instance_id = self.log.instance_id();
        Box::pin(async move {
            if let Some(root_id) = storage_tracker_root_id {
                super::storage::evict_tracker_for_root(&root_id, instance_id);
            }
            let cache_closed = usage_limits_cache.close().await;
            let store_closed = store
                .shutdown()
                .await
                .map_err(|_| "settings_cleanup_unconfirmed".to_owned());
            cache_closed.and(store_closed)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dictation::assets::{LocalFileAssetSource, VoiceAssetCatalog};
    use crate::dictation::voice_assets_service::VoiceAssetsCoordinator;
    use maka_plugin_core::contract::{Interface, MethodMode};

    #[tokio::test]
    async fn voice_asset_mutations_require_operation_and_declare_mutation_mode() {
        let contract = crate::contract::contract();
        let Interface::Service { methods } = contract.interface else {
            panic!("Settings contract must declare Service interface");
        };
        assert_eq!(
            methods.get("voiceAssetsStatus").unwrap().mode,
            MethodMode::Query
        );
        assert!(
            !methods.contains_key("voiceAssetCancel"),
            "redundant voiceAssetCancel RPC should not be declared"
        );
        for name in ["voiceAssetInstall", "voiceAssetRemove"] {
            assert_eq!(
                methods.get(name).unwrap().mode,
                MethodMode::Mutation,
                "{name} must declare MethodMode::Mutation"
            );
        }

        let dir = tempfile::tempdir().unwrap();
        let namespaces = maka_event_log::root::RootNamespaces {
            ownership: dir.path().join("owners"),
            control: dir.path().join("control"),
        };
        let owner = Arc::new(
            maka_event_log::root::RootOwner::create(&dir.path().join("root"), &namespaces).unwrap(),
        );
        let store = maka_config::ConfigurationStore::for_root(owner)
            .await
            .unwrap();
        let mirror = tempfile::tempdir().unwrap();
        let coordinator = VoiceAssetsCoordinator::with_root_and_source(
            dir.path().join("voice-assets"),
            VoiceAssetCatalog::builtin(),
            Arc::new(LocalFileAssetSource::new(mirror.path())),
        );

        for method in ["voiceAssetInstall", "voiceAssetRemove"] {
            let err = dispatch_voice_asset_rpc(
                method,
                false,
                &store,
                &coordinator,
                serde_json::json!({ "assetId": "silero-vad-v5" }),
                tokio_util::sync::CancellationToken::new(),
            )
            .await
            .unwrap_err();
            assert_eq!(
                err, "settings_mutation_required",
                "{method} without operation must fail with settings_mutation_required"
            );
        }
    }

    #[tokio::test]
    async fn voice_asset_install_propagates_network_store_failure_instead_of_bypassing_proxy() {
        let dir = tempfile::tempdir().unwrap();
        let namespaces = maka_event_log::root::RootNamespaces {
            ownership: dir.path().join("owners"),
            control: dir.path().join("control"),
        };
        let owner = Arc::new(
            maka_event_log::root::RootOwner::create(&dir.path().join("root"), &namespaces).unwrap(),
        );
        let store = maka_config::ConfigurationStore::for_root(owner)
            .await
            .unwrap();
        store.shutdown().await.unwrap();

        let mirror = tempfile::tempdir().unwrap();
        let coordinator = VoiceAssetsCoordinator::with_root_and_source(
            dir.path().join("voice-assets"),
            VoiceAssetCatalog::builtin(),
            Arc::new(LocalFileAssetSource::new(mirror.path())),
        );
        let err = dispatch_voice_asset_rpc(
            "voiceAssetInstall",
            true,
            &store,
            &coordinator,
            serde_json::json!({ "assetId": "silero-vad-v5" }),
            tokio_util::sync::CancellationToken::new(),
        )
        .await
        .unwrap_err();
        assert_eq!(err, "settings_store_unavailable");
    }
}
