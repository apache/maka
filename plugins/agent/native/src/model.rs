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

pub(crate) mod codex_inventory;
mod diagnostics;
pub(crate) mod oauth;

use futures_util::future::BoxFuture;
use maka_agent_engine::{ModelSource, PreparedModel, RunError};
use maka_agent_facts::composition::SourceRevision;
use maka_agent_facts::configuration::ModelInfo;
use maka_agent_facts::configuration::ModelOverride;
use maka_agent_facts::configuration::ModelSelection;
use maka_agent_facts::context::ModelRequestContext;
use maka_agent_facts::execution::EditingTools;
use maka_agent_facts::execution::ModelBinding;
use maka_agent_facts::execution::ThinkingLevel;
use maka_agent_facts::execution::ToolMode;
use maka_agent_ports::provider::Connection;
use maka_agent_ports::provider::Definition;
use maka_agent_ports::provider::Model;
use maka_agent_ports::provider::Resolve;
use maka_config::{ConfigurationStore, ConnectionObservation};
use maka_model::{ProviderAuth, ProviderConfig};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;
use tracing::Instrument;

/// Transport identity stays valid independently of mutable request defaults.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExecutionRoute {
    pub(crate) adapter: String,
    pub(crate) protocol: maka_agent_facts::model::request::ProviderKind,
    pub(crate) base_url: String,
}
impl ExecutionRoute {
    fn new(model: &Model) -> Self {
        Self {
            adapter: model.adapter.clone(),
            protocol: model.protocol.clone(),
            base_url: model.base_url.clone(),
        }
    }
    fn matches(&self, model: &Model) -> bool {
        self.adapter == model.adapter
            && self.protocol == model.protocol
            && self.base_url == model.base_url
    }
}
/// Accepted route facts, without credentials or live activation handles.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AcceptedModel {
    pub binding: ModelBinding,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_limit: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<String>,
    pub thinking_level: Option<ThinkingLevel>,
    /// Execution policy is captured at message admission. Later model settings
    /// do not reinterpret queued work.
    pub tool_mode: ToolMode,
    #[serde(
        default,
        skip_serializing_if = "maka_agent_facts::execution::CodeLanguage::is_javascript"
    )]
    pub code_language: maka_agent_facts::execution::CodeLanguage,
    /// None captures an unfiltered tool selection.
    #[serde(deserialize_with = "Option::deserialize")]
    pub editing_tools: Option<EditingTools>,
    /// Public defaults at admission; account model observations are resolved per request.
    #[serde(deserialize_with = "Option::deserialize")]
    public_model: Option<ModelInfo>,
    provider: maka_agent_facts::provider::Identity,
    pub(crate) route: ExecutionRoute,
    model_override: Option<ModelOverride>,
    body_overlay: Option<Value>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ephemeral_effort: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    thinking_levels: Vec<ThinkingLevel>,
}
impl AcceptedModel {
    pub(crate) fn selection(&self) -> ModelSelection {
        ModelSelection {
            host_root_id: self.binding.host_root_id.clone(),
            connection_id: self.binding.connection_id.clone(),
            model_id: self.binding.model.clone(),
            service_tier: self.service_tier.clone(),
        }
    }

    pub(crate) fn provider_identity(&self) -> maka_agent_facts::provider::Identity {
        self.provider.clone()
    }

    pub(crate) fn public_model_clone(&self) -> Option<ModelInfo> {
        self.public_model.clone()
    }

    pub(crate) fn model_override_clone(&self) -> Option<ModelOverride> {
        self.model_override.clone()
    }

    pub(crate) fn declared_thinking_levels(&self) -> &[ThinkingLevel] {
        &self.thinking_levels
    }

    pub(crate) fn same_execution_route(&self, current: &Self) -> bool {
        self.binding.host_root_id == current.binding.host_root_id
            && self.binding.connection_id == current.binding.connection_id
            && self.binding.model == current.binding.model
            && self.provider == current.provider
            && self.route == current.route
    }
    /// Decodes accepted route data only; the current activation must restore its own authority.
    pub(crate) fn from_backend(
        backend: &maka_agent_facts::durable::BackendSpec,
        bytes: &[u8],
    ) -> Result<Self, RunError> {
        let maka_agent_facts::durable::BackendSpec::Model {
            binding,
            descriptor,
        } = backend
        else {
            return Err(RunError::InvalidInput("run backend is not a model".into()));
        };
        if descriptor.bytes != bytes.len() as u64
            || descriptor.digest != maka_agent_facts::artifact::content_digest(bytes)
        {
            return Err(RunError::ReconciliationRequired(
                "accepted model descriptor changed".into(),
            ));
        }
        let accepted: Self = serde_json::from_slice(bytes)
            .map_err(|error| RunError::InvalidInput(format!("invalid accepted model: {error}")))?;
        if &accepted.binding != binding {
            return Err(RunError::ReconciliationRequired(
                "accepted model binding changed".into(),
            ));
        }
        Ok(accepted)
    }
}

// The fixture starts at provider observation, not recorded requests or Host authority.
#[cfg(test)]
pub(crate) type Observation = fn(&ModelBinding, &mut Model) -> Option<ModelRequestContext>;

#[derive(Clone)]
pub(crate) struct Credentials {
    pub executor: maka_model::ModelExecutor,
    pub refresh: Arc<oauth::Authority>,
    pub inventory: Arc<codex_inventory::Authority>,
    pub router: Option<Arc<dyn maka_host_runtime::application::RootRouter>>,
    #[cfg(test)]
    pub observation: Option<Observation>,
}
struct RemoteSourceState {
    router: Arc<dyn maka_host_runtime::application::RootRouter>,
    host_root_id: String,
    prepared: tokio::sync::Mutex<Option<crate::remote_inference::protocol::RemotePreparedModel>>,
}

pub(crate) struct PublicModelPreparation {
    pub provider_id: String,
    pub adapter: String,
    pub protocol: maka_agent_facts::model::request::ProviderKind,
    pub base_url: String,
    pub capabilities: maka_agent_facts::configuration::ModelCapabilities,
    pub input_modalities: maka_agent_facts::configuration::InputModalities,
    pub media_transport: maka_agent_facts::configuration::MediaTransportCapabilities,
    pub image_input: Option<maka_agent_facts::configuration::ImageInput>,
    pub provider_tools: Option<maka_agent_facts::tools::ProviderToolProtocol>,
    pub request_compression: maka_agent_facts::model::request::RequestCompression,
    pub options: Value,
    pub context: Option<ModelRequestContext>,
    pub main_output_limit: Option<u64>,
    pub ephemeral_effort: bool,
    pub thinking_levels: Vec<ThinkingLevel>,
}

