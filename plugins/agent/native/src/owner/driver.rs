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

use super::{Owner, RunAccess, driver_model::DriverModel, now};
#[path = "driver_effects.rs"]
mod effects;
use futures_util::{FutureExt, future::BoxFuture};
use maka_agent_authority::permissions::Access;
use maka_agent_engine::{PreparedModel, RunError, cleanup::Evidence, ports::*};
use maka_agent_facts::{
    artifact::{PublishedArtifact, ToolReturn},
    durable::*,
    tool_call::{ToolCallIdentity, ToolRejection},
    tool_output::{ToolOutput, ToolSuccess},
    tools::{PreparedEffect, ToolCallContext, ToolError, ToolSemantics},
};
use maka_agent_state::{
    Change, ContentBlob,
    fold::{RunView, Tool, tool_key},
};
use maka_capabilities::call::Identity;
use maka_plugin_core::operation::{OperationReply, Receipt, RecoveryRef};
use serde::de::DeserializeOwned;
use std::{
    collections::{BTreeMap, HashSet},
    panic::AssertUnwindSafe,
    sync::Arc,
    time::SystemTime,
};
use tokio::sync::{Mutex, oneshot};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

/// These are actual activation capabilities. No constructor accepts a serialized Scope.
pub(super) struct NativeDriver {
    pub(super) owner: Arc<Owner>,
    pub(super) state: maka_agent_state::Store,
    pub(super) access: Arc<RunAccess>,
    pub(super) catalog: maka_tools::ToolCatalog,
    pub(super) backend: NativeBackend,
    pub(super) cancellation: CancellationToken,
    pub(super) cleanup: Evidence,
    pub(super) workers: TaskTracker,
    prepared: Mutex<BTreeMap<String, PreparedDispatch>>,
    step_tools: std::sync::Mutex<Option<(StepId, maka_tools::ToolCatalog)>>,
    step_advertised: Mutex<Option<(StepId, HashSet<String>)>>,
    original_effects: effects::OriginalEffects,
    cleanup_signals_armed: std::sync::OnceLock<()>,
    external_effects: std::sync::OnceLock<super::driver_external_effects::NativeExternalEffects>,
}

#[expect(
    clippy::large_enum_variant,
    reason = "A local result owns its prepared publication directly; avoid another allocation per result"
)]
pub(super) enum LocalCompletion {
    Todo(super::todo::Replacement),
    Copy(maka_agent_state::artifacts::CopyArtifact),
}
impl LocalCompletion {
    pub(super) async fn publish(
        &self,
        state: &maka_agent_state::Store,
        access: &RunAccess,
        original: &Change,
        contents: &[ContentBlob],
        artifacts: &[maka_agent_facts::event::ProjectionArtifactWrite],
    ) -> Result<maka_agent_state::Commit, maka_event_log::StoreError> {
        match self {
            Self::Todo(todo) => todo.publish(original, contents).await,
            Self::Copy(copy) => {
                let writer = access
                    .data_writer()
                    .map_err(maka_event_log::StoreError::InvalidTransition)?;
                loop {
                    let view = state.frontier(access.execution().run_id).await?;
                    match state
                        .append_local_copy(
                            access.claim(),
                            maka_agent_state::LocalResult {
                                head: (&view).into(),
                                original: original.clone(),
                                contents: contents.to_vec(),
                                normalized_artifacts: artifacts.to_vec(),
                            },
                            copy.clone(),
                            &writer,
                        )
                        .await
                    {
                        Err(error)
                            if matches!(
                                Self::statement_cause(&error),
                                maka_event_log::StoreError::RevisionConflict { .. }
                            ) =>
                        {
                            continue;
                        }
                        result => return result,
                    }
                }
            }
        }
    }
    fn statement_cause(error: &maka_event_log::StoreError) -> &maka_event_log::StoreError {
        match error {
            maka_event_log::StoreError::Shared(cause) => Self::statement_cause(cause),
            error => error,
        }
    }
    pub(super) fn rejected(&self, error: &maka_event_log::StoreError) -> bool {
        if matches!(Self::statement_cause(error), maka_event_log::StoreError::StatementRejected { diagnostic, .. }
            if diagnostic == maka_agent_state::Store::LOCAL_ADMISSION_FENCED)
        {
            return true;
        }
        match self {
            Self::Todo(_) => super::todo::business_failure(error),
            Self::Copy(_) => {
                matches!(Self::statement_cause(error), maka_event_log::StoreError::StatementRejected { diagnostic, .. }
                if diagnostic == maka_agent_state::artifacts::COPY_REJECTED)
            }
        }
    }
}

pub(super) enum DispatchSource {
    Ordinary,
    /// A code cell's exec: its Cell keeps running after the call returns.
    CellExec,
    CellWait(super::driver_cells::OwnedCellWait),
}
struct PreparedDispatch {
    tool: PreparedTool,
    source: DispatchSource,
    input_ref: Option<ContentRef>,
}
impl PreparedDispatch {
    fn ordinary(tool: PreparedTool) -> Self {
        Self {
            tool,
            source: DispatchSource::Ordinary,
            input_ref: None,
        }
    }
}

