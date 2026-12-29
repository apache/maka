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
use maka_agent_authority::permissions::Access;
use maka_agent_engine::{DriverExit, cleanup::Evidence};
use maka_agent_facts::durable::*;
use maka_agent_facts::execution::{CodeLanguage, ToolMode};
use maka_agent_state::fold::RunView;
use serde::de::DeserializeOwned;

#[derive(Debug)]
pub(super) struct RestorationError {
    pub(super) stage: Option<AuthorityStage>,
    pub(super) cause: RunError,
}
impl From<RunError> for RestorationError {
    fn from(cause: RunError) -> Self {
        Self {
            stage: Some(AuthorityStage::InputCodec),
            cause,
        }
    }
}
impl From<maka_event_log::StoreError> for RestorationError {
    fn from(cause: maka_event_log::StoreError) -> Self {
        RunError::from(cause).into()
    }
}

const SELECTION_CACHE_CAPACITY: usize = 16;

impl Owner {
    pub(super) fn cache_selection_snapshot(
        &self,
        reference: ContentRef,
        snapshot: Arc<crate::tools::SelectionSnapshot>,
    ) {
        let mut cache = self
            .selection_cache
            .lock()
            .expect("selection snapshot cache poisoned");
        if let Some(index) = cache.iter().position(|(key, _)| key == &reference) {
            cache.remove(index);
        } else if cache.len() >= SELECTION_CACHE_CAPACITY {
            cache.remove(0);
        }
        cache.push((reference, snapshot));
    }

    pub(super) fn cached_selection_snapshot(
        &self,
        reference: &ContentRef,
    ) -> Option<Arc<crate::tools::SelectionSnapshot>> {
        let mut cache = self
            .selection_cache
            .lock()
            .expect("selection snapshot cache poisoned");
        cache
            .iter()
            .position(|(key, _)| key == reference)
            .map(|index| {
                let entry = cache.remove(index);
                let snapshot = Arc::clone(&entry.1);
                cache.push(entry);
                snapshot
            })
    }

    pub(super) async fn selection_snapshot(
        &self,
        state: &maka_agent_state::Store,
        run: RunId,
        reference: &ContentRef,
    ) -> Result<Arc<crate::tools::SelectionSnapshot>, RunError> {
        if let Some(snapshot) = self.cached_selection_snapshot(reference) {
            state.verify_owned_content(run, reference.clone()).await?;
            return Ok(snapshot);
        }
        let bytes = state.content(run, reference.clone()).await?;
        let snapshot: Arc<crate::tools::SelectionSnapshot> = Arc::new(
            serde_json::from_slice(&bytes)
                .map_err(|error| RunError::InvalidInput(error.to_string()))?,
        );
        self.cache_selection_snapshot(reference.clone(), Arc::clone(&snapshot));
        Ok(snapshot)
    }

    pub(super) async fn run_content<T: DeserializeOwned>(
        &self,
        run: RunId,
        reference: &ContentRef,
    ) -> Result<T, RunError> {
        let bytes = self.durable.content(run, reference.clone()).await?;
        serde_json::from_slice(&bytes).map_err(|error| RunError::InvalidInput(error.to_string()))
    }