pub(crate) struct Source {
    configuration: Arc<ConfigurationStore>,
    pricing: Arc<dyn maka_agent_engine::pricing::Pricing>,
    credentials: Credentials,
    pub accepted: AcceptedModel,
    pub input_modalities: Option<maka_agent_facts::configuration::InputModalities>,
    definition: Option<Arc<Definition>>,
    remote: Option<RemoteSourceState>,
    session: String,
    revision: SourceRevision,
}
impl Source {
    pub(crate) fn for_compaction(&self, accepted: AcceptedModel) -> Result<Self, RunError> {
        Self::restore_with_router(
            self.configuration.clone(),
            self.credentials.clone(),
            accepted,
            self.session.clone(),
            self.revision.clone(),
            self.remote.as_ref().map(|r| r.router.clone()),
        )
    }

    pub async fn select(
        configuration: Arc<ConfigurationStore>,
        catalog: Arc<maka_providers::catalog::Catalog>,
        credentials: Credentials,
        selection: ModelSelection,
        thinking_level: Option<ThinkingLevel>,
        session: String,
        revision: SourceRevision,
    ) -> Result<Self, RunError> {
        let router = credentials.router.clone();
        Self::select_with_router(
            configuration,
            catalog,
            credentials,
            selection,
            thinking_level,
            session,
            revision,
            router,
        )
        .await
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Model selection carries local store, credentials, and optional peer RootRouter"
    )]
    pub async fn select_with_router(
        configuration: Arc<ConfigurationStore>,
        catalog: Arc<maka_providers::catalog::Catalog>,
        credentials: Credentials,
        selection: ModelSelection,
        thinking_level: Option<ThinkingLevel>,
        session: String,
        mut revision: SourceRevision,
        router: Option<Arc<dyn maka_host_runtime::application::RootRouter>>,
    ) -> Result<Self, RunError> {
        if let Some(host_root_id) = selection.host_root_id.clone() {
            let router = router.ok_or(RunError::ModelUnavailable)?;
            let prepared = crate::remote_inference::model::prepare_remote_model(
                &router,
                &host_root_id,
                &selection.connection_id,
                &selection.model_id,
                selection.service_tier.clone(),
                thinking_level,
                &session,
            )
            .await
            .map_err(|error| {
                tracing::warn!(%host_root_id, %error, "Remote model preparation failed");
                RunError::ModelUnavailable
            })?;
            revision.name = prepared.provider.name.clone();
            let accepted = AcceptedModel {
                binding: ModelBinding {
                    host_root_id: Some(host_root_id.clone()),
                    connection_id: prepared.connection_id.clone(),
                    connection_slug: prepared.connection_slug.clone(),
                    model: prepared.model.clone(),
                },
                input_limit: prepared.input_limit,
                service_tier: prepared.service_tier.clone(),
                thinking_level: prepared.thinking_level,
                tool_mode: ToolMode::CodeMode,
                code_language: prepared.code_language,
                editing_tools: prepared.editing_tools,
                public_model: prepared.public_model.clone(),
                provider: prepared.provider.clone(),
                route: ExecutionRoute {
                    adapter: prepared.adapter.clone(),
                    protocol: prepared.protocol.clone(),
                    base_url: prepared.route_fingerprint.clone(),
                },
                model_override: prepared.model_override.clone(),
                body_overlay: None,
                ephemeral_effort: prepared.ephemeral_effort,
                thinking_levels: prepared.thinking_levels.clone(),
            };
            let input_modalities = Some(prepared.input_modalities);
            return Ok(Self {
                pricing: Arc::new(ConfigPricing(configuration.clone())),
                configuration,
                credentials,
                accepted,
                input_modalities,
                definition: None,
                remote: Some(RemoteSourceState {
                    router,
                    host_root_id,
                    prepared: tokio::sync::Mutex::new(Some(prepared)),
                }),
                session,
                revision,
            });
        }
        let span = tracing::warn_span!("agent_model_preparation", session_id = %session,
            connection_id = %selection.connection_id, activation = %revision.activation);
        async move {
            let public_guard = catalog.snapshot.read().await;
            let snapshot = public_guard.as_ref().map_err(|_| unavailable())?.clone();
            let material = configuration
                .observe_selected_model(selection.clone())
                .await
                .map_err(|error| {
                    diagnostics::configuration("selected_model_observation", &error, Some(&selection.connection_id));
                    unavailable()
                })?
                .ok_or(RunError::ModelUnavailable)?;
            drop(public_guard);
            let define = |snapshot: &maka_providers::catalog::Snapshot,
                          row: &maka_agent_facts::configuration::ConnectionCatalogEntry| {
                let reference = row.model_overrides.as_ref().and_then(|models| models.get(&selection.model_id))
                    .and_then(|value| value.catalog_model.as_ref());
                let public_model = snapshot.model_base(&row.provider.name, &selection.model_id, reference)
                    .map(std::borrow::Cow::into_owned);
                let model_snapshot = Arc::new(maka_providers::catalog::Snapshot::for_model(
                    &row.provider.name, &selection.model_id, public_model.clone(),
                ).map_err(|_| unavailable())?);
                let definition = Arc::new(maka_providers::definition(&row.provider, model_snapshot).map_err(|_| {
                    tracing::warn!(stage = "provider_definition", cause = "provider_definition_unavailable",
                        provider = %row.provider.name, "Model preparation failed");
                    unavailable()
                })?);
                Ok::<_, RunError>((public_model, definition))
            };
            let (mut public_model, mut definition) = define(&snapshot, &material.connection)?;
            let row = &material.connection;
            let has_model = row.models.iter().any(|info| info.id == selection.model_id);
            let material = if row.provider.package_id == maka_providers::codex::ID
                && row.provider.name == "chatgpt"
            {
                let binding = ModelBinding {
                    host_root_id: None,
                    connection_id: row.connection_id.clone(),
                    connection_slug: row.slug.clone(),
                    model: selection.model_id.clone(),
                };
                if has_model {
                    credentials.inventory.warm(
                        configuration.clone(),
                        credentials.clone(),
                        definition.clone(),
                        binding,
                        &material,
                    );
                    material
                } else {
                    credentials.inventory.ensure(
                        configuration.clone(), credentials.clone(), definition.clone(),
                        binding, &material,
                    ).await;
                    let public_guard = catalog.snapshot.read().await;
                    let current_snapshot = public_guard.as_ref().map_err(|_| unavailable())?;
                    let current = configuration.observe_selected_model(selection.clone()).await
                        .map_err(|_| unavailable())?.ok_or(RunError::ModelUnavailable)?;
                    (public_model, definition) = define(current_snapshot, &current.connection)?;
                    current
                }
            } else {
                material
            };
            let row = &material.connection;
            let binding = ModelBinding {
                host_root_id: None,
                connection_id: row.connection_id.clone(),
                connection_slug: row.slug.clone(),
                model: selection.model_id.clone(),
            };
            let model = resolve(
                &definition,
                row,
                &selection.model_id,
                selection.service_tier.as_deref(),
                thinking_level,
                row.model_overrides.as_ref().and_then(|models| models.get(&selection.model_id)),
            ).await?;
            #[cfg(test)]
            let model = {
                let mut model = model;
                if let Some(observe) = credentials.observation {
                    observe(&binding, &mut model);
                }
                model
            };
            revision.name = row.provider.name.clone();
            let mut source = Self {
                pricing: Arc::new(ConfigPricing(configuration.clone())),
                configuration,
                credentials,
                input_modalities: None,
                accepted: AcceptedModel {
                    input_limit: maka_agent_facts::context::effective_input_limit(model.info.context_window, model.info.input_limit),
                    public_model,
                    service_tier: selection.service_tier,
                    editing_tools: Some(editing_tools(row, &selection.model_id, &model.base_url)),
                    tool_mode: ToolMode::from_override(
                        row.model_overrides
                            .as_ref()
                            .and_then(|models| models.get(&selection.model_id))
                            .and_then(|overrides| overrides.code_mode),
                    ),
                    code_language: row.model_overrides.as_ref()
                        .and_then(|models| models.get(&selection.model_id))
                        .and_then(|overrides| overrides.code_mode_language)
                        .unwrap_or_default(),
                    binding,
                    thinking_level,
                    provider: row.provider.clone(),
                    route: ExecutionRoute::new(&model),
                    model_override: row.model_overrides.as_ref()
                        .and_then(|models| models.get(&model.info.id)).cloned(),
                    body_overlay: row.request_body_overlay.clone(),
                    ephemeral_effort: model.ephemeral_effort,
                    thinking_levels: model.thinking_levels.clone(),
                },
                definition: Some(definition),
                remote: None,
                session,
                revision,
            };
            let prepared = source.prepare_with(material, model, false).await?;
            source.input_modalities = Some(prepared.provider.input_modalities);
            Ok(source)
        }.instrument(span).await
    }

    pub fn restore(
        configuration: Arc<ConfigurationStore>,
        credentials: Credentials,
        accepted: AcceptedModel,
        session: String,
        revision: SourceRevision,
    ) -> Result<Self, RunError> {
        let router = credentials.router.clone();
        Self::restore_with_router(
            configuration,
            credentials,
            accepted,
            session,
            revision,
            router,
        )
    }

    pub fn restore_with_router(
        configuration: Arc<ConfigurationStore>,
        credentials: Credentials,
        accepted: AcceptedModel,
        session: String,
        mut revision: SourceRevision,
        router: Option<Arc<dyn maka_host_runtime::application::RootRouter>>,
    ) -> Result<Self, RunError> {
        let _span = tracing::warn_span!("agent_model_preparation", session_id = %session,
            connection_id = %accepted.binding.connection_id, activation = %revision.activation)
        .entered();
        if let Some(host_root_id) = accepted.binding.host_root_id.clone() {
            let router = router.ok_or_else(unavailable)?;
            revision.name = accepted.provider.name.clone();
            return Ok(Self {
                pricing: Arc::new(ConfigPricing(configuration.clone())),
                configuration,
                credentials,
                accepted,
                input_modalities: None,
                definition: None,
                remote: Some(RemoteSourceState {
                    router,
                    host_root_id,
                    prepared: tokio::sync::Mutex::new(None),
                }),
                session,
                revision,
            });
        }
        let snapshot = maka_providers::catalog::Snapshot::for_model(
            &accepted.provider.name,
            &accepted.binding.model,
            accepted.public_model.clone(),
        )
        .map_err(|_| unavailable())?;
        let definition =
            Arc::new(maka_providers::definition(&accepted.provider, Arc::new(snapshot)).map_err(|_| {
                tracing::warn!(stage = "restore_provider_definition", cause = "provider_definition_unavailable",
                    provider = %accepted.provider.name, "Model preparation failed");
                unavailable()
            })?);
        revision.name = accepted.provider.name.clone();
        Ok(Self {
            pricing: Arc::new(ConfigPricing(configuration.clone())),
            configuration,
            credentials,
            accepted,
            input_modalities: None,
            definition: Some(definition),
            remote: None,
            session,
            revision,
        })
    }
    async fn prepare(
        &self,
        material: ConnectionObservation,
        model: Model,
    ) -> Result<PreparedModel, RunError> {
        self.prepare_with(material, model, true).await
    }
    async fn prepare_with(
        &self,
        material: ConnectionObservation,
        model: Model,
        refresh_credential: bool,
    ) -> Result<PreparedModel, RunError> {
        #[cfg(test)]
        let (model, observed_context) = {
            let mut model = model;
            let context = self
                .credentials
                .observation
                .map(|observe| observe(&self.accepted.binding, &mut model));
            (model, context)
        };
        let capabilities = model.info.capabilities.unwrap_or_default();
        if capabilities.chat == Some(false) {
            tracing::warn!(
                stage = "model_capabilities",
                cause = "chat_unsupported",
                "Model preparation failed"
            );
            return Err(unavailable());
        }
        let row = &material.connection;
        let network = maka_network::Policy::from_host_settings(
            &material.network.proxy,
            material.network.password.as_deref(),
        )
        .await
        .map_err(|error| {
            diagnostics::network(
                "network_policy",
                &error,
                &self.accepted.binding.connection_id,
            );
            unavailable()
        })?;
        let credential = match material.credential.as_ref() {
            Some(snapshot) if refresh_credential && snapshot.credential().refresh_at.is_some() => {
                Some(
                    self.credentials
                        .refresh
                        .bind(snapshot.clone())
                        .map_err(|_| {
                            RunError::InvalidInput("agent_authentication_unavailable".into())
                        })?
                        .resolve_native(
                            self.accepted.provider.clone(),
                            self.definition.clone().ok_or_else(unavailable)?,
                            maka_agent_ports::provider::Context {
                                transport: self.credentials.executor.transport(&network).map_err(
                                    |error| {
                                        diagnostics::model(
                                            "credential_transport",
                                            &error,
                                            &self.accepted.binding.connection_id,
                                        );
                                        unavailable()
                                    },
                                )?,
                                cancellation: tokio_util::sync::CancellationToken::new(),
                                interaction: None,
                            },
                        )
                        .await
                        .map_err(|_| {
                            RunError::InvalidInput("agent_authentication_unavailable".into())
                        })?
                        .credential()
                        .clone(),
                )
            }
            Some(snapshot) => Some(snapshot.credential().clone()),
            None => None,
        };
        let mut request_context =
            request_context(row, &model.info, self.accepted.model_override.as_ref())?;
        if self.accepted.provider.package_id == maka_providers::codex::ID
            && self.accepted.provider.name == "chatgpt"
        {
            let mut provenance = self
                .credentials
                .inventory
                .provenance(&material, &self.accepted.binding.model);
            let account_id = credential
                .as_ref()
                .map(maka_providers::codex::credential_account_id)
                .transpose()
                .map_err(|_| RunError::InvalidInput("agent_authentication_unavailable".into()))?
                .flatten();
            if provenance.account_id != account_id {
                provenance.compatibility = None;
            }
            provenance.account_id = account_id;
            request_context.codex = Some(provenance);
        }
        #[cfg(test)]
        if let Some(context) = observed_context.flatten() {
            request_context = context;
        }
        let mut credentials = self
            .definition
            .as_ref()
            .ok_or_else(unavailable)?
            .authorize(connection(row), credential, self.session.clone())
            .await
            .map_err(|error| {
                diagnostics::provider(
                    "provider_authorize",
                    &error,
                    &row.connection_id,
                    &row.provider.name,
                );
                if matches!(
                    error,
                    maka_agent_ports::provider::Error::AuthenticationRequired
                ) {
                    RunError::AuthenticationRequired
                } else {
                    RunError::InvalidInput("agent_authentication_unavailable".into())
                }
            })?;
        let mut request_headers = material.request_headers;
        if self.accepted.provider.package_id == maka_providers::api::ID {
            maka_providers::api::strip_managed_request_headers(
                &self.accepted.provider.name,
                &mut request_headers,
            );
            credentials = maka_providers::api::with_session_credentials(
                &self.accepted.provider.name,
                &model.protocol,
                &self.session,
                &request_headers,
                credentials,
            );
        }
        let auth = match credentials {
            maka_agent_ports::model::Credentials::ApiKey(key) => ProviderAuth::ApiKey(key),
            maka_agent_ports::model::Credentials::RequestHeaders(headers) => {
                ProviderAuth::RequestHeaders(headers)
            }
        };
        Ok(PreparedModel {
            provider_id: self.accepted.provider.name.clone(),
            provider: ProviderConfig {
                remote: None,
                adapter: Some(model.adapter),
                connection_id: Some(self.accepted.binding.connection_id.clone()),
                input_modalities: maka_agent_facts::configuration::InputModalities::resolve(
                    model.info.modalities.as_ref(),
                    Some(&capabilities),
                ),
                media_transport: model.media_transport,
                capabilities,
                image_input: model.info.image_input.clone(),
                kind: model.protocol,
                model: self.accepted.binding.model.clone(),
                base_url: model.base_url,
                auth,
                headers: request_headers,
                network,
                body_overlay: self
                    .accepted
                    .body_overlay
                    .as_ref()
                    .map(|value| value.as_object().expect("validated overlay").clone()),
                request_compression: model.request_compression,
            },
            options: model.provider_options,
            context: Some(request_context),
            main_output_limit: model.main_output_limit,
            revision: self.revision.clone(),
        })
    }
}
fn request_context(
    row: &maka_agent_facts::configuration::ConnectionCatalogEntry,
    model: &ModelInfo,
    overrides: Option<&ModelOverride>,
) -> Result<ModelRequestContext, RunError> {
    let context = ModelRequestContext {
        operation: maka_agent_facts::context::ModelOperation::Inference,
        codex: None,
        provider_id: row.provider.name.clone(),
        context_window: model.input_limit,
        model_context_window: model.context_window,
        declared_window: overrides
            .and_then(|profile| profile.compaction_threshold)
            .or_else(|| maka_agent_facts::context::default_compaction_threshold(model.input_limit)),
    };
    context.validate().map_err(|_| {
        tracing::warn!(stage = "request_context", cause = "request_context_invalid", connection_id = %row.connection_id, "Model preparation failed");
        unavailable()
    })?;
    Ok(context)
}
impl Source {
    fn preparation_span(&self) -> tracing::Span {
        tracing::warn_span!("agent_model_preparation", session_id = %self.session,
            connection_id = %self.accepted.binding.connection_id, activation = %self.revision.activation,
            provider = %self.accepted.provider.name)
    }
    async fn observe(&self) -> Result<(ConnectionObservation, Model), RunError> {
        let material = self
            .configuration
            .observe_model(self.accepted.binding.clone())
            .await
            .map_err(|error| {
                diagnostics::configuration(
                    "accepted_model_observation",
                    &error,
                    Some(&self.accepted.binding.connection_id),
                );
                unavailable()
            })?
            .ok_or_else(|| {
                tracing::warn!(
                    stage = "accepted_model_observation",
                    cause = "accepted_source_unavailable",
                    "Model preparation failed"
                );
                unavailable()
            })?;
        let material = if material.connection.provider.package_id == maka_providers::codex::ID
            && material.connection.provider.name == "chatgpt"
        {
            self.credentials
                .inventory
                .ensure(
                    self.configuration.clone(),
                    self.credentials.clone(),
                    self.definition.clone().ok_or_else(unavailable)?,
                    self.accepted.binding.clone(),
                    &material,
                )
                .await;
            let observed = self
                .configuration
                .observe_model(self.accepted.binding.clone())
                .await
                .map_err(|_| unavailable())?
                .ok_or_else(unavailable)?;
            self.credentials
                .inventory
                .settle(&observed, &self.accepted.binding.model)
                .await;
            observed
        } else {
            material
        };
        let row = &material.connection;
        if row.provider != self.accepted.provider {
            tracing::warn!(
                stage = "accepted_model_observation",
                cause = "accepted_provider_changed",
                "Model preparation failed"
            );
            return Err(unavailable());
        }
        let definition = self.definition.as_ref().ok_or_else(unavailable)?;
        let model = resolve(
            definition,
            row,
            &self.accepted.binding.model,
            self.accepted.service_tier.as_deref(),
            self.accepted.thinking_level,
            self.accepted.model_override.as_ref(),
        )
        .await?;
        #[cfg(test)]
        let model = {
            let mut model = model;
            if let Some(observe) = self.credentials.observation {
                observe(&self.accepted.binding, &mut model);
            }
            model
        };
        if !self.accepted.route.matches(&model) {
            tracing::warn!(
                stage = "accepted_model_observation",
                cause = "accepted_route_changed",
                "Model preparation failed"
            );
            return Err(unavailable());
        }
        Ok((material, model))
    }
    /// Resolve public model facts for remote peer preparation without running OAuth or exposing secrets.
    pub(crate) async fn capture_public_without_auth(
        &self,
    ) -> Result<PublicModelPreparation, RunError> {
        let (material, model) = self.observe().await?;
        let capabilities = model.info.capabilities.unwrap_or_default();
        if capabilities.chat == Some(false) {
            return Err(unavailable());
        }
        let row = &material.connection;
        let mut request_context =
            request_context(row, &model.info, self.accepted.model_override.as_ref())?;
        if self.accepted.provider.package_id == maka_providers::codex::ID
            && self.accepted.provider.name == "chatgpt"
        {
            let mut provenance = self
                .credentials
                .inventory
                .provenance(&material, &self.accepted.binding.model);
            let account_id = material
                .credential
                .as_ref()
                .map(|c| maka_providers::codex::credential_account_id(c.credential()))
                .transpose()
                .map_err(|_| RunError::InvalidInput("agent_authentication_unavailable".into()))?
                .flatten();
            if provenance.account_id != account_id {
                provenance.compatibility = None;
            }
            provenance.account_id = account_id;
            request_context.codex = Some(provenance);
        }
        let input_modalities = maka_agent_facts::configuration::InputModalities::resolve(
            model.info.modalities.as_ref(),
            Some(&capabilities),
        );
        let probe_config = ProviderConfig {
            remote: None,
            adapter: Some(model.adapter.clone()),
            connection_id: Some(self.accepted.binding.connection_id.clone()),
            capabilities,
            input_modalities,
            media_transport: model.media_transport,
            image_input: model.info.image_input.clone(),
            network: maka_network::Policy::default(),
            kind: model.protocol.clone(),
            model: self.accepted.binding.model.clone(),
            base_url: model.base_url.clone(),
            auth: ProviderAuth::ApiKey(String::new()),
            headers: std::collections::BTreeMap::new(),
            body_overlay: None,
            request_compression: model.request_compression,
        };
        let provider_tools = probe_config.tool_context().provider_tools;
        Ok(PublicModelPreparation {
            provider_id: self.accepted.provider.name.clone(),
            adapter: model.adapter,
            protocol: model.protocol,
            base_url: model.base_url,
            capabilities,
            input_modalities,
            media_transport: model.media_transport,
            image_input: model.info.image_input,
            provider_tools,
            request_compression: model.request_compression,
            options: model.provider_options,
            context: Some(request_context),
            main_output_limit: model.main_output_limit,
            ephemeral_effort: model.ephemeral_effort,
            thinking_levels: model.thinking_levels,
        })
    }