pub(super) struct PreparedTool {
    pub(super) semantics: ToolSemantics,
    pub(super) effect: PreparedEffect,
    pub(super) local: Option<LocalCompletion>,
}
impl PreparedTool {
    fn regular(effect: PreparedEffect, semantics: ToolSemantics) -> Self {
        Self {
            effect,
            semantics,
            local: None,
        }
    }
    pub(super) fn approval_id(&self) -> Option<ApprovalId> {
        self.effect.approval_id()
    }
    pub(super) fn display(&self, locale: &str) -> ToolDisplay {
        self.effect.display(locale)
    }
    #[expect(
        clippy::too_many_arguments,
        reason = "Local tool preparation keeps the original access, catalog, call context, cancellation and semantics explicit"
    )]
    pub(super) async fn prepare(
        owner: &Arc<Owner>,
        access: &Arc<RunAccess>,
        catalog: &maka_tools::ToolCatalog,
        name: String,
        input: serde_json::Value,
        context: ToolCallContext,
        cancellation: CancellationToken,
        semantics: ToolSemantics,
    ) -> Result<Self, ToolRejection> {
        if name == super::discovery::COMPLETE {
            owner.require_discovery_evidence(catalog, &context).await?;
        }
        if name == super::compaction::TOOL
            && let Some(target) = input.get("resumeModel")
        {
            catalog.validate(&name, &input)?;
            if access.spec().budget_basis.is_some() {
                return Err(ToolRejection::PolicyDenied {
                    message: "This background Run is authorized for its assigned model.".into(),
                });
            }
            let model = serde_json::from_value(target.clone()).map_err(|error| {
                ToolRejection::PreparationFailed {
                    message: error.to_string(),
                }
            })?;
            let failed = |message| ToolRejection::PreparationFailed { message };
            let configuration = access
                .live_configuration()
                .await
                .map_err(|error| failed(error.to_string()))?;
            let thinking = super::compaction::model_thinking_level(&configuration);
            use maka_agent_api::role::RoleAvailability;
            match owner
                .model_availability(&model, thinking)
                .await
                .map_err(failed)?
            {
                RoleAvailability::Available => {}
                RoleAvailability::ThinkingLevelUnavailable => return Err(failed(
                    "The requested resume model does not support this session's thinking level."
                        .into(),
                )),
                _ => {
                    return Err(failed(
                        "The requested resume model is unavailable on this connection.".into(),
                    ));
                }
            }
        }
        if name == "Shell"
            && let Some(command) = input.get("command").and_then(serde_json::Value::as_str)
            && let Some(original) =
                super::external_recovery::previous_shell(&owner.durable, access, command)
                    .await
                    .map_err(|error| ToolRejection::PreparationFailed {
                        message: error.to_string(),
                    })?
        {
            return Err(ToolRejection::PolicyDenied {
                message: format!(
                    "Shell call {original} already dispatched this command and its outcome is unknown. Inspect its state before taking further action."
                ),
            });
        }
        let todo: Arc<dyn maka_agent_facts::tools::ToolPreparer> = owner.todo.clone();
        if catalog.is_prepared_by(&name, &todo) {
            catalog.validate(&name, &input)?;
            let prepared = owner
                .todo
                .prepare_native(
                    name,
                    input,
                    context,
                    cancellation.clone(),
                    Some(access.clone()),
                    semantics,
                )
                .await?;
            if cancellation.is_cancelled() {
                return Err(ToolRejection::Cancelled);
            }
            Ok(prepared)
        } else if catalog.is_prepared_by(
            &name,
            &(owner.recall.clone() as Arc<dyn maka_agent_facts::tools::ToolPreparer>),
        ) {
            catalog.validate(&name, &input)?;
            owner
                .recall
                .prepare_native(
                    name,
                    input,
                    context,
                    cancellation,
                    access.clone(),
                    semantics,
                )
                .await
        } else {
            catalog
                .prepare(name, input, context, cancellation)
                .await
                .map(|effect| Self::regular(effect, semantics))
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("source authority changed: {0}")]
pub(super) struct SourceAuthorityChanged(String);

pub(super) fn source_authority_changed(message: impl Into<String>) -> RunError {
    RunError::Preparation(std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        SourceAuthorityChanged(message.into()),
    ))
}

pub(super) fn validate_tool_digest(
    request: &RequestSpec,
    surface: &maka_agent_facts::composition::CompositionSurface,
) -> Result<(), RunError> {
    if maka_agent_engine::digest(&surface.tools)? != request.composition.tool_catalog_digest {
        return Err(RunError::InvalidInput(
            "frozen selected tool definitions differ from their digest".into(),
        ));
    }
    Ok(())
}

pub(super) fn tool_contract_digest(
    tool: &maka_agent_facts::tools::ToolDefinition,
) -> Result<String, RunError> {
    maka_agent_engine::digest(&(
        &tool.input_schema,
        &tool.output_schema,
        &tool.provider,
        &tool.freeform,
    ))
}

pub(super) fn same_tool_contract(
    original: &maka_agent_facts::tools::ToolDefinition,
    current: &maka_agent_facts::tools::ToolDefinition,
) -> bool {
    original.input_schema == current.input_schema
        && original.output_schema == current.output_schema
        && original.provider == current.provider
        && original.freeform == current.freeform
}