    /// Rehydrate data, then bind it to independently acquired current capabilities.
    pub(super) async fn restored_data(
        &self,
        view: &RunView,
    ) -> Result<(CapturedRun, Arc<crate::tools::SelectionSnapshot>), RestorationError> {
        self.require_execution_spec(&view.spec)
            .await
            .map_err(|error| RestorationError {
                stage: None,
                cause: RunError::InvalidInput(error.to_string()),
            })?;
        let current = self
            .mutable_session(&view.spec.session_id)
            .await
            .map_err(|error| RestorationError {
                stage: Some(AuthorityStage::CurrentSession),
                cause: RunError::InvalidInput(error),
            })?;
        let selection = self
            .selection_snapshot(&self.durable, view.run, &view.spec.tool_selection)
            .await?;
        let system: Option<SystemPrompt> =
            self.run_content(view.run, &view.spec.system_prompt).await?;
        let (model, executor) = match &view.spec.backend {
            BackendSpec::Model { descriptor, .. } => {
                let bytes = self.durable.content(view.run, descriptor.clone()).await?;
                (
                    Some(crate::model::AcceptedModel::from_backend(
                        &view.spec.backend,
                        &bytes,
                    )?),
                    None,
                )
            }
            BackendSpec::Executor { descriptor, .. } => {
                if self.store.checkpoint_execution().is_some() {
                    return Err(RunError::InvalidInput(
                        "execution_grant_requires_native_model_backend".into(),
                    )
                    .into());
                }
                (None, Some(self.run_content(view.run, descriptor).await?))
            }
            BackendSpec::Historical { .. } => {
                return Err(RunError::InvalidInput(
                    "Static history cannot obtain a live backend".into(),
                )
                .into());
            }
        };
        if self.settings.baka {
            self.baka.load().await.map_err(|error| RestorationError {
                stage: Some(AuthorityStage::ToolBindings),
                cause: RunError::InvalidInput(error.to_string()),
            })?;
        }
        let is_baka = self.settings.baka && self.baka.is(&view.spec.session_id);
        let read_only_discovery = self.scheduler.investigation_profile(&view.spec.session_id)
            == Some(DiscoveryWorkerTools::ReadOnly);
        let external_bridge = matches!(&view.spec.backend, BackendSpec::Executor { selection, .. } if selection.executor == "external");
        let host_tools = !read_only_discovery && !is_baka && (model.is_some() || external_bridge);
        let catalog = if !host_tools {
            self.mcp_projects.base_ready().await
        } else {
            let floor = self
                .capture_sandbox(
                    &current.configuration,
                    &view.spec.permission_ceiling.sandbox,
                )
                .await
                .map_err(|error| RestorationError {
                    stage: Some(AuthorityStage::WorkspaceScope),
                    cause: RunError::InvalidInput(error),
                })?;
            self.mcp_projects
                .capture(&current.configuration.workspace, &floor)
                .await
                .map_err(|error| RestorationError {
                    stage: Some(AuthorityStage::ToolBindings),
                    cause: RunError::InvalidInput(error),
                })?
        };
        let catalog = if host_tools {
            self.mcp_projects
                .with_client(&view.spec.session_id, catalog)
                .map_err(|error| RestorationError {
                    stage: Some(AuthorityStage::ToolBindings),
                    cause: RunError::InvalidInput(error),
                })?
        } else {
            catalog
        };
        let compaction_prompt = match &view.spec.compaction_prompt {
            Some(reference) => Some(self.run_content(view.run, reference).await?),
            None => None,
        };
        let input: maka_agent_facts::input::RunInput =
            self.run_content(view.run, &view.spec.input).await?;
        let fingerprint = match input {
            maka_agent_facts::input::RunInput::Message {
                request_fingerprint,
                ..
            } => request_fingerprint.unwrap_or_default(),
            _ => String::new(),
        };
        let memory = match &view.spec.memory_projection {
            Some(reference) => Some(Arc::new(self.run_content(view.run, reference).await?)),
            None => None,
        };
        let basis = CapturedRun {
            automatic_memory_epoch: view.spec.automatic_memory_epoch,
            memory_admission: view.spec.memory_admission,
            memory,
            mcp_catalog: Some(catalog.clone()),
            mcp_revision: view.spec.mcp_revision.clone(),
            client_mcp: catalog.client_mcp,
            compaction_prompt,
            collaboration_mode: view.spec.collaboration,
            language: view.spec.language,
            background_kind: match &view.spec.trigger {
                Trigger::HistorySource => {
                    return Err(RunError::InvalidInput(
                        "Historical source is not executable".into(),
                    )
                    .into());
                }
                Trigger::Goal { goal_id } => BackgroundKind::Goal(*goal_id),
                Trigger::Schedule { schedule_id } => BackgroundKind::Schedule {
                    task_id: schedule_id.clone(),
                },
                Trigger::Message { .. }
                | Trigger::CheckpointHandoff { .. }
                | Trigger::Continuation { .. }
                | Trigger::ContextCompact => BackgroundKind::Interactive,
            },
            tool_discovery: view.spec.tool_discovery,
            allowed_tools: view.spec.allowed_tools.clone(),
            background: None,
            background_sandbox_ceiling: None,
            internal_bindings: Arc::new(selection.internal_bindings.clone()),
            behavior: system,
            model,
            executor,
            workspace: current.configuration.workspace,
            binding: current.configuration.binding,
            fingerprint,
        };
        Ok((basis, selection))
    }