    async fn capture_remote(
        &self,
        remote: &RemoteSourceState,
        thinking_level: Option<ThinkingLevel>,
    ) -> Result<PreparedModel, RunError> {
        let prepared = {
            let cached = remote.prepared.lock().await.clone();
            match cached {
                Some(p) if p.thinking_level == thinking_level => p,
                _ => {
                    let fresh = crate::remote_inference::model::prepare_remote_model(
                        &remote.router,
                        &remote.host_root_id,
                        &self.accepted.binding.connection_id,
                        &self.accepted.binding.model,
                        self.accepted.service_tier.clone(),
                        thinking_level,
                        &self.session,
                    )
                    .await
                    .map_err(|_| unavailable())?;
                    if fresh.adapter != self.accepted.route.adapter
                        || fresh.protocol != self.accepted.route.protocol
                        || fresh.route_fingerprint != self.accepted.route.base_url
                    {
                        return Err(unavailable());
                    }
                    *remote.prepared.lock().await = Some(fresh.clone());
                    fresh
                }
            }
        };
        Ok(PreparedModel {
            provider_id: prepared.provider_id,
            provider: ProviderConfig {
                remote: Some(maka_model::RemoteProviderRoute {
                    host_root_id: remote.host_root_id.clone(),
                    connection_id: prepared.connection_id,
                    service_tier: prepared.service_tier,
                    provider_tools: prepared.provider_tools,
                    route_fingerprint: Some(prepared.route_fingerprint),
                }),
                adapter: Some(prepared.adapter),
                connection_id: Some(self.accepted.binding.connection_id.clone()),
                capabilities: prepared.capabilities,
                input_modalities: prepared.input_modalities,
                media_transport: prepared.media_transport,
                image_input: prepared.image_input,
                network: maka_network::Policy::default(),
                kind: prepared.protocol,
                model: prepared.model,
                base_url: String::new(),
                auth: ProviderAuth::ApiKey(String::new()),
                headers: std::collections::BTreeMap::new(),
                body_overlay: None,
                request_compression: prepared.request_compression,
            },
            options: prepared.options,
            context: prepared.context,
            main_output_limit: prepared.main_output_limit,
            revision: self.revision.clone(),
        })
    }