pub(super) struct BoundStepTools {
    pub(super) definitions: Vec<maka_agent_facts::tools::ToolDefinition>,
    pub(super) catalog: maka_tools::ToolCatalog,
    pub(super) config: maka_agent_api::session::ResolvedConfiguration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Finish {
    Confirmed,
    Pending,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CleanupProbe {
    Confirmed,
    WorkersPending,
    Unconfirmed,
}

#[expect(
    clippy::large_enum_variant,
    reason = "A driver owns one selected backend; keep the backend value inline"
)]
pub(super) enum NativeBackend {
    Model {
        model: DriverModel,
        cells: Option<Arc<super::driver_cells::RunCells>>,
    },
    Executor(Arc<super::driver_executor::DriverExecutor>),
}
impl NativeDriver {
    #[expect(
        clippy::too_many_arguments,
        reason = "Driver construction transfers distinct execution, backend, cleanup and worker owners together"
    )]
    pub(super) fn new(
        owner: Arc<Owner>,
        state: maka_agent_state::Store,
        access: Arc<RunAccess>,
        catalog: maka_tools::ToolCatalog,
        mcp: Arc<crate::mcp::Catalog>,
        backend: NativeBackend,
        cancellation: CancellationToken,
        cleanup: Evidence,
        workers: TaskTracker,
    ) -> Self {
        let mode = if matches!(&backend, NativeBackend::Model { cells: Some(_), .. }) {
            maka_agent_facts::execution::ToolMode::CodeMode
        } else {
            maka_agent_facts::execution::ToolMode::Direct
        };
        access.bind_model_tools(mcp, mode);
        let original_effects =
            effects::OriginalEffects::new(state.clone(), owner.services.clone(), access.clone());
        Self {
            owner,
            state,
            access,
            catalog,
            backend,
            cancellation,
            cleanup,
            workers,
            prepared: Mutex::new(BTreeMap::new()),
            step_tools: std::sync::Mutex::new(None),
            step_advertised: Mutex::new(None),
            original_effects,
            cleanup_signals_armed: std::sync::OnceLock::new(),
            external_effects: std::sync::OnceLock::new(),
        }
    }
    pub(super) fn attach_external_effects(
        &self,
        effects: super::driver_external_effects::NativeExternalEffects,
    ) -> Result<(), RunError> {
        if !effects.belongs_to(&self.access) {
            return Err(RunError::InvalidInput(
                "foreign external effect owner".into(),
            ));
        }
        self.external_effects
            .set(effects)
            .map_err(|_| RunError::InvalidInput("external effect owner already attached".into()))
    }
    fn model(&self) -> Result<&DriverModel, RunError> {
        match &self.backend {
            NativeBackend::Model { model, .. } => Ok(model),
            NativeBackend::Executor(_) => Err(RunError::InvalidInput(
                "model port used for a non-model backend".into(),
            )),
        }
    }
    async fn decode<T: DeserializeOwned>(&self, reference: &ContentRef) -> Result<T, RunError> {
        let bytes = self
            .state
            .content(self.access.execution().run_id, reference.clone())
            .await?;
        serde_json::from_slice(&bytes).map_err(|error| RunError::InvalidInput(error.to_string()))
    }
    fn context(&self, view: &RunView, key: &ToolKey) -> Result<ToolCallContext, RunError> {
        if view.run != self.access.execution().run_id {
            return Err(RunError::InvalidInput("foreign tool run".into()));
        }
        let attempt = view
            .attempts
            .get(&key.attempt)
            .ok_or_else(|| RunError::InvalidInput("tool has no original model attempt".into()))?;
        Ok(ToolCallContext {
            execution: self.access.execution().clone(),
            operation_id: format!("{}:{}", key.attempt, key.call),
            call: ToolCallIdentity::provider(
                AgentStepLink {
                    run: view.run,
                    step: attempt.step,
                    attempt: key.attempt,
                },
                key.call.clone(),
            ),
            custody: Some(self.access.custody().clone()),
        })
    }
    fn availability(
        &self,
        catalog: maka_tools::ToolCatalog,
    ) -> maka_tools::availability::Availability {
        maka_tools::availability::Availability::new(
            catalog,
            maka_tools::availability::LoadedTools::new(self.state.cells().reader(
                self.access.execution().session_id.clone(),
                tokio::runtime::Handle::current(),
            )),
        )
    }

    pub(super) async fn bind_step_tools(
        &self,
        view: &RunView,
        model: &PreparedModel,
        reset_loaded_tools: bool,
    ) -> Result<BoundStepTools, RunError> {
        let current = self.access.live_configuration().await?;
        let catalog =
            RunAccess::select_live_tools(&self.catalog, &current, view.spec.tool_discovery);
        let availability = self.availability(catalog);
        let model = model.provider.tool_context();
        let execution = self.access.execution().clone();
        let custody = self.access.custody().clone();
        let cancellation = self.cancellation.clone();
        let cwd = current.workspace.path.clone();
        let original = self.workers.spawn(async move {
            availability
                .capture(Some(model), execution, Some(custody), cwd, cancellation)
                .await
        });
        let bound = original
            .await
            .map_err(|error| RunError::Internal(error.to_string()))?
            .map_err(RunError::Tool)?;
        let catalog = bound.all();
        let language = match &self.backend {
            NativeBackend::Model { cells, .. } => {
                cells.as_ref().map(|cells| cells.coordinator.language())
            }
            NativeBackend::Executor(_) => {
                return Err(RunError::InvalidInput(
                    "model tools requested for executor".into(),
                ));
            }
        };
        let mut definitions = maka_tools::CodeCells::initial_definitions(&catalog, language);
        if !reset_loaded_tools
            && definitions
                .last()
                .is_some_and(|tool| tool.name == maka_tools::availability::SEARCH)
        {
            let top_level = if language.is_some() {
                bound.direct_only()
            } else {
                bound
            };
            top_level
                .append_loaded_definitions(&mut definitions)
                .await?;
        }
        Ok(BoundStepTools {
            definitions,
            catalog,
            config: current,
        })
    }

    pub(super) fn install_step_tools(
        &self,
        step: StepId,
        catalog: maka_tools::ToolCatalog,
    ) -> Result<(), RunError> {
        *self
            .step_tools
            .lock()
            .map_err(|_| RunError::Internal("bound step tools lock poisoned".into()))? =
            Some((step, catalog));
        Ok(())
    }

    pub(super) fn installed_step_tools(&self, step: StepId) -> Option<maka_tools::ToolCatalog> {
        self.step_tools.lock().ok().and_then(|guard| {
            guard
                .as_ref()
                .filter(|(installed, _)| *installed == step)
                .map(|(_, catalog)| catalog.clone())
        })
    }

    pub(super) async fn validate_cached_step_catalog(
        &self,
        request: &RequestSpec,
        surface: &maka_agent_facts::composition::CompositionSurface,
        tool_contracts: &BTreeMap<String, String>,
        bound_catalog: &maka_tools::ToolCatalog,
        current: &maka_agent_api::session::ResolvedConfiguration,
    ) -> Result<(), RunError> {
        validate_tool_digest(request, surface)?;
        let code = matches!(&self.backend, NativeBackend::Model { cells: Some(_), .. });
        let (mcp, mode) = self.access.current_model_tools(&current.workspace)?;
        let selection = self
            .owner
            .selection_snapshot(
                &self.state,
                self.access.execution().run_id,
                &self.access.spec().tool_selection,
            )
            .await?;
        let _ = self.access.validate_model_tools_with_contracts(
            surface,
            &selection,
            &self.catalog,
            bound_catalog,
            &mcp,
            mode,
            current,
            tool_contracts,
        )?;
        for original in &surface.tools {
            if code || original.name == maka_tools::availability::SEARCH {
                let actual = match original.name.as_str() {
                    "exec" | "wait" | maka_tools::availability::SEARCH => Some(original.as_ref()),
                    _ => bound_catalog
                        .definitions()
                        .find(|tool| tool.name == original.name),
                }
                .ok_or_else(|| {
                    source_authority_changed(format!(
                        "selected control {} is unavailable",
                        original.name
                    ))
                })?;
                if !same_tool_contract(original, actual) {
                    return Err(source_authority_changed(format!(
                        "selected control {} contract changed",
                        original.name
                    )));
                }
            }
        }
        Ok(())
    }

    pub(super) fn tool_contracts(
        &self,
        catalog: &maka_tools::ToolCatalog,
        definitions: &[Arc<maka_agent_facts::tools::ToolDefinition>],
    ) -> Result<BTreeMap<String, String>, RunError> {
        let code = matches!(&self.backend, NativeBackend::Model { cells: Some(_), .. });
        let names: std::collections::BTreeSet<_> =
            definitions.iter().map(|tool| tool.name.as_str()).collect();
        catalog
            .definitions()
            .filter(|tool| code || names.contains(tool.name.as_str()))
            .map(|tool| tool_contract_digest(tool).map(|digest| (tool.name.clone(), digest)))
            .collect()
    }

    pub(super) async fn catalog_for_request(
        &self,
        view: &RunView,
        request: &RequestSpec,
    ) -> Result<maka_tools::ToolCatalog, RunError> {
        let surface: maka_agent_facts::composition::CompositionSurface = self
            .owner
            .run_content(view.run, &request.composition.surface)
            .await?;
        validate_tool_digest(request, &surface)?;
        let model = self.model()?.step_tool_model(view, request).await?;
        let bound = self.bind_step_tools(view, &model, false).await?;
        let code = matches!(&self.backend, NativeBackend::Model { cells: Some(_), .. });
        let current = self.access.live_configuration().await?;
        let (mcp, mode) = self.access.current_model_tools(&current.workspace)?;
        let selection = self
            .owner
            .selection_snapshot(
                &self.state,
                self.access.execution().run_id,
                &self.access.spec().tool_selection,
            )
            .await?;
        self.access
            .validate_model_tools(
                request,
                &surface,
                &selection,
                &self.catalog,
                &bound.catalog,
                &mcp,
                mode,
            )
            .await?;
        for original in &surface.tools {
            if code || original.name == maka_tools::availability::SEARCH {
                // Discovery affects the next request, not the original step's advertised tools.
                let actual = match original.name.as_str() {
                    "exec" | "wait" | maka_tools::availability::SEARCH => bound
                        .definitions
                        .iter()
                        .find(|tool| tool.name == original.name),
                    _ => bound
                        .catalog
                        .definitions()
                        .find(|tool| tool.name == original.name),
                }
                .ok_or_else(|| {
                    source_authority_changed(format!(
                        "selected control {} is unavailable",
                        original.name
                    ))
                })?;
                if !same_tool_contract(original, actual) {
                    return Err(source_authority_changed(format!(
                        "selected control {} contract changed",
                        original.name
                    )));
                }
            }
        }
        Ok(bound.catalog)
    }

    async fn catalog_for_step(
        &self,
        view: &RunView,
        step: StepId,
    ) -> Result<maka_tools::ToolCatalog, RunError> {
        if let Some((_, catalog)) = self
            .step_tools
            .lock()
            .map_err(|_| RunError::Internal("bound step tools lock poisoned".into()))?
            .as_ref()
            .filter(|(original, _)| *original == step)
        {
            return Ok(catalog.clone());
        }
        let history = self
            .state
            .session_history(view.spec.owner.clone(), view.spec.session_id.clone());
        let cut = history.capture().await?;
        let request = history.request(&cut, view.run, step).await?;
        let catalog = self.catalog_for_request(view, &request).await?;
        self.install_step_tools(step, catalog.clone())?;
        Ok(catalog)
    }

    pub(super) async fn reuse_step_tools(
        &self,
        view: &RunView,
        original: StepId,
        new: StepId,
    ) -> Result<(), RunError> {
        let request = self.state.request(view.run, original).await?;
        let catalog = self.catalog_for_request(view, &request).await?;
        self.install_step_tools(new, catalog)
    }

    async fn catalog_for_tool(
        &self,
        view: &RunView,
        tool: &Tool,
    ) -> Result<maka_tools::ToolCatalog, RunError> {
        let attempt = view
            .attempts
            .get(&tool.key.attempt)
            .ok_or_else(|| RunError::InvalidInput("tool has no original model attempt".into()))?;
        self.catalog_for_step(view, attempt.step).await
    }

    async fn advertised_tool(&self, view: &RunView, tool: &Tool) -> Result<bool, RunError> {
        let attempt = view
            .attempts
            .get(&tool.key.attempt)
            .ok_or_else(|| RunError::InvalidInput("tool has no original model attempt".into()))?;
        let step = attempt.step;
        let mut cache = self.step_advertised.lock().await;
        if let Some((cached_step, names)) = cache.as_ref()
            && *cached_step == step
        {
            return Ok(names.contains(&tool.call.name));
        }
        let history = self
            .state
            .session_history(view.spec.owner.clone(), view.spec.session_id.clone());
        let cut = history.capture().await?;
        let request = history.request(&cut, view.run, step).await?;
        let surface: maka_agent_facts::composition::CompositionSurface = serde_json::from_slice(
            &history
                .content(view.run, &request.composition.surface)
                .await?,
        )
        .map_err(RunError::Json)?;
        let names: HashSet<String> = surface
            .tools
            .iter()
            .map(|definition| definition.name.clone())
            .collect();
        let advertised = names.contains(&tool.call.name);
        *cache = Some((step, names));
        Ok(advertised)
    }

    async fn prepare_tool(
        &self,
        view: &RunView,
        tool: &Tool,
        catalog: maka_tools::ToolCatalog,
    ) -> Result<PreparedDispatch, ToolRejection> {
        let configuration = self.access.live_configuration().await.map_err(|error| {
            ToolRejection::PolicyDenied {
                message: error.to_string(),
            }
        })?;
        let virtual_cell = matches!(tool.call.name.as_str(), "exec" | "wait")
            && matches!(&self.backend, NativeBackend::Model { cells: Some(_), .. });
        let discovery = view.spec.tool_discovery
            && tool.call.name == maka_tools::availability::SEARCH
            && matches!(&self.backend, NativeBackend::Model { .. });
        if !virtual_cell
            && !discovery
            && configuration
                .tools
                .as_ref()
                .is_some_and(|names| !names.contains(&tool.call.name))
        {
            return Err(ToolRejection::PolicyDenied {
                message: "tool is outside current selection".into(),
            });
        }
        let input = tool
            .call
            .input
            .as_json()
            .ok_or_else(|| ToolRejection::InvalidInput {
                message: "tool arguments are not valid JSON".into(),
            })?;
        let context =
            self.context(view, &tool.key)
                .map_err(|error| ToolRejection::PreparationFailed {
                    message: error.to_string(),
                })?;
        if discovery {
            let available = self.availability(catalog);
            let top_level = if matches!(&self.backend, NativeBackend::Model { cells: Some(_), .. })
            {
                available.direct_only()
            } else {
                available
            };
            return top_level.prepare_search(input).map(|effect| {
                PreparedDispatch::ordinary(PreparedTool::regular(effect, ToolSemantics::Parallel))
            });
        }
        if matches!(tool.call.name.as_str(), "exec" | "wait") {
            return match &self.backend {
                NativeBackend::Model {
                    cells: Some(cells), ..
                } => {
                    cells
                        .prepare(
                            context,
                            &tool.call.name,
                            input,
                            catalog,
                            self.cancellation.clone(),
                            self.cancellation.child_token(),
                        )
                        .await
                }
                _ => Err(ToolRejection::Unavailable),
            }
            .map(|(effect, source)| PreparedDispatch {
                tool: PreparedTool::regular(effect, ToolSemantics::Parallel),
                source,
                input_ref: None,
            });
        }
        if matches!(&self.backend, NativeBackend::Model { cells: Some(_), .. })
            && !catalog.is_direct_only(&tool.call.name)
        {
            return Err(ToolRejection::Unavailable);
        }
        let semantics = catalog.semantics(&tool.call.name)?;
        PreparedTool::prepare(
            &self.owner,
            &self.access,
            &catalog,
            tool.call.name.clone(),
            input.clone(),
            context,
            self.cancellation.clone(),
            semantics,
        )
        .await
        .map(PreparedDispatch::ordinary)
    }
    pub(super) fn is_clean_executor_backend(&self) -> bool {
        matches!(&self.backend, NativeBackend::Executor(_)) && self.cleanup.confirmed()
    }

    pub(super) async fn finish(&self, terminal_exit: bool) -> Result<Finish, RunError> {
        if let Some(cells) = self.run_cells() {
            cells.join_original_workers().await;
        }
        match self.probe_original_cleanup().await? {
            CleanupProbe::Confirmed => {
                if !self.cleanup.confirmed() {
                    tracing::warn!("Original sources settled after historical cleanup errors");
                }
                Ok(Finish::Confirmed)
            }
            CleanupProbe::WorkersPending if terminal_exit && self.is_clean_executor_backend() => {
                Ok(Finish::Pending)
            }
            CleanupProbe::WorkersPending | CleanupProbe::Unconfirmed => {
                Err(RunError::CleanupUnconfirmed)
            }
        }
    }

    pub(super) async fn join_original_workers(&self) -> Result<(), RunError> {
        if let Some(cells) = self.run_cells() {
            cells.coordinator.cancel();
        }
        self.workers.close();
        match &self.backend {
            NativeBackend::Model { model, .. } => {
                self.workers.wait().await;
                model.original_worker_join().await?;
            }
            NativeBackend::Executor(executor) => {
                // External executors share `self.workers` with child-process teardown,
                // Host effects, and publications; never block shutdown on a wedged worker.
                let _ = executor.retire_root_observation().await?;
                executor.workers.close();
            }
        }
        if let Some(cells) = self.run_cells() {
            cells.join_original_workers().await;
        }
        Ok(())
    }

    pub(super) async fn original_cleanup_signals(&self) -> Vec<BoxFuture<'static, ()>> {
        let mut signals = self.original_effects.original_cleanup_signals().await;
        signals.extend(self.access.binding_cleanup_signals().await);
        if let Some(external) = self.external_effects.get() {
            signals.extend(external.original_cleanup_signals().await);
        }
        if let Some(cells) = self.run_cells() {
            signals.extend(cells.original_cleanup_signals());
        }
        if self.cleanup_signals_armed.set(()).is_ok() {
            let workers = self.workers.clone();
            workers.close();
            signals.push(Box::pin(async move {
                workers.wait().await;
            }));
            match &self.backend {
                NativeBackend::Model { model, .. } => {
                    signals.extend(model.original_cleanup_signals());
                }
                NativeBackend::Executor(executor) => {
                    executor.workers.close();
                    signals.extend(executor.original_cleanup_signals().await);
                }
            }
        }
        signals
    }
    pub(super) fn is_cleanup_unrecoverable(&self) -> bool {
        match &self.backend {
            NativeBackend::Model { model, .. } => model.is_cleanup_unrecoverable(),
            NativeBackend::Executor(_) => false,
        }
    }
    pub(super) async fn probe_original_cleanup(&self) -> Result<CleanupProbe, RunError> {
        self.prepared.lock().await.clear();
        if let Some(cells) = self.run_cells() {
            cells.coordinator.cancel();
            cells.close_original_workers();
        }
        if let NativeBackend::Executor(executor) = &self.backend {
            match executor.retire_root_observation().await {
                Ok(super::driver_executor::RootObservation::Deferred) => {
                    self.workers.close();
                    return Ok(CleanupProbe::WorkersPending);
                }
                Ok(super::driver_executor::RootObservation::Retired) => {}
                Err(error) => {
                    tracing::error!(%error, "Original executor root observation remains unresolved");
                }
            }
        }
        self.workers.close();
        if !self.workers.is_empty() {
            return Ok(CleanupProbe::WorkersPending);
        }
        let binding = self.access.binding_cleanup_confirmed().await;
        let external = match self.external_effects.get() {
            Some(external) => external.original_cleanup_confirmed().await,
            None => Ok(true),
        };
        let (backend, cells_cleanup_confirmed) = match &self.backend {
            NativeBackend::Model { model, cells } => {
                model.workers.close();
                let model = if model.workers.is_empty() {
                    model.original_cleanup_confirmed().await
                } else {
                    Ok(false)
                };
                let has_cells = cells.is_some();
                let cells = match cells {
                    Some(cells) if cells.coordinator.is_idle() && !cells.has_original_workers() => {
                        cells.original_cleanup_confirmed().await
                    }
                    Some(_) => Ok(false),
                    None => Ok(true),
                };
                let cells_cleanup_confirmed = has_cells && matches!(&cells, Ok(true));
                let backend = match (model, cells) {
                    (Ok(model), Ok(cells)) => Ok(model && cells),
                    (Err(error), _) | (_, Err(error)) => Err(error),
                };
                (backend, cells_cleanup_confirmed)
            }
            NativeBackend::Executor(executor) => {
                executor.workers.close();
                let executor = match executor.original_cleanup_confirmed().await {
                    Ok(confirmed) => confirmed,
                    Err(error) => {
                        tracing::error!(%error, "Original executor cleanup remains unresolved");
                        false
                    }
                };
                let cells = match self.run_cells() {
                    Some(cells) if cells.coordinator.is_idle() && !cells.has_original_workers() => {
                        match cells.original_cleanup_confirmed().await {
                            Ok(confirmed) => confirmed,
                            Err(error) => {
                                tracing::error!(%error, "Original executor cell cleanup remains unresolved");
                                false
                            }
                        }
                    }
                    Some(_) => false,
                    None => true,
                };
                (Ok(executor && cells), cells)
            }
        };
        let ordinary = self
            .original_effects
            .settle_all(cells_cleanup_confirmed)
            .await;
        // Global Evidence records historical errors. Only these source-owned
        // physical and canonical ACK proofs release this particular Scope.
        let binding = match binding {
            Ok(confirmed) => confirmed,
            Err(error) => {
                tracing::error!(%error, "Original binding cleanup remains unresolved");
                false
            }
        };
        let ordinary = match ordinary {
            Ok(confirmed) => confirmed,
            Err(error) => {
                tracing::error!(%error, "Original effects cleanup remains unresolved");
                false
            }
        };
        let external = match external {
            Ok(confirmed) => confirmed,
            Err(error) => {
                tracing::error!(%error, "Original external cleanup remains unresolved");
                false
            }
        };
        let backend = match backend {
            Ok(confirmed) => confirmed,
            Err(error) => {
                tracing::error!(%error, "Original backend cleanup remains unresolved");
                false
            }
        };
        if binding
            && ordinary
            && external
            && backend
            && self.prepared.lock().await.is_empty()
            && self.workers.is_empty()
        {
            Ok(CleanupProbe::Confirmed)
        } else {
            Ok(CleanupProbe::Unconfirmed)
        }
    }
    pub(super) fn has_live_resources(&self) -> bool {
        !self.original_effects.is_empty()
            || self
                .external_effects
                .get()
                .is_some_and(|external| external.has_retained())
            || matches!(&self.backend, NativeBackend::Model { model, .. } if model.original_cleanup.has_retained())
            || self
                .run_cells()
                .is_some_and(|cells| !cells.coordinator.is_idle() || cells.has_original_workers())
    }
    pub(super) fn has_pending_publication(&self) -> bool {
        self.original_effects.has_pending_publication()
            || self
                .external_effects
                .get()
                .is_some_and(|external| external.has_pending_publication())
            || self
                .run_cells()
                .is_some_and(|cells| cells.has_pending_publication())
            || match &self.backend {
                NativeBackend::Model { model, .. } => {
                    model.original_cleanup.has_pending_publication()
                }
                NativeBackend::Executor(executor) => executor.has_pending_publication(),
            }
    }
    pub(super) async fn holds_pending_publication(
        &self,
        publication: &maka_agent_engine::PendingPublication,
    ) -> bool {
        match &self.backend {
            NativeBackend::Model { model, .. } => {
                model.original_cleanup.holds_publication(publication)
            }
            NativeBackend::Executor(executor) => executor.holds_publication(publication).await,
        }
    }

    pub(super) fn run_cells(&self) -> Option<&Arc<super::driver_cells::RunCells>> {
        match &self.backend {
            NativeBackend::Model { cells, .. } => cells.as_ref(),
            NativeBackend::Executor(_) => self.external_effects.get()?.cells.as_ref(),
        }
    }
}