    pub(super) fn run_catalog(
        &self,
        access: Arc<RunAccess>,
        mcp: &crate::mcp::Catalog,
        frozen: &crate::tools::SelectionSnapshot,
    ) -> Result<maka_tools::ToolCatalog, RunError> {
        let live = self
            .tool_catalog
            .for_run(
                self.configuration.clone(),
                self.workers.clone(),
                access.clone(),
            )
            .map_err(RunError::InvalidInput)?;
        let live_tools = mcp
            .for_run(access.clone(), live)
            .map_err(RunError::InvalidInput)?;
        let live_tools = self
            .tool_providers
            .for_run(access.clone(), &mcp.bindings, live_tools)
            .map_err(RunError::InvalidInput)?;
        let owner = access.owner().map_err(RunError::InvalidInput)?;

        let live_tools =
            super::image_generation::bind_for_run(owner.clone(), access.clone(), live_tools)
                .map_err(RunError::InvalidInput)?;
        let live_tools = super::video_view::bind_for_run(owner.clone(), access.clone(), live_tools)
            .map_err(RunError::InvalidInput)?;
        let live_tools =
            super::mcp::tools::bind_for_run(owner.clone(), access.clone(), &self.tools, live_tools)
                .map_err(RunError::InvalidInput)?;
        let live_tools = super::settings_tools::bind_for_run(
            owner.clone(),
            access.clone(),
            &self.tools,
            live_tools,
        )
        .map_err(RunError::InvalidInput)?;
        let is_baka_memory = self.is_baka_memory_session(&access.execution().session_id);
        let live_tools =
            super::quick_tools_tools::bind_for_run(owner, access, &self.tools, live_tools)
                .map_err(RunError::InvalidInput)?;
        let live_tools = if is_baka_memory {
            live_tools.with_direct_only(&["Recall"])
        } else {
            live_tools
        };
        // Keep the admitted tool declarations across Host activations.
        let direct_only: std::collections::BTreeSet<_> =
            live_tools.direct_only().names().into_iter().collect();
        let frozen_by_name: std::collections::BTreeMap<
            &str,
            &maka_agent_facts::tools::ToolDefinition,
        > = frozen
            .definitions
            .iter()
            .map(|definition| (definition.name.as_str(), definition))
            .collect();
        let excluded: Vec<_> = live_tools
            .definitions()
            .filter(|definition| {
                !frozen_by_name
                    .get(definition.name.as_str())
                    .is_some_and(|original| super::driver::same_tool_contract(original, definition))
                    || (direct_only.contains(&definition.name)
                        != frozen.direct_only.contains(&definition.name))
                    || !frozen.matches_service(&definition.name, &self.tool_basis)
                    || frozen.internal_bindings.get(&definition.name)
                        != mcp.bindings.get(&definition.name)
            })
            .map(|definition| definition.name.as_str())
            .collect();
        let catalog = live_tools.excluding(&excluded);
        let always_visible: Vec<_> = [
            baka::SEND_USER,
            baka::DISMISS_CHOICE,
            baka::SLEEP,
            baka::GET_RUNTIME_SNAPSHOT,
            super::image_generation::NAME,
            super::video_view::NAME,
        ]
        .into_iter()
        .chain(discovery::VISIBLE_TOOLS.iter().copied())
        .filter(|name| catalog.contains(name))
        .collect();
        catalog
            .with_always_visible(&always_visible)
            .map_err(|error| RunError::InvalidInput(error.to_string()))
    }

    async fn unavailable_current(
        &self,
        state: maka_agent_state::Store,
        claim: maka_agent_state::DriverClaim,
        session: &str,
        stage: AuthorityStage,
        diagnostic: String,
    ) -> Result<DriverExit, RunError> {
        let engine = Engine::new(state.clone());
        loop {
            self.require_execution(session)
                .await
                .map_err(RunError::InvalidInput)?;
            let result = engine.current_authority_unavailable(
                claim.clone(),
                stage.clone(),
                diagnostic.clone(),
                &self.revision.activation,
                UnixMillis(now().try_into().expect("Unix milliseconds")),
            );
            #[cfg(test)]
            let result = super::queue::e2e_tests::BusyRead::CurrentAuthority.read(
                session,
                result,
                RunError::from,
            );
            match result.await {
                Err(RunError::PublicationUncertain {
                    publication,
                    source,
                }) => {
                    engine.settle_publication(&publication, Err(source)).await?;
                }
                result => return result,
            }
        }
    }