    /// The original accepted route, with the least declared reasoning for a short auxiliary task.
    pub(crate) async fn capture_auxiliary(&self) -> Result<PreparedModel, RunError> {
        async {
            if let Some(remote) = &self.remote {
                return self
                    .capture_remote(remote, self.accepted.thinking_level)
                    .await;
            }
            let definition = self.definition.as_ref().ok_or_else(unavailable)?;
            let (material, model) = self.observe().await?;
            let least = ThinkingLevel::ALL
                .into_iter()
                .find(|level| model.thinking_levels.contains(level));
            let model = match least {
                Some(level) => {
                    resolve(
                        definition,
                        &material.connection,
                        &self.accepted.binding.model,
                        self.accepted.service_tier.as_deref(),
                        Some(level),
                        self.accepted.model_override.as_ref(),
                    )
                    .await?
                }
                None => model,
            };
            self.prepare(material, model).await
        }
        .instrument(self.preparation_span())
        .await
    }
}
impl ModelSource for Source {
    fn capture(&self) -> BoxFuture<'_, Result<PreparedModel, RunError>> {
        Box::pin(
            async move {
                if let Some(remote) = &self.remote {
                    return self
                        .capture_remote(remote, self.accepted.thinking_level)
                        .await;
                }
                let (material, model) = self.observe().await?;
                self.prepare(material, model).await
            }
            .instrument(self.preparation_span()),
        )
    }
}