impl DriverPorts for NativeDriver {
    fn work_facts_for_compaction<'a>(
        &'a self,
        view: &'a RunView,
        replays_input: bool,
    ) -> BoxFuture<'a, Result<Option<String>, RunError>> {
        async move {
            let session = &view.spec.session_id;
            if !self.owner.is_baka_memory_session(session) {
                return Ok(None);
            }
            // A pre-turn checkpoint replays its admitted Host input after the
            // summary. Only a worker-only delta still needs the card snapshot.
            if replays_input && let Some(reference) = &view.spec.work_facts_delta {
                let admitted: maka_agent_facts::input::DeliveredMessage =
                    self.owner.run_content(view.run, reference).await?;
                if admitted.content.text.ends_with("</open_choices>") {
                    return Ok(None);
                }
            }
            let items = self
                .owner
                .baka
                .open_choices(session)
                .await
                .map_err(|error| RunError::Internal(error.to_string()))?;
            Ok(Some(super::baka::format_open_choices(&items)))
        }
        .boxed()
    }

    fn refresh_memory_for_compaction<'a>(
        &'a self,
        view: &'a RunView,
    ) -> BoxFuture<'a, Result<Option<maka_agent_facts::memory::MemoryProjection>, RunError>> {
        async move {
            if view.spec.memory_admission != maka_agent_facts::memory::MemoryAdmission::Enabled {
                return Ok(None);
            }
            let Ok(model) = self.model() else {
                return Ok(None);
            };
            if !model.allows_memory_replay() || model.memory.is_none() {
                return Ok(None);
            }
            let refreshed = self
                .owner
                .capture_baka_memory_projection(&view.spec.session_id, true, false)
                .await
                .map_err(RunError::InvalidInput)?;
            Ok(refreshed.map(|arc| (*arc).clone()))
        }
        .boxed()
    }
    fn handoff_checkpoint<'a>(
        &'a self,
        view: &'a RunView,
        baseline: ContentBlob,
        target: maka_agent_facts::configuration::ModelSelection,
        candidate: Option<maka_agent_facts::context::SummaryOrigin>,
    ) -> BoxFuture<'a, Result<(), RunError>> {
        async move {
            if let Some(origin) = candidate {
                self.model()?
                    .validate_handoff_candidate(view, origin)
                    .await?;
            }
            self.resume_after_checkpoint(view, baseline, target).await
        }
        .boxed()
    }
    fn external_activation(&self) -> Option<&str> {
        Some(&self.owner.revision.activation)
    }
    fn external(&self) -> Option<Arc<dyn ExternalPorts>> {
        match &self.backend {
            NativeBackend::Executor(executor) => Some(executor.clone()),
            _ => None,
        }
    }
    fn publication(&self) -> Option<Arc<dyn ExternalPublicationPorts>> {
        match &self.backend {
            NativeBackend::Executor(executor) => Some(executor.clone()),
            NativeBackend::Model { .. } => None,
        }
    }
    fn cells(&self) -> Option<Arc<dyn CellPorts>> {
        self.run_cells()
            .map(|cells| cells.clone() as Arc<dyn CellPorts>)
    }
    fn direct_tool_batching(&self) -> bool {
        matches!(self.backend, NativeBackend::Model { cells: None, .. })
    }
    fn now(&self) -> UnixMillis {
        UnixMillis(now().try_into().expect("Unix milliseconds"))
    }
    fn prepare_step(
        self: Arc<Self>,
        view: RunView,
        mode: Preparation,
    ) -> BoxFuture<'static, Result<PreparedStep, RunError>> {
        Box::pin(async move {
            struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);
            impl<T> Drop for AbortOnDrop<T> {
                fn drop(&mut self) {
                    self.0.abort();
                }
            }
            // Isolate step preparation and history replay onto a fresh worker stack
            // tracked by self.workers so outer driver frames never stack beneath replay.
            let worker = self.clone();
            let mut handle = AbortOnDrop(self.workers.spawn(async move {
                worker.access.live_configuration().await?;
                use super::driver_model::PrepareStepFor;
                let target = match mode {
                    Preparation::Initial
                    | Preparation::ToolContinuation { .. }
                    | Preparation::RequiredToolFallback { .. } => PrepareStepFor::Dispatch,
                    _ => PrepareStepFor::Publication,
                };
                worker
                    .model()?
                    .prepare_step(&view, mode, &worker, target)
                    .await
            }));
            (&mut handle.0).await.map_err(|error| {
                if error.is_cancelled() {
                    RunError::Cancelled
                } else {
                    RunError::InvalidInput(format!("step preparation task failed: {error}"))
                }
            })?
        })
    }
    fn assess_recovery<'a>(
        &'a self,
        view: &'a RunView,
        attempt: ModelAttemptId,
        request: RequestSpec,
    ) -> BoxFuture<'a, Result<RecoveryEvidence, RunError>> {
        Box::pin(async move { self.model()?.assess_recovery(view, attempt, request).await })
    }
    fn validate_transport_selection<'a>(
        &'a self,
        view: &'a RunView,
        attempt: ModelAttemptId,
        phase: maka_agent_facts::model::retry_transport::RetryTransportPhase,
    ) -> BoxFuture<'a, Result<(), RunError>> {
        Box::pin(async move {
            let original = view.attempts.get(&attempt).ok_or_else(|| {
                RunError::InvalidInput("transport selection lost its original attempt".into())
            })?;
            let request = self.state.request(view.run, original.step).await?;
            self.catalog_for_request(view, &request).await?;
            self.model()?
                .validate_transport_selection(view, attempt, phase)
        })
    }

    fn model_admission(
        &self,
        run: RunId,
        attempt: ModelAttemptId,
        request: &RequestSpec,
    ) -> Result<serde_json::Value, RunError> {
        self.model()?;
        if run != self.access.execution().run_id {
            return Err(RunError::InvalidInput("foreign model admission".into()));
        }
        super::cleanup_driver::model_admission(
            &self.owner,
            self.access.execution(),
            attempt,
            request,
        )
    }

    fn start_model(
        &self,
        run: RunId,
        attempt: ModelAttemptId,
        input: AdmittedModelInput,
        witness: maka_agent_engine::ModelWitness,
    ) -> BoxFuture<'_, Result<ModelConnection, RunError>> {
        Box::pin(async move {
            let view = self.state.frontier(run).await?;
            super::cleanup_driver::validate_model_reader_start(
                &self.owner,
                &view,
                attempt,
                &input.request,
            )?;
            let writer = self.owner.store.data_writer_for_work(
                self.access.custody().as_ref(),
                &self.access.execution().session_id,
            )?;
            let witness = witness.with_data_writer(writer)?;
            self.model()?
                .start_model(&view, attempt, input, witness, self)
                .await
        })
    }
    fn observe_model(
        &self,
        run: RunId,
        attempt: ModelAttemptId,
        descriptor: ContentRef,
        after_index: u64,
        witness: maka_agent_engine::ModelWitness,
    ) -> BoxFuture<'_, Result<ModelConnection, RunError>> {
        Box::pin(async move {
            let writer = self.owner.store.data_writer_for_work(
                self.access.custody().as_ref(),
                &self.access.execution().session_id,
            )?;
            let witness = witness.with_data_writer(writer)?;
            self.model()?
                .observe_model(run, attempt, descriptor, after_index, witness)
                .await
        })
    }
    fn cancel_model(
        &self,
        run: RunId,
        attempt: ModelAttemptId,
    ) -> BoxFuture<'_, Result<(), RunError>> {
        Box::pin(async move { self.model()?.cancel_model(run, attempt).await })
    }
    fn decide_tool<'a>(
        &'a self,
        view: &'a RunView,
        tool: &'a Tool,
    ) -> BoxFuture<'a, Result<PreparedDecision, RunError>> {
        Box::pin(async move {
            if !self.advertised_tool(view, tool).await? {
                return Ok(PreparedDecision {
                    decision: ToolDecision::Rejected {
                        rejection: ToolRejection::Unavailable,
                        display: Default::default(),
                    },
                    contents: vec![],
                });
            }
            let input = match tool.call.input.as_json() {
                Some(input) => ContentBlob::json(input)?,
                None => {
                    return Ok(PreparedDecision {
                        decision: ToolDecision::Rejected {
                            display: tool
                                .decision
                                .as_ref()
                                .map(|decision| decision.display().clone())
                                .unwrap_or_default(),
                            rejection: ToolRejection::InvalidInput {
                                message: "invalid tool arguments".into(),
                            },
                        },
                        contents: vec![],
                    });
                }
            };
            let catalog = self.catalog_for_tool(view, tool).await?;
            let mut prepared = match self.prepare_tool(view, tool, catalog).await {
                Ok(prepared) => prepared,
                Err(rejection) => {
                    return Ok(PreparedDecision {
                        decision: ToolDecision::Rejected {
                            rejection,
                            display: tool
                                .decision
                                .as_ref()
                                .map(|decision| decision.display().clone())
                                .unwrap_or_default(),
                        },
                        contents: vec![],
                    });
                }
            };
            let approval = prepared.tool.approval_id();
            let display = prepared.tool.display(view.spec.language.tag());
            let semantics = prepared.tool.semantics;
            prepared.input_ref = Some(input.reference().clone());
            self.prepared
                .lock()
                .await
                .insert(tool_key(&tool.key), prepared);
            Ok(PreparedDecision {
                decision: ToolDecision::Approved {
                    semantics,
                    input: input.reference().clone(),
                    resources: vec![],
                    approval,
                    display,
                },
                contents: vec![input],
            })
        })
    }
    fn prevalidate_decided_tool<'a>(
        &'a self,
        view: &'a RunView,
        tool: &'a Tool,
        decision: &'a PreparedDecision,
    ) -> BoxFuture<'a, Result<Option<maka_agent_engine::ports::PrevalidatedTool>, RunError>> {
        Box::pin(async move {
            use maka_agent_engine::ports::PrevalidatedTool;
            let ToolDecision::Approved {
                input,
                resources,
                approval: None,
                semantics,
                ..
            } = &decision.decision
            else {
                return Ok(None);
            };
            self.owner
                .require_execution(&self.access.execution().session_id)
                .await
                .map_err(RunError::InvalidInput)?;
            let configuration = match self.access.live_configuration().await {
                Ok(configuration) => configuration,
                Err(error) => {
                    return Ok(Some(PrevalidatedTool::Denied(
                        ToolRejection::PolicyDenied {
                            message: error.to_string(),
                        },
                    )));
                }
            };
            let virtual_cell = matches!(tool.call.name.as_str(), "exec" | "wait")
                && matches!(&self.backend, NativeBackend::Model { cells: Some(_), .. });
            let discovery = view.spec.tool_discovery
                && tool.call.name == maka_tools::availability::SEARCH
                && matches!(&self.backend, NativeBackend::Model { .. });
            if !virtual_cell
                && !discovery
                && configuration
                    .tools
                    .as_ref()
                    .is_some_and(|names| !names.contains(&tool.call.name))
            {
                return Ok(Some(PrevalidatedTool::Denied(
                    ToolRejection::PolicyDenied {
                        message: "tool is outside current selection".into(),
                    },
                )));
            }
            if resources
                .iter()
                .any(|resource| matches!(resource, ResourceRecovery::Unavailable { .. }))
            {
                return Ok(Some(PrevalidatedTool::Blocked(
                    BlockerKind::ResourcesUnavailable {
                        tool: tool.key.clone(),
                    },
                )));
            }
            let Some(bytes) = decision
                .contents
                .iter()
                .find(|blob| blob.reference() == input)
                .and_then(|blob| blob.memory_bytes())
            else {
                return Ok(None);
            };
            let verified_by_prepare = {
                let prepared_map = self.prepared.lock().await;
                let Some(prepared) = prepared_map.get(&tool_key(&tool.key)) else {
                    return Ok(None);
                };
                if prepared.tool.semantics != *semantics || prepared.tool.approval_id().is_some() {
                    return Ok(None);
                }
                prepared.input_ref.as_ref() == Some(input)
            };
            if !verified_by_prepare {
                let saved: serde_json::Value =
                    serde_json::from_slice(bytes).map_err(RunError::Json)?;
                if tool.call.input.as_json() != Some(&saved) {
                    return Ok(Some(PrevalidatedTool::Denied(
                        ToolRejection::PolicyDenied {
                            message: "tool input differs from its decided input".into(),
                        },
                    )));
                }
            }
            let mut prospective = tool.clone();
            prospective.decision = Some(decision.decision.clone());
            match self
                .original_effects
                .lookup_prospective_operation(prospective)
                .await
            {
                Ok(OriginalLookup::Absent) => Ok(Some(PrevalidatedTool::Allowed)),
                Ok(OriginalLookup::Found(_)) => Ok(Some(PrevalidatedTool::Found)),
                Ok(OriginalLookup::Blocked(reason)) => {
                    Ok(Some(PrevalidatedTool::LookupBlocked(reason)))
                }
                Err(error) => Err(error),
            }
        })
    }
    fn validate_tool<'a>(
        &'a self,
        view: &'a RunView,
        tool: &'a Tool,
    ) -> BoxFuture<'a, Result<ToolValidation, RunError>> {
        Box::pin(async move {
            self.owner
                .require_execution(&self.access.execution().session_id)
                .await
                .map_err(RunError::InvalidInput)?;
            let configuration = match self.access.live_configuration().await {
                Ok(configuration) => configuration,
                Err(error) => {
                    return Ok(ToolValidation::Denied {
                        rejection: ToolRejection::PolicyDenied {
                            message: error.to_string(),
                        },
                    });
                }
            };
            let virtual_cell = matches!(tool.call.name.as_str(), "exec" | "wait")
                && matches!(&self.backend, NativeBackend::Model { cells: Some(_), .. });
            let discovery = view.spec.tool_discovery
                && tool.call.name == maka_tools::availability::SEARCH
                && matches!(&self.backend, NativeBackend::Model { .. });
            if !virtual_cell
                && !discovery
                && configuration
                    .tools
                    .as_ref()
                    .is_some_and(|names| !names.contains(&tool.call.name))
            {
                return Ok(ToolValidation::Denied {
                    rejection: ToolRejection::PolicyDenied {
                        message: "tool is outside current selection".into(),
                    },
                });
            }
            let Some(ToolDecision::Approved {
                input,
                resources,
                approval,
                semantics,
                ..
            }) = &tool.decision
            else {
                return Ok(ToolValidation::Denied {
                    rejection: ToolRejection::PolicyDenied {
                        message: "tool has no original approval".into(),
                    },
                });
            };
            if resources
                .iter()
                .any(|resource| matches!(resource, ResourceRecovery::Unavailable { .. }))
            {
                return Ok(ToolValidation::Blocked(BlockerKind::ResourcesUnavailable {
                    tool: tool.key.clone(),
                }));
            }
            let saved: serde_json::Value = self.decode(input).await?;
            if tool.call.input.as_json() != Some(&saved) {
                return Ok(ToolValidation::Denied {
                    rejection: ToolRejection::PolicyDenied {
                        message: "tool input differs from its decided input".into(),
                    },
                });
            }
            if !self
                .prepared
                .lock()
                .await
                .contains_key(&tool_key(&tool.key))
            {
                let catalog = self.catalog_for_tool(view, tool).await?;
                let prepared = match self.prepare_tool(view, tool, catalog).await {
                    Ok(prepared) => prepared,
                    Err(rejection) => return Ok(ToolValidation::Denied { rejection }),
                };
                if prepared.tool.semantics != *semantics {
                    return Ok(ToolValidation::Denied {
                        rejection: ToolRejection::PolicyDenied {
                            message: "tool semantics changed during original preparation".into(),
                        },
                    });
                }
                if prepared.tool.approval_id() != *approval {
                    return Ok(ToolValidation::Denied {
                        rejection: ToolRejection::PolicyDenied {
                            message: "tool approval changed during original preparation".into(),
                        },
                    });
                }
                self.prepared
                    .lock()
                    .await
                    .insert(tool_key(&tool.key), prepared);
            }
            Ok(ToolValidation::Allowed)
        })
    }
    fn lookup_original(
        &self,
        run: RunId,
        key: ToolKey,
    ) -> BoxFuture<'_, Result<OriginalLookup, RunError>> {
        Box::pin(async move {
            if run != self.access.execution().run_id {
                return Err(RunError::InvalidInput("foreign original lookup".into()));
            }
            let source = effects::ReadSource::Intent(key);
            let Some((reference, request)) = self
                .original_effects
                .recovery_request(&source, None, None)
                .await?
            else {
                return Ok(OriginalLookup::Absent);
            };
            if let Err(error) = request.finish().await {
                self.original_effects.retain_reader(source, request);
                return Err(RunError::Tool(ToolError::CleanupUnconfirmed(error)));
            }
            Ok(OriginalLookup::Found(reference))
        })
    }
    fn dispatch_tool(
        &self,
        run: RunId,
        tool: Tool,
    ) -> BoxFuture<'_, Result<DispatchOutcome, RunError>> {
        Box::pin(async move {
            let cached_selection = self.original_effects.cached_selection()?;
            let verify_owned = cached_selection
                .as_ref()
                .map(|(reference, _)| reference.clone());
            let (original, sequence) = self
                .access
                .driver_tool_admission(tool.key.clone(), verify_owned)
                .await
                .map_err(RunError::Internal)?;
            let original =
                original.ok_or_else(|| RunError::InvalidInput("missing original tool".into()))?;
            if run != self.access.execution().run_id
                || !original.admitted
                || original.call != tool.call
            {
                return Err(RunError::InvalidInput(
                    "tool has no original committed admission".into(),
                ));
            }
            let sequence = sequence.ok_or_else(|| {
                RunError::InvalidInput("tool admission receipt is unavailable".into())
            })?;
            // Cache loss is not a license to repeat an admitted call.
            let selected = match cached_selection {
                Some((_, snapshot)) => self
                    .original_effects
                    .selected_from_snapshot(&snapshot, &tool.call.name)?,
                None => {
                    self.original_effects
                        .selected_for_tool(&tool.call.name)
                        .await?
                }
            };
            let effect = self
                .prepared
                .lock()
                .await
                .remove(&tool_key(&tool.key))
                .ok_or_else(|| {
                    RunError::from(BlockerKind::OriginalAdmissionUnknown {
                        tool: tool.key.clone(),
                    })
                })?;
            let PreparedDispatch {
                tool: PreparedTool { effect, local, .. },
                source,
                ..
            } = effect;
            let running = match effect.begin(sequence, self.cancellation.clone()) {
                Ok(running) => running,
                Err(error) => {
                    return Ok(DispatchOutcome::Prevented {
                        rejection: ToolRejection::PolicyDenied {
                            message: error.to_string(),
                        },
                    });
                }
            };
            let effects = self.original_effects.clone();
            let (custody, future) = running.execute();
            let progress = self
                .access
                .worker_progress()
                .filter(|_| !matches!(tool.call.name.as_str(), "exec" | "wait"))
                .map(|run| {
                    run.track(
                        format!("native/{sequence}"),
                        super::worker_progress::tool(
                            &tool.call.name,
                            tool.call
                                .input
                                .as_json()
                                .unwrap_or(&serde_json::Value::Null),
                        ),
                    )
                });
            let original = effects.own(custody, tool.key, selected, source);
            let cleanup = self.cleanup.clone();
            let (reply, observation) = oneshot::channel();
            self.workers.spawn(async move {
                let result = AssertUnwindSafe(future).catch_unwind().await;
                let result = match result {
                    Ok(result) => result,
                    Err(_) => Err(ToolError::OutcomeUnknown("tool worker panicked".into())),
                };
                if let Err(error) = &result {
                    cleanup.observe_tool(error);
                }
                let result = effects.complete(original, result, local).await;
                drop(progress);
                let _ = reply.send(result);
            });
            observation
                .await
                .map_err(|_| RunError::Internal("original tool observation closed".into()))?
        })
    }
    fn observe_operation(
        &self,
        reference: RecoveryRef,
    ) -> BoxFuture<'_, Result<OperationReply, RunError>> {
        Box::pin(async move {
            let source = effects::ReadSource::Operation(reference.clone());
            let (_, request) = self
                .original_effects
                .recovery_request(&source, None, None)
                .await?
                .ok_or_else(|| {
                    RunError::from(BlockerKind::CurrentAuthorityUnavailable {
                        stage: AuthorityStage::BackendScope,
                        diagnostic: "original caller intent is unavailable".into(),
                    })
                })?;
            let original = match request.recover(reference.clone()) {
                Ok(original) => original.await,
                Err(error) => Err(error),
            };
            let reply = OperationReply {
                reference,
                receipt: match original {
                    Ok(Some(observation)) => Receipt::Recorded {
                        outcome: observation.outcome,
                        cleanup: observation.cleanup,
                    },
                    Ok(None) => Receipt::NotRecorded,
                    Err(diagnostic) => Receipt::Unavailable { diagnostic },
                },
            };
            if let Err(message) = request.finish().await {
                self.original_effects.retain_reader(source, request);
                return Err(RunError::Tool(ToolError::OperationCleanupUnconfirmed {
                    message,
                    observation: Box::new(reply),
                }));
            }
            Ok(reply)
        })
    }
    fn classify_recovered_operation(
        &self,
        reply: &OperationReply,
    ) -> Option<(bool, maka_agent_facts::tool_output::OperationProjection)> {
        crate::tools::recovered_operation(reply)
    }
    fn cancel_live(&self, run: RunId) {
        if run == self.access.execution().run_id {
            self.cancellation.cancel();
            if let Some(cells) = self.run_cells() {
                cells.coordinator.cancel();
            }
        }
    }
}