    pub(super) async fn run_with_capabilities(
        self: &Arc<Self>,
        view: RunView,
        claim: maka_agent_state::DriverClaim,
        cancellation: CancellationToken,
    ) -> (Result<DriverExit, RunError>, driver_cleanup::ScopeCleanup) {
        let mut scope_cleanup = driver_cleanup::ScopeCleanup::Confirmed;
        let result: Result<DriverExit, RunError> = async {
            if claim.run() != view.run || claim.purpose() != maka_agent_state::DriverPurpose::Business {
                return Err(RunError::InvalidInput("not the admitted business driver claim".into()));
            }
            self.require_execution_spec(&view.spec)
                .await
                .map_err(|error| RunError::InvalidInput(error.to_string()))?;
            if cancellation.is_cancelled()
                || (!view.stopped && self.mcp_projects.client_closing(&view.spec.session_id))
            {
                return Ok(DriverExit::Retired { run: view.run });
            }
            let current = self.mutable_session(&view.spec.session_id);
            #[cfg(test)]
            let current = super::queue::e2e_tests::BusyRead::DriverSession.read(
                &view.spec.session_id,
                current,
                |_| "agent_store_unavailable".to_owned(),
            );
            let current = match current.await {
                Ok(current) => current,
                Err(error) => {
                    let cleanup = super::cleanup_driver::CleanupStore::acquire(self, &view.spec.session_id).await;
                    let result = self.unavailable_current(cleanup.store(), claim, &view.spec.session_id, AuthorityStage::CurrentSession, error)
                        .await;
                    if let Err(RunError::PublicationUncertain { publication, .. }) = &result {
                        self.retain_pending_cleanup(&view.spec.session_id, cleanup, (**publication).clone()).await;
                    } else {
                        cleanup.finish();
                    }
                    return result;
                }
            };
            let scope = match self
                .current_work_scope(&view.spec.session_id, &current.configuration)
                .await
            {
                Ok(scope) => scope,
                Err(error) => {
                    let cleanup = super::cleanup_driver::CleanupStore::acquire(self, &view.spec.session_id).await;
                    let result = self.unavailable_current(cleanup.store(), claim, &view.spec.session_id, AuthorityStage::WorkspaceScope, error.to_string())
                        .await;
                    if let Err(RunError::PublicationUncertain { publication, .. }) = &result {
                        self.retain_pending_cleanup(&view.spec.session_id, cleanup, (**publication).clone()).await;
                    } else {
                        cleanup.finish();
                    }
                    return result;
                }
            };
            let (lease, effects) = scope.accept(cancellation.clone());
            scope_cleanup = driver_cleanup::ScopeCleanup::Unconfirmed;
            let mut original_driver = None;
            let mut preflight_cells: Option<Arc<driver_cells::RunCells>> = None;
            let mut finish_state = driver_cleanup::ScopeCleanup::Unconfirmed;
            let mut client_mcp = None;
            let mut client_mcp_settlement = None;
            let mut preflight_stage = Some(AuthorityStage::WorkspaceScope);
            let mut publication_store = self.durable.clone();
            // Preserve the physical lease even if data preparation fails before the driver starts.
            // Pin the driver phase once per run so its reconciliation state is not carried
            // inline through the cleanup and queue futures during history replay.
            let result = box_future(|| async {
                let setup = box_future(|| async {
                let access = self.run_access(Arc::new(view.spec.clone()), claim.clone(), &lease).map_err(RunError::InvalidInput)?;
                let _progress = current.configuration.parent_session_id.as_deref().map(|parent| {
                    let run = worker_progress::Run::new(self.progress.group(parent), access.execution().clone());
                    let _ = access.progress.set(Arc::downgrade(&run));
                    run
                });
                let writer = self.store.data_writer_for_work(access.custody().as_ref(), &view.spec.session_id)?;
                let state = self.durable.with_data_writer(writer)?;
                publication_store = state.clone();
                preflight_stage = Some(AuthorityStage::InputCodec);
                let (basis, selection) = self.restored_data(&view).await.map_err(|failure| { preflight_stage = failure.stage; failure.cause })?;
                preflight_stage = Some(AuthorityStage::ToolBindings);
                let catalog = self.run_catalog(access.clone(), basis.mcp_catalog.as_ref().ok_or_else(|| RunError::InvalidInput("current MCP capability is unavailable".into()))?, &selection)?;
                if let (Some(memory), Some(model)) = (&basis.memory, &basis.model) {
                    preflight_stage = None;
                    let tokens = self.tool_catalog.fixed_schema_tokens(model, basis.tool_discovery, catalog.definitions());
                    memory.check_admitted_window(model.input_limit, basis.behavior.as_ref(), tokens).map_err(RunError::InvalidInput)?;
                }
                preflight_stage = Some(AuthorityStage::BackendScope);
                let cleanup = Evidence::default();
                let workers = TaskTracker::new();
                let (preview_sender, preview) = tokio::sync::watch::channel(None);
                let mut original_external_effects = None;
                let work_cancellation = cancellation.child_token();
                let language = basis.model.as_ref().map_or(CodeLanguage::JavaScript, |model| model.code_language);
                let mode = basis.model.as_ref().map(|model| model.tool_mode).unwrap_or_default();
                let uses_maka_tools = basis.model.is_some() || basis.executor.as_ref().is_some_and(|executor| executor.selection.executor == "external");
                let cells_enabled = uses_maka_tools && mode == ToolMode::CodeMode;
                let cells = cells_enabled.then(|| driver_cells::RunCells::new(
                    self.clone(), access.clone(), self.code_executor.clone().with_language(language),
                    cleanup.clone(),
                )).transpose().map_err(RunError::Tool)?;
                let backend = match (&basis.model, &basis.executor) {
                    (Some(accepted), None) => {
                        let source = crate::model::Source::restore(
                            self.configuration.clone(),
                            self.credentials.clone(),
                            accepted.clone(),
                            view.spec.session_id.clone(),
                            self.revision.clone(),
                        )?;
                        let source = if let Some(pricing) = &self.pricing {
                            source.with_pricing(pricing.clone())
                        } else { source };
                        let model = driver_model::DriverModel {
                        memory: basis.memory.clone(),
                        compacted_memory: Default::default(),
                        allow_memory_replay: self.is_baka_memory_session(&view.spec.session_id)
                            && view.spec.memory_admission
                                == maka_agent_facts::memory::MemoryAdmission::Enabled,
                        exclude_memory_tools: !self.is_baka_memory_session(&view.spec.session_id)
                            || view.spec.memory_admission
                                == maka_agent_facts::memory::MemoryAdmission::Excluded,
                        state: state.clone(),
                        history: state.session_history(view.spec.owner.clone(), view.spec.session_id.clone()),
                        log: Arc::new(lease.store()),
                        source: Arc::new(source),
                        executor: self.credentials.executor.clone(),
                        resources: self.services.model_preparation_resources(),
                        execution: access.execution().clone(),
                        cancellation: work_cancellation.clone(),
                        activation_stop: self.stop.clone(),
                        cleanup: cleanup.clone(),
                        workers: workers.clone(),
                        original_cleanup: Default::default(),
                        conversation: Default::default(),
                        replay_cache: Default::default(),
                        handoffs: self.prompt_handoffs.clone(),
                        video_view_enabled: catalog.contains(super::video_view::NAME),
                        include_user_message_ids: catalog.contains(super::baka::SEND_USER),
                        preview: preview_sender,
                        };
                        driver::NativeBackend::Model { model, cells: cells.clone() }
                    }
                    (None, Some(accepted)) => {
                        preflight_cells = cells.clone();
                        if let Some(exit) = self.interrupt_lost_bridge(&state, &claim, &view).await? {
                            return Ok(std::ops::ControlFlow::Break(exit));
                        }
                        let mut backend = match self.executors.restore(accepted) {
                            Ok(backend) => backend,
                            Err(error @ crate::executor::RestoreError::Changed)
                                if accepted.selection.executor == "external" => {
                                preflight_stage = None;
                                if let Some(cells) = cells.as_deref() {
                                    use maka_agent_engine::ports::CellPorts;
                                    let current = state.frontier(view.run).await?;
                                    for cell in current.cells.values() {
                                        if cell.owner.run() != Some(current.run) {
                                            continue;
                                        }
                                        if cell.has_unsettled_effects()
                                            && !(current.stopped && cell.settled_for_cancellation())
                                        {
                                            match cells.observe_original_cell(&current, cell).await {
                                                Ok(_) | Err(RunError::Blocked(_)) => {}
                                                Err(RunError::Tool(
                                                    error @ (maka_agent_facts::tools::ToolError::OutcomeUnknown(_)
                                                    | maka_agent_facts::tools::ToolError::OperationUnknown { .. }),
                                                )) => {
                                                    tracing::warn!(
                                                        run = %current.run,
                                                        cell = %cell.id,
                                                        %error,
                                                        "Original Cell child outcome is unavailable while retiring replaced executor"
                                                    );
                                                }
                                                Err(error) => return Err(error),
                                            }
                                        }
                                    }
                                }
                                if let Some(exit) = Engine::new(state.clone()).retire_replaced_native_executor(&claim, UnixMillis(now() as i64)).await? {
                                    if matches!(&exit, DriverExit::Terminal { .. }) {
                                        self.wake_notify.notify_one();
                                    }
                                    return Ok(std::ops::ControlFlow::Break(exit));
                                }
                                preflight_stage = Some(AuthorityStage::BackendScope);
                                return Err(RunError::InvalidInput(error.to_string()));
                            }
                            Err(error) => return Err(RunError::InvalidInput(error.to_string())),
                        };
                        let effects = driver_external_effects::NativeExternalEffects::new(self.clone(), access.clone(), claim.clone(), cleanup.clone(), workers.clone(), cells.clone())?;
                        original_external_effects = Some(effects.clone());
                        if accepted.selection.executor == "external" {
                            if view.external.as_ref().is_some_and(|task| task.admitted) {
                                access.observation_configuration().await?;
                            } else {
                                let current = access.live_configuration().await?;
                                let tools = super::access::RunAccess::select_live_tools(&catalog, &current, view.spec.tool_discovery);
                                let loaded = maka_tools::availability::LoadedTools::new(state.cells().reader(
                                    view.spec.session_id.clone(), tokio::runtime::Handle::current(),
                                ));
                                backend.bind_host_tools(crate::executor::external::HostTools {
                                    availability: maka_tools::availability::Availability::new(tools, loaded),
                                    code_language: language,
                                    effects: Arc::new(effects),
                                });
                            }
                        }
                        let inputs = driver_executor_inputs::NativeInputs::new(self.clone(), access.clone(), claim.clone()).map_err(|error| RunError::InvalidInput(error.to_string()))?;
                        let instructions: Option<SystemPrompt> = self.run_content(view.run, &view.spec.system_prompt).await?;
                        let is_baka_memory_session = self.is_baka_memory_session(&view.spec.session_id);
                        let isolate_excluded_conversation = self
                            .has_baka_memory_history(&view.spec.session_id)
                            .await
                            .map_err(RunError::Internal)?;
                        let memory_block = if is_baka_memory_session
                            && view.spec.memory_admission
                                == maka_agent_facts::memory::MemoryAdmission::Enabled
                        {
                            basis
                                .memory
                                .as_deref()
                                .and_then(maka_agent_facts::memory::MemoryProjection::active_memories_block)
                        } else {
                            None
                        };
                        let instructions = match (instructions.map(|prompt| prompt.text), memory_block) {
                            (Some(base), Some(mem)) if !base.trim().is_empty() => Some(format!("{base}\n\n{mem}")),
                            (_, Some(mem)) => Some(mem),
                            (Some(base), None) => Some(base),
                            (None, None) => None,
                        };
                        let state_root = self.store.owned_root()?.canonical_path().to_path_buf();
                        let include_user_message_ids = catalog.contains(super::baka::SEND_USER);
                        driver::NativeBackend::Executor(Arc::new(driver_executor::DriverExecutor { state: state.clone(), backend, access: access.clone(), inputs: Arc::new(inputs), instructions, isolate_excluded_conversation, include_user_message_ids, cancellation: work_cancellation.clone(), root_observation: cancellation.child_token(), cleanup: cleanup.clone(), workers: workers.clone(), retained: Arc::default(), state_root, prepared_private: Default::default(), candidate_capture: Default::default(), publication: Default::default() }))
                    }
                    _ => return Err(RunError::InvalidInput("Run has no unique current backend".into())),
                };
                let driver = Arc::new(driver::NativeDriver::new(
                    self.clone(),
                    state.clone(),
                    access.clone(),
                    catalog,
                    basis.mcp_catalog.as_ref().ok_or_else(|| RunError::InvalidInput("current MCP capability is unavailable".into()))?.clone(),
                    backend,
                    work_cancellation,
                    cleanup.clone(),
                    workers,
                ));
                original_driver = Some(driver.clone());
                preflight_cells = None;
                if let Some(effects) = original_external_effects { driver.attach_external_effects(effects)?; }
                let mut runs = self.runs.state().await;
                runs.controls.insert(
                    view.spec.session_id.clone(),
                    Control {
                        compacting: false,
                        preview,
                        execution: access.execution().clone(),
                        access: Arc::downgrade(&access),
                        basis: Arc::new(basis),
                        cancellation: cancellation.clone(),
                    },
                );
                runs.preparing.remove(&view.spec.session_id);
                drop(runs);
                if let Some(title) = view
                    .external
                    .as_ref()
                    .and_then(|task| task.session_title.as_deref())
                {
                    self.apply_executor_title(
                        &access.execution().session_id,
                        title,
                        access.custody().as_ref(),
                        &cancellation,
                    )
                    .await;
                } else {
                    self.title_after_message(access.execution().clone(), access.custody().clone());
                }
                preflight_stage = None;
                Ok::<_, RunError>(std::ops::ControlFlow::Continue((state, driver, _progress)))
                })
                .await?;
                let (state, driver, _progress) = match setup {
                    std::ops::ControlFlow::Break(exit) => return Ok(exit),
                    std::ops::ControlFlow::Continue(ready) => ready,
                };
                let engine = Engine::new(state.clone());
                let mut changes = state.subscribe()?;
                let mut model_changes = match &driver.backend {
                    driver::NativeBackend::Model { model, .. } => Some(model.original_cleanup.changes()),
                    _ => None,
                };
                let mut cell_changes = driver.run_cells().map(|cells| cells.physical_changes());
                let mut observed_revision = view.revision;
                let driven = loop {
                    changes.borrow_and_update();
                    if let Some(changes) = model_changes.as_mut() { changes.borrow_and_update(); }
                    if let Some((javascript, python, coordinator)) = cell_changes.as_mut() {
                        javascript.borrow_and_update();
                        python.borrow_and_update();
                        coordinator.borrow_and_update();
                    }
                    let cells_live_before = driver.run_cells().is_some_and(|cells| !cells.coordinator.is_idle());
                    if let driver::NativeBackend::Model { model, .. } = &driver.backend
                        && let Err(error) = model.original_cleanup.reconcile_pending().await {
                            tracing::error!(run = %view.run, %error, "Original model cleanup publication remains unresolved");
                        }
                    let driven = box_future(|| engine.drive(claim.clone(), driver.clone(), cancellation.clone())).await;
                    match driven {
                        Err(RunError::PublicationUncertain { publication, source }) => {
                            if driver.holds_pending_publication(&publication).await {
                                break Err(RunError::PublicationUncertain { publication, source });
                            }
                            match engine.settle_pending(&publication).await {
                                Ok(_) => {}
                                Err(RunError::PublicationUncertain { source, .. }) => {
                                    break Err(RunError::PublicationUncertain {
                                        publication,
                                        source,
                                    });
                                }
                                Err(RunError::Store(source))
                                    if matches!(
                                        source.underlying(),
                                        maka_event_log::StoreError::EventConflict
                                            | maka_event_log::StoreError::InvalidTransition(_)
                                    ) =>
                                {
                                    break Err(RunError::Store(source));
                                }
                                Err(RunError::Store(source)) => {
                                    break Err(RunError::PublicationUncertain {
                                        publication,
                                        source,
                                    });
                                }
                                Err(error) => break Err(error),
                            }
                        }
                        Ok(exit @ (DriverExit::Waiting { due_at, .. } | DriverExit::Blocked { due_at, .. })) => {
                            let resources_live = driver.has_live_resources();
                            let cells_live = driver.run_cells().is_some_and(|cells| !cells.coordinator.is_idle());
                            let pending_cell = {
                                let current = state.frontier(view.run).await?;
                                if current.blockers.values().any(|blocker| blocker.decision.is_none() && blocker.resolved_by.is_none()) {
                                    break Ok(exit);
                                }
                                if current.revision != observed_revision {
                                    observed_revision = current.revision;
                                    continue;
                                }
                                current.cells.values().any(|cell| matches!(cell.status, maka_agent_facts::cells::CellStatus::Running))
                            };
                            // The level can become idle before its physical notice is sent.
                            // Let the same driver observe that final transition once.
                            if pending_cell && cells_live_before && !cells_live {
                                continue;
                            }
                            if !resources_live && !cells_live {
                                break Ok(exit);
                            }
                            let deadline = async {
                                match due_at {
                                    Some(at) => tokio::time::sleep(Duration::from_millis(at.0.saturating_sub(now() as i64).max(0) as u64)).await,
                                    None => std::future::pending::<()>().await,
                                }
                            };
                            tokio::select! {
                                biased;
                                _ = cancellation.cancelled() => {},
                                _ = async {
                                    match model_changes.as_mut() {
                                        Some(changes) => { let _ = changes.changed().await; }
                                        None => std::future::pending::<()>().await,
                                    }
                                } => {},
                                _ = async {
                                    match cell_changes.as_mut() {
                                        Some((javascript, python, coordinator)) => {
                                            tokio::select! {
                                                _ = javascript.changed() => {},
                                                _ = python.changed() => {},
                                                _ = coordinator.changed() => {},
                                            }
                                        }
                                        None => std::future::pending::<()>().await,
                                    }
                                } => {},
                                changed = changes.changed() => if changed.is_err() { break Ok(exit); },
                                _ = deadline => {},
                            }
                        }
                        result => break result,
                    }
                };
                claim.deactivate();
                // Before the next queued Run of this session can start.
                if matches!(&driven, Ok(DriverExit::Terminal { .. }))
                    && let driver::NativeBackend::Model { model, .. } = &driver.backend
                {
                    model.hand_off_prompt_prefix();
                }
                {
                    let mut runs = self.runs.state().await;
                    if runs
                        .controls
                        .get(&view.spec.session_id)
                        .is_some_and(|control| control.execution.run_id == view.run)
                        && let Some(control) = runs.controls.remove(&view.spec.session_id)
                    {
                        client_mcp = control.basis.client_mcp;
                        client_mcp_settlement = client_mcp.map(|_| effects.settlement_observer());
                        runs.finishing.insert(
                            view.spec.session_id.clone(),
                            FinishingRun {
                                run: view.run,
                                client_mcp,
                                settlement: client_mcp_settlement.clone(),
                            },
                        );
                    }
                }
                let terminal_exit = matches!(&driven, Ok(DriverExit::Terminal { .. }));
                let cleaned = driver.finish(terminal_exit).await;
                finish_state = match &cleaned {
                    Ok(driver::Finish::Confirmed) => driver_cleanup::ScopeCleanup::Confirmed,
                    Ok(driver::Finish::Pending) => driver_cleanup::ScopeCleanup::Pending,
                    Err(_) => driver_cleanup::ScopeCleanup::Unconfirmed,
                };
                if let Err(error) = &cleaned {
                    tracing::error!(
                        run = %view.run,
                        session = %view.spec.session_id,
                        driven = ?driven,
                        cleanup_error = %error,
                        "Original driver finish left cleanup unconfirmed"
                    );
                }
                // Preserve any original driver failure alongside its cleanup state;
                // unconfirmed cleanup is still enforced below via `finish_state`.
                match driven {
                    Ok(exit) => {
                        cleaned?;
                        Ok(exit)
                    }
                    Err(error) => Err(error),
                }
            })
            .await;
            let result = match (result, preflight_stage) {
                (Err(error @ RunError::PublicationUncertain { .. }), _) => Err(error),
                (Err(error), Some(stage)) if !error.is_cleanup_unconfirmed() => {
                    self.unavailable_current(publication_store.clone(), claim, &view.spec.session_id, stage, error.to_string())
                        .await
                }
                (result, _) => result,
            };
            // Constructors before NativeDriver only assemble ports; preflight Cell
            // observation must still prove its own VM/reader cleanup before releasing the Scope.
            // A pending canonical batch still owns its original payload independently of that proof.
            if original_driver.is_none() && !matches!(&result, Err(RunError::PublicationUncertain { .. })) {
                finish_state = match &preflight_cells {
                    Some(cells) => {
                        cells.coordinator.cancel();
                        cells.join_original_workers().await;
                        match cells.original_cleanup_confirmed().await {
                            Ok(true) if !cells.has_original_workers() => {
                                preflight_cells = None;
                                driver_cleanup::ScopeCleanup::Confirmed
                            }
                            Ok(_) => driver_cleanup::ScopeCleanup::Unconfirmed,
                            Err(error) => {
                                tracing::error!(
                                    run = %view.run,
                                    session = %view.spec.session_id,
                                    cleanup_error = %error,
                                    "Preflight Cell cleanup remained unconfirmed"
                                );
                                driver_cleanup::ScopeCleanup::Unconfirmed
                            }
                        }
                    }
                    None => driver_cleanup::ScopeCleanup::Confirmed,
                };
            }
            let held_by_driver = match &result {
                Err(RunError::PublicationUncertain { publication, .. }) => {
                    match original_driver.as_ref() {
                        Some(driver) => driver.holds_pending_publication(publication).await,
                        None => false,
                    }
                }
                _ => false,
            };
            let pending = match &result {
                Err(RunError::PublicationUncertain { publication, .. }) if !held_by_driver => {
                    Some(publication.clone())
                }
                _ => None,
            };
            if finish_state != driver_cleanup::ScopeCleanup::Confirmed || pending.is_some() {
                let pending_teardown = finish_state == driver_cleanup::ScopeCleanup::Pending
                    && pending.is_none()
                    && match effects.seal() {
                        Ok(_) => true,
                        Err(error) => {
                            tracing::error!(
                                run = %view.run,
                                session = %view.spec.session_id,
                                %error,
                                "Original executor work effects failed before pending teardown"
                            );
                            false
                        }
                    };
                if !pending_teardown {
                    let _historical_failure = effects.seal();
                }
                self.retain_scope(
                    view.spec.session_id.clone(),
                    lease,
                    driver_cleanup::OriginalScope::Driver {
                        driver: original_driver,
                        cells: preflight_cells,
                        effects,
                        state: publication_store,
                        pending: std::sync::Mutex::new(pending),
                    },
                    pending_teardown,
                    client_mcp,
                    client_mcp_settlement,
                )
                .await;
                if pending_teardown {
                    scope_cleanup = driver_cleanup::ScopeCleanup::Pending;
                    return result;
                }
                return result.and(Err(RunError::CleanupUnconfirmed));
            }
            if let Err(error) = effects.settle().await {
                self.retain_original_scope(view.spec.session_id.clone(), lease, driver_cleanup::OriginalScope::Driver { driver: original_driver, cells: preflight_cells, effects, state: publication_store, pending: std::sync::Mutex::new(None) }).await;
                return result.and(Err(RunError::Store(error)));
            }
            drop(original_driver);
            if let Err(error) = self.mcp_projects.prune().await {
                tracing::warn!(error = %error, "MCP snapshot prune failed after Run cleanup");
            }
            lease.finish();
            scope_cleanup = driver_cleanup::ScopeCleanup::Confirmed;
            result
        }.await;
        (result, scope_cleanup)
    }
}