pub(crate) async fn candidate_editing_tools_with_router(
    configuration: &Arc<ConfigurationStore>,
    catalog: &maka_providers::catalog::Catalog,
    selection: ModelSelection,
    thinking_level: Option<ThinkingLevel>,
    router: Option<&Arc<dyn maka_host_runtime::application::RootRouter>>,
) -> Result<EditingTools, RunError> {
    if let Some(host_root_id) = selection.host_root_id.as_deref() {
        let router = router.ok_or_else(unavailable)?;
        let prepared = crate::remote_inference::model::prepare_remote_model(
            router,
            host_root_id,
            &selection.connection_id,
            &selection.model_id,
            selection.service_tier.clone(),
            thinking_level,
            "candidate",
        )
        .await
        .map_err(|_| unavailable())?;
        return Ok(prepared
            .editing_tools
            .unwrap_or_else(|| EditingTools::for_model(&prepared.model, "", None)));
    }
    let public_guard = catalog.snapshot.read().await;
    let snapshot = public_guard.as_ref().map_err(|_| unavailable())?.clone();
    let material = configuration
        .observe_selected_model(selection.clone())
        .await
        .map_err(|error| {
            diagnostics::configuration(
                "candidate_model_observation",
                &error,
                Some(&selection.connection_id),
            );
            unavailable()
        })?
        .ok_or_else(unavailable)?;
    drop(public_guard);
    let row = &material.connection;
    let definition = maka_providers::definition(&row.provider, snapshot).map_err(|_| {
        tracing::warn!(stage = "provider_definition", cause = "provider_definition_unavailable", connection_id = %row.connection_id,
            provider = %row.provider.name, "Model preparation failed");
        unavailable()
    })?;
    let model = resolve(
        &definition,
        row,
        &selection.model_id,
        selection.service_tier.as_deref(),
        thinking_level,
        row.model_overrides
            .as_ref()
            .and_then(|models| models.get(&selection.model_id)),
    )
    .await?;
    Ok(editing_tools(row, &selection.model_id, &model.base_url))
}
fn editing_tools(
    row: &maka_agent_facts::configuration::ConnectionCatalogEntry,
    model: &str,
    base_url: &str,
) -> EditingTools {
    EditingTools::for_model(
        model,
        base_url,
        row.model_overrides
            .as_ref()
            .and_then(|models| models.get(model))
            .and_then(|overrides| overrides.apply_patch),
    )
}

async fn resolve(
    definition: &Definition,
    row: &maka_agent_facts::configuration::ConnectionCatalogEntry,
    model: &str,
    service_tier: Option<&str>,
    thinking_level: Option<ThinkingLevel>,
    overrides: Option<&ModelOverride>,
) -> Result<Model, RunError> {
    definition
        .prepare(Resolve {
            service_tier: service_tier.map(str::to_owned),
            connection: connection(row),
            model: row
                .models
                .iter()
                .find(|info| info.id == model)
                .cloned()
                .unwrap_or_else(|| ModelInfo::new(model)),
            overrides: overrides.cloned(),
            thinking_level,
        })
        .await
        .map_err(|error| {
            diagnostics::provider(
                "provider_prepare",
                &error,
                &row.connection_id,
                &row.provider.name,
            );
            unavailable()
        })
}
fn connection(row: &maka_agent_facts::configuration::ConnectionCatalogEntry) -> Connection {
    Connection {
        id: row.connection_id.clone(),
        revision: row.revision,
        configuration: row.configuration.clone(),
    }
}
fn unavailable() -> RunError {
    RunError::InvalidInput("agent_model_unavailable".into())
}

struct ConfigPricing(Arc<ConfigurationStore>);
impl maka_agent_engine::pricing::Pricing for ConfigPricing {
    fn quote<'a>(
        &'a self,
        provider: &'a str,
        model: &'a str,
    ) -> BoxFuture<'a, Result<maka_agent_facts::pricing::Quote, RunError>> {
        Box::pin(async move {
            self.0
                .quote_model(provider.to_owned(), model.to_owned())
                .await
                .map_err(|error| {
                    diagnostics::configuration("model_pricing", &error, None);
                    RunError::Internal(format!("model pricing snapshot unavailable: {error}"))
                })
        })
    }
}
impl Source {
    pub(crate) fn with_pricing(
        mut self,
        pricing: Arc<dyn maka_agent_engine::pricing::Pricing>,
    ) -> Self {
        self.pricing = pricing;
        self
    }
    pub(crate) async fn quote(
        &self,
        prepared: &PreparedModel,
    ) -> Result<maka_agent_facts::pricing::Quote, RunError> {
        self.pricing
            .quote(&prepared.provider_id, &prepared.provider.model)
            .await
    }
}

pub(crate) fn inference_outcome(
    error: &maka_model::ModelError,
) -> maka_agent_facts::accounting::Outcome {
    use maka_agent_facts::{
        accounting::Outcome,
        model::error::{ModelError, ProviderFailureReason},
    };
    match error {
        ModelError::Cancelled | ModelError::LocalAuthorization(_) => Outcome::Aborted,
        ModelError::Http { .. }
        | ModelError::RequestEncodingRejected { .. }
        | ModelError::ContextOverflow { .. }
        | ModelError::ImageInputPayloadTooLarge { .. }
        | ModelError::ImageInputRejected { .. } => Outcome::Error,
        ModelError::Provider(failure) => match failure.reason() {
            ProviderFailureReason::RateLimit
            | ProviderFailureReason::QuotaExhausted
            | ProviderFailureReason::ProviderUnavailable
            | ProviderFailureReason::Withheld => Outcome::Error,
            ProviderFailureReason::Network
            | ProviderFailureReason::TimedOut
            | ProviderFailureReason::StreamTruncated => Outcome::Unknown,
        },
        ModelError::Adapter(_) | ModelError::TimedOut | ModelError::CleanupUnconfirmed => {
            Outcome::Unknown
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::composition::SourceKind;
    use maka_agent_facts::configuration::{
        CatalogMutationResult,
        headers::{RequestHeadersQueryResult, RequestHeadersReplace, RequestHeadersReplaceResult},
    };
    use maka_agent_facts::provider::Credential;
    use maka_config::oauth::enrollment::{LoginCompletion, LoginPreparation};
    use maka_event_log::root::{RootNamespaces, RootOwner};
    use maka_mock_ai::{MockAiBuilder, TurnPlan};
    use maka_model::{ModelExecutor, ModelRequest};
    use serde_json::json;
    use std::time::Duration;
    use tokio_util::sync::CancellationToken;
    use tokio_util::task::TaskTracker;
    use uuid::Uuid;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn commandcode_legacy_saved_session_id_is_replaced_with_distinct_per_conversation_ids() {
        tokio::time::timeout(Duration::from_secs(20), async {
            let server = MockAiBuilder::new()
                .handler_fn(|_, _| TurnPlan::text("ok"))
                .start()
                .await
                .unwrap();
            let base = server.base_url();

            let dir = tempfile::tempdir().unwrap();
            let root = Arc::new(
                RootOwner::create(
                    &dir.path().join("root"),
                    &RootNamespaces {
                        ownership: dir.path().join("ownership"),
                        control: dir.path().join("control"),
                    },
                )
                .unwrap(),
            );
            let config = Arc::new(ConfigurationStore::for_root(root).await.unwrap());
            let provider = json!({
                "packageId": maka_providers::api::ID,
                "entryId": maka_providers::api::ID,
                "scope": "profile",
                "name": "commandcode",
            });
            let CatalogMutationResult::Committed {
                connection: Some(connection),
                ..
            } = config
                .create_connection(
                    serde_json::from_value(json!({
                        "expectedCatalogRevision": 0,
                        "connection": {
                            "slug": "commandcode-legacy",
                            "name": "Command Code Legacy",
                            "provider": provider,
                            "configuration": {"baseUrl": base},
                            "enabled": true,
                            "enabledModelIds": ["openai/gpt-5"],
                            "modelOverrides": {
                                "openai/gpt-5": {"contextWindow": 128000}
                            }
                        }
                    }))
                    .unwrap(),
                )
                .await
                .unwrap()
            else {
                panic!("create connection")
            };

            let LoginPreparation::Ready(login) = config
                .prepare_oauth_login(
                    serde_json::from_value(json!({
                        "expectedCredential": null,
                        "attemptId": Uuid::new_v4(),
                        "target": {
                            "kind": "existing",
                            "expected": {
                                "connectionId": connection.connection_id,
                                "revision": connection.revision,
                                "provider": provider,
                                "slug": "commandcode-legacy",
                                "configuration": {"baseUrl": base}
                            },
                            "configuration": {"baseUrl": base}
                        },
                        "authentication": {"method": "api-key", "input": {"apiKey": "sk-cc-test"}}
                    }))
                    .unwrap(),
                )
                .await
                .unwrap()
            else {
                panic!("prepare credential")
            };
            assert!(login.claim().await.unwrap());
            assert!(matches!(
                login
                    .complete(
                        Credential {
                            secret: "sk-cc-test".into(),
                            refresh_at: None,
                        },
                        1,
                    )
                    .await
                    .unwrap(),
                LoginCompletion::Committed(_)
            ));

            // Save a legacy custom CommandCode-Session-Id alongside an unrelated custom header.
            let RequestHeadersQueryResult::Found { basis, .. } = config
                .request_headers(connection.connection_id.clone())
                .await
                .unwrap()
            else {
                panic!("query request headers")
            };
            let replace: RequestHeadersReplace = serde_json::from_value(json!({
                "expected": basis,
                "headers": [
                    {"name": "CommandCode-Session-Id", "value": "legacy-static-session"},
                    {"name": "X-Custom-Header", "value": "keep-me"}
                ]
            }))
            .unwrap();
            assert!(matches!(
                config.replace_request_headers(replace, 2).await.unwrap(),
                RequestHeadersReplaceResult::Committed { .. }
            ));

            let catalog = Arc::new(maka_providers::catalog::Catalog::new(
                maka_providers::catalog::Snapshot::bundled().unwrap(),
            ));
            let executor = ModelExecutor::new(Duration::from_secs(10)).unwrap();
            let workers = TaskTracker::new();
            let stop = CancellationToken::new();
            let credentials = Credentials {
                executor: executor.clone(),
                refresh: Arc::new(oauth::Authority::new(workers.clone(), stop.clone())),
                inventory: Arc::new(codex_inventory::Authority::new(
                    workers.clone(),
                    stop.clone(),
                )),
                router: None,
                observation: None,
            };
            let revision = SourceRevision {
                package_id: maka_providers::api::ID.into(),
                entry_id: maka_providers::api::ID.into(),
                kind: SourceKind::ModelAdapter,
                name: "commandcode".into(),
                activation: "1".into(),
                revision: "1".into(),
            };
            let selection = ModelSelection {
                host_root_id: None,
                connection_id: connection.connection_id.clone(),
                model_id: "openai/gpt-5".into(),
                service_tier: None,
            };

            let send_turn = |session_id: String| {
                let config = config.clone();
                let catalog = catalog.clone();
                let credentials = credentials.clone();
                let selection = selection.clone();
                let revision = revision.clone();
                let executor = executor.clone();
                async move {
                    let source = Source::select(
                        config,
                        catalog,
                        credentials,
                        selection,
                        None,
                        session_id,
                        revision,
                    )
                    .await
                    .unwrap();
                    let prepared = source.capture().await.unwrap();
                    let request = ModelRequest {
                        operation: maka_agent_facts::context::ModelOperation::Inference,
                        language: maka_agent_facts::language::Language::EN,
                        provider: prepared.provider,
                        prompt: vec![maka_model::prompt::Message::user("hello")].into(),
                        tools: vec![],
                        tool_choice: Default::default(),
                        provider_options: prepared.options,
                        max_output_tokens: Some(32),
                    };
                    let mut stream = executor
                        .stream(request, CancellationToken::new())
                        .await
                        .unwrap();
                    while let Some(event) = stream.next().await {
                        event.unwrap();
                    }
                    stream.cancel_and_wait().await.unwrap();
                }
            };

            let conv_a = format!("ma_{}_conv_a", "a".repeat(32));
            let conv_b = format!("ma_{}_conv_b", "b".repeat(32));
            send_turn(conv_a.clone()).await;
            send_turn(conv_a.clone()).await;
            send_turn(conv_b.clone()).await;

            let recorded = server.recorded_requests();
            assert_eq!(recorded.len(), 3);
            let header = |idx: usize, name: &str| {
                recorded[idx]
                    .headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(name))
                    .map(|(_, v)| v.as_str())
            };

            assert_eq!(header(0, "commandcode-session-id"), Some(conv_a.as_str()));
            assert_eq!(header(1, "commandcode-session-id"), Some(conv_a.as_str()));
            assert_eq!(header(2, "commandcode-session-id"), Some(conv_b.as_str()));
            assert_ne!(
                header(0, "commandcode-session-id"),
                header(2, "commandcode-session-id")
            );
            for i in 0..3 {
                assert_ne!(
                    header(i, "commandcode-session-id"),
                    Some("legacy-static-session")
                );
                assert_eq!(header(i, "authorization"), Some("Bearer sk-cc-test"));
                assert_eq!(header(i, "x-custom-header"), Some("keep-me"));
            }

            stop.cancel();
            workers.close();
            workers.wait().await;
            server.shutdown().await;
        })
        .await
        .unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn opencode_go_primary_responses_turn_carries_its_session() {
        tokio::time::timeout(Duration::from_secs(20), async {
            let server = MockAiBuilder::new()
                .handler_fn(|_, _| TurnPlan::text("ok"))
                .start()
                .await
                .unwrap();
            let base = server.base_url();

            let dir = tempfile::tempdir().unwrap();
            let root = Arc::new(
                RootOwner::create(
                    &dir.path().join("root"),
                    &RootNamespaces {
                        ownership: dir.path().join("ownership"),
                        control: dir.path().join("control"),
                    },
                )
                .unwrap(),
            );
            let config = Arc::new(ConfigurationStore::for_root(root).await.unwrap());
            let provider = json!({
                "packageId": maka_providers::api::ID,
                "entryId": maka_providers::api::ID,
                "scope": "profile",
                "name": "opencode-go",
            });
            let CatalogMutationResult::Committed {
                connection: Some(connection),
                ..
            } = config
                .create_connection(
                    serde_json::from_value(json!({
                        "expectedCatalogRevision": 0,
                        "connection": {
                            "slug": "opencode-go",
                            "name": "OpenCode Go",
                            "provider": provider,
                            "configuration": {"baseUrl": base},
                            "enabled": true,
                            "enabledModelIds": ["gpt-5.6-luna"],
                            "modelOverrides": {
                                "gpt-5.6-luna": {"contextWindow": 128000}
                            }
                        }
                    }))
                    .unwrap(),
                )
                .await
                .unwrap()
            else {
                panic!("create connection")
            };

            let LoginPreparation::Ready(login) = config
                .prepare_oauth_login(
                    serde_json::from_value(json!({
                        "expectedCredential": null,
                        "attemptId": Uuid::new_v4(),
                        "target": {
                            "kind": "existing",
                            "expected": {
                                "connectionId": connection.connection_id,
                                "revision": connection.revision,
                                "provider": provider,
                                "slug": "opencode-go",
                                "configuration": {"baseUrl": base}
                            },
                            "configuration": {"baseUrl": base}
                        },
                        "authentication": {"method": "api-key", "input": {"apiKey": "sk-go-test"}}
                    }))
                    .unwrap(),
                )
                .await
                .unwrap()
            else {
                panic!("prepare credential")
            };
            assert!(login.claim().await.unwrap());
            assert!(matches!(
                login
                    .complete(
                        Credential {
                            secret: "sk-go-test".into(),
                            refresh_at: None,
                        },
                        1,
                    )
                    .await
                    .unwrap(),
                LoginCompletion::Committed(_)
            ));

            let catalog = Arc::new(maka_providers::catalog::Catalog::new(
                maka_providers::catalog::Snapshot::bundled().unwrap(),
            ));
            let executor = ModelExecutor::new(Duration::from_secs(10)).unwrap();
            let workers = TaskTracker::new();
            let stop = CancellationToken::new();
            let credentials = Credentials {
                executor: executor.clone(),
                refresh: Arc::new(oauth::Authority::new(workers.clone(), stop.clone())),
                inventory: Arc::new(codex_inventory::Authority::new(
                    workers.clone(),
                    stop.clone(),
                )),
                router: None,
                observation: None,
            };
            let revision = SourceRevision {
                package_id: maka_providers::api::ID.into(),
                entry_id: maka_providers::api::ID.into(),
                kind: SourceKind::ModelAdapter,
                name: "opencode-go".into(),
                activation: "1".into(),
                revision: "1".into(),
            };
            let selection = ModelSelection {
                host_root_id: None,
                connection_id: connection.connection_id.clone(),
                model_id: "gpt-5.6-luna".into(),
                service_tier: None,
            };

            let send_turn = |session_id: String| {
                let config = config.clone();
                let catalog = catalog.clone();
                let credentials = credentials.clone();
                let selection = selection.clone();
                let revision = revision.clone();
                let executor = executor.clone();
                async move {
                    let source = Source::select(
                        config,
                        catalog,
                        credentials,
                        selection,
                        None,
                        session_id,
                        revision,
                    )
                    .await
                    .unwrap();
                    let prepared = source.capture().await.unwrap();
                    let request = ModelRequest {
                        operation: maka_agent_facts::context::ModelOperation::Inference,
                        language: maka_agent_facts::language::Language::EN,
                        provider: prepared.provider,
                        prompt: vec![maka_model::prompt::Message::user("hello")].into(),
                        tools: vec![],
                        tool_choice: Default::default(),
                        provider_options: prepared.options,
                        max_output_tokens: Some(32),
                    };
                    assert!(request.provider.headers.is_empty());
                    let mut stream = executor
                        .stream_in_conversation(
                            request,
                            CancellationToken::new(),
                            Some(maka_model::Conversation::default()),
                        )
                        .await
                        .unwrap();
                    while let Some(event) = stream.next().await {
                        event.unwrap();
                    }
                    stream.cancel_and_wait().await.unwrap();
                }
            };

            send_turn("session-a".into()).await;
            send_turn("session-b".into()).await;

            let sessions = server
                .recorded_requests()
                .iter()
                .map(|request| {
                    let header = |name: &str| {
                        request
                            .headers
                            .iter()
                            .find(|(key, _)| key.eq_ignore_ascii_case(name))
                            .map(|(_, value)| value.clone())
                    };
                    assert_eq!(
                        header("authorization").as_deref(),
                        Some("Bearer sk-go-test")
                    );
                    header("x-opencode-session")
                })
                .collect::<Vec<_>>();
            assert_eq!(
                sessions,
                [Some("session-a".into()), Some("session-b".into())]
            );

            stop.cancel();
            workers.close();
            workers.wait().await;
            server.shutdown().await;
        })
        .await
        .unwrap();
    }
}
