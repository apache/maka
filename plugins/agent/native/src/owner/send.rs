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
use crate::executor::ActiveDelivery;
use maka_agent_facts::durable::{BackendSpec, UnixMillis};
use maka_agent_state::queue::{
    Followup, Placement as QueuePlacement, PreparedEnqueue, QueueCommand, QueueEdit,
};
use maka_event_log::{
    StoreError,
    root_store::completions::RegisterCompletion,
    writeback::{Prepared, Statement},
};

/// An inert Root statement and its exact reply. Host commits both together.
pub(crate) enum NativeMutation<T> {
    Returned(T),
    Commit {
        value: T,
        change: maka_event_log::root_store::DataChange,
    },
    Computed {
        change: maka_event_log::root_store::DataChange,
    },
}
impl<T> NativeMutation<T> {
    pub(crate) fn map_fixed<U>(self, f: impl FnOnce(T) -> U) -> Result<NativeMutation<U>, String> {
        match self {
            Self::Returned(value) => Ok(NativeMutation::Returned(f(value))),
            Self::Commit { value, change } => Ok(NativeMutation::Commit {
                value: f(value),
                change,
            }),
            Self::Computed { .. } => Err("agent_computed_mutation_requires_typed_statement".into()),
        }
    }
}
impl<T: serde::Serialize> NativeMutation<T> {
    pub(crate) fn complete(
        self,
        context: &maka_host_runtime::application::Context,
    ) -> Result<maka_host_runtime::application::HandlerValue, String> {
        match self {
            Self::Returned(value) => Ok(maka_host_runtime::application::HandlerValue::Json(
                serde_json::to_value(value).map_err(|e| e.to_string())?,
            )),
            Self::Commit { value, change } => context.complete_change(
                serde_json::to_value(value).map_err(|e| e.to_string())?,
                change,
            ),
            Self::Computed { change } => context.complete_result(change),
        }
    }
}
pub(super) enum PreparedSend {
    Returned(SendResult),
    Ready {
        value: QueuedSend,
        statement: Box<PreparedAgentSend>,
    },
}

#[derive(Clone)]
pub(super) struct QueuedSend {
    pub session_id: String,
    pub message_id: String,
    pub completion: Option<CompletionRegistration>,
}

impl QueuedSend {
    pub(super) fn receipt(self, revision: u64) -> SendResult {
        SendResult::Queued {
            session_id: self.session_id,
            message_id: self.message_id,
            completion: self.completion,
            revision,
        }
    }
}

pub(super) struct PreparedAgentSend {
    pub independent_append: bool,
    pub queue: PreparedEnqueue,
    pub completion: Option<RegisterCompletion>,
    pub order: Option<Arc<runs::Ordered>>,
}

impl PreparedAgentSend {
    fn validate_workspace(&self, connection: &rusqlite::Connection) -> Result<(), StoreError> {
        let QueueEdit::Enqueue { request, .. } = &self.queue.command.edit else {
            return Ok(());
        };
        // A send can be prepared before the rebind and settle after it.
        let current =
            maka_event_log::workspace_bindings::permission_basis(connection, &self.queue.session)?;
        if current.as_ref() != Some(&request.spec.permission_basis) {
            return Err(StoreError::InvalidTransition(
                "agent_session_workspace_changed".into(),
            ));
        }
        Ok(())
    }

    pub(super) fn execute_with_current_revision(
        &self,
        connection: &rusqlite::Connection,
    ) -> Result<Prepared<maka_agent_state::queue::QueueCommit>, StoreError> {
        self.validate_workspace(connection)?;
        let mut queued = self.queue.execute_with_current_revision(connection)?;
        if let Some(completion) = &self.completion {
            let registered = completion.execute(connection)?;
            queued.changed |= registered.changed;
            queued.notification = queued.notification.combine(registered.notification);
        }
        Ok(queued)
    }

    pub(super) fn execute_for_room(
        &self,
        connection: &rusqlite::Connection,
    ) -> Result<Prepared<maka_agent_state::queue::QueueCommit>, StoreError> {
        self.validate_workspace(connection)?;
        let mut queued = self.queue.execute_for_room(connection)?;
        if let Some(completion) = &self.completion {
            let registered = completion.execute(connection)?;
            queued.changed |= registered.changed;
            queued.notification = queued.notification.combine(registered.notification);
        }
        Ok(queued)
    }
}

impl Statement for PreparedAgentSend {
    type Value = maka_agent_state::queue::QueueCommit;
    type Output = maka_agent_state::queue::QueueCommit;

    fn allows_optimistic_batch(&self) -> bool {
        self.queue.allows_optimistic_batch()
            && self
                .completion
                .as_ref()
                .is_none_or(Statement::allows_optimistic_batch)
    }

    fn retain(&self) -> Vec<Arc<dyn std::marker::Send + Sync>> {
        let mut retained = self.queue.retain();
        if let Some(order) = &self.order {
            retained.push(order.clone());
        }
        retained
    }

    fn execute(
        &self,
        connection: &rusqlite::Connection,
    ) -> Result<Prepared<Self::Value>, StoreError> {
        if self.independent_append {
            return self.execute_with_current_revision(connection);
        }
        self.validate_workspace(connection)?;
        let mut queued = self.queue.execute(connection)?;
        if let Some(completion) = &self.completion {
            let registered = completion.execute(connection)?;
            queued.changed |= registered.changed;
            queued.notification = queued.notification.combine(registered.notification);
        }
        Ok(queued)
    }

    fn committed(value: Self::Value) -> Self::Output {
        value
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        PreparedEnqueue::isolated_rejection(error)
    }
}

#[derive(Debug)]
pub(super) enum CaptureError {
    ModelUnavailable,
    AuthenticationRequired,
    WorkspaceUnavailable,
    RouteChanged,
    Other(String),
}
impl From<String> for CaptureError {
    fn from(error: String) -> Self {
        match error.as_str() {
            "agent_workspace_unavailable" => Self::WorkspaceUnavailable,
            _ => Self::Other(error),
        }
    }
}
impl From<&str> for CaptureError {
    fn from(error: &str) -> Self {
        Self::from(error.to_owned())
    }
}
impl From<CaptureError> for String {
    fn from(error: CaptureError) -> Self {
        match error {
            CaptureError::ModelUnavailable => "agent_model_unavailable".into(),
            CaptureError::AuthenticationRequired => "agent_authentication_required".into(),
            CaptureError::WorkspaceUnavailable => "agent_workspace_unavailable".into(),
            CaptureError::RouteChanged => "notification_route_changed".into(),
            CaptureError::Other(error) => error,
        }
    }
}

pub(super) fn finish_capture(
    capture: Result<CapturedRun, CaptureError>,
    cleanup: Result<(), String>,
) -> Result<CapturedRun, CaptureError> {
    match cleanup {
        Ok(()) => capture,
        Err(cleanup) => Err(CaptureError::Other(format!(
            "{}; background preparation cleanup: {cleanup}",
            capture.err().map(String::from).unwrap_or_default()
        ))),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PinCapture {
    Excluded,
    Queued,
    NewRun,
    Continuation,
}

impl Owner {
    pub(super) async fn capture_current_run(
        &self,
        id: &str,
        selection: Option<BackendPreference>,
        fingerprint: String,
        pins: PinCapture,
        parent: &maka_capabilities::call::Scope,
    ) -> Result<CapturedRun, CaptureError> {
        self.require_execution(id).await?;
        if parent.cancellation.is_cancelled() || self.stop.is_cancelled() {
            return Err("agent_closed".into());
        }
        let (snapshot, master_epoch) = self
            .configuration
            .runtime_policy_with_memory_epoch()
            .await
            .map_err(|_| "agent_preferences_unavailable")?;
        let (room, automatic_grant) = if matches!(pins, PinCapture::NewRun | PinCapture::Queued)
            && snapshot.policy.memory.enabled
            && self.store.checkpoint_execution().is_none()
        {
            self.store
                .data_writer()
                .map_err(|e| e.to_string())?
                .query(maka_agent_state::memory::automatic::SendState {
                    owner: self.run_owner(),
                    session: id.to_owned(),
                })
                .await
                .map_err(|e| e.to_string())?
        } else {
            (
                self.rooms()?.exists(id).await.map_err(|e| e.to_string())?,
                None,
            )
        };
        if room {
            return Err("agent_room_has_no_backend".into());
        }
        if self.settings.bot {
            self.bot.load().await.map_err(|error| error.to_string())?;
        }
        let session = self.mutable_session(id).await?;
        if session.archived {
            return Err("agent_session_configuration_changed".into());
        }
        workspace::validate(
            &self.workspace_roots,
            &session.configuration.workspace,
            &self.managed_worktrees,
        )
        .await?;
        let mut selection = selection.or_else(|| session.configuration.backend.clone());
        if session
            .configuration
            .applied_role
            .as_ref()
            .and_then(|r| r.backend.as_ref())
            .is_none()
        {
            selection = self.use_bot_model(parent, selection).await?;
        }
        let selection = selection.ok_or(CaptureError::ModelUnavailable)?;
        let (model, executor) = match selection {
            BackendPreference::Model {
                connection_id,
                model_id,
                service_tier,
                thinking_level,
            } => {
                let source = crate::model::Source::select(
                    self.configuration.clone(),
                    self.catalog.clone(),
                    self.credentials.clone(),
                    ModelSelection {
                        connection_id,
                        model_id,
                        service_tier,
                    },
                    thinking_level,
                    id.to_owned(),
                    self.revision.clone(),
                )
                .await
                .map_err(|error| match error {
                    RunError::ModelUnavailable => CaptureError::ModelUnavailable,
                    RunError::AuthenticationRequired => CaptureError::AuthenticationRequired,
                    error => CaptureError::Other(public_error(error)),
                })?;
                (Some(source.accepted), None)
            }
            BackendPreference::Executor { selection } => {
                if self.store.checkpoint_execution().is_some() {
                    return Err("execution_grant_requires_native_model_backend".into());
                }
                let backend = self.executors.select(selection)?;
                (None, Some(backend.accepted))
            }
        };
        let external = executor.is_some();
        let host_bridge = executor
            .as_ref()
            .is_some_and(|executor| executor.selection.executor == "external");
        let language = self.resolve_language(&snapshot);
        let mut mcp_configuration = session.configuration.clone();
        let running_external_cli = executor
            .as_ref()
            .is_some_and(|executor| is_external_selection(&executor.selection));
        if !running_external_cli
            && let Some(native_access) = mcp_configuration.native_access_before_external
        {
            mcp_configuration.permissions.access = native_access;
        }
        let mcp_floor = self
            .capture_sandbox(&mcp_configuration, parent.sandbox_floor())
            .await?;
        let read_only_discovery =
            self.scheduler.investigation_profile(id) == Some(DiscoveryWorkerTools::ReadOnly);
        let selected_catalog = if read_only_discovery || (external && !host_bridge) {
            self.mcp_projects.base.clone()
        } else {
            match self
                .mcp_projects
                .prepare(&session.configuration.workspace, &mcp_floor)
                .await?
            {
                crate::mcp::Prepared::Ready(catalog) => catalog,
                crate::mcp::Prepared::Startup(proposal) => {
                    self.mcp_projects.start(*proposal, &mcp_floor).await?
                }
            }
        };
        let selected_catalog = if read_only_discovery {
            selected_catalog
        } else {
            self.mcp_projects.with_client(id, selected_catalog)?
        };
        if external && !host_bridge && selected_catalog.revision.is_some() {
            return Err("agent_executor_cannot_use_session_mcp".into());
        }
        let allowed_tools = self.admitted_tools(id, &session.configuration.tools);
        let advertise_roles = allowed_tools
            .as_deref()
            .is_none_or(|names| names.iter().any(|name| name == "SessionCreate"));
        let is_bot = self.settings.bot && self.bot.is(id);
        let behavior = self.bot_behavior(
            id,
            self.capture_behavior(
                (!host_bridge).then_some(&session.configuration.workspace),
                Some(&session.configuration.workspace),
                &snapshot,
                language,
                session.configuration.applied_role.as_ref(),
                (!is_bot)
                    .then_some(session.configuration.system_prompt.as_deref())
                    .flatten(),
                advertise_roles,
            )
            .await?,
            &snapshot,
            language,
            allowed_tools.as_deref(),
        );
        let user_run = !external
            && !matches!(pins, PinCapture::Excluded)
            && matches!(
                parent.identity,
                maka_capabilities::call::Identity::Native
                    | maka_capabilities::call::Identity::Remote { .. }
            );
        let memory_admission =
            self.memory_admission(id, &session.configuration, user_run, &snapshot);
        let pinned = if matches!(pins, PinCapture::NewRun | PinCapture::Continuation)
            && memory_admission == maka_agent_facts::memory::MemoryAdmission::Enabled
        {
            Some(
                self.pin_capture(id, &session.configuration, snapshot.revision)
                    .await?,
            )
        } else {
            None
        };
        let automatic_memory_epoch = if automatic_grant.is_some()
            && matches!(
                memory_admission,
                maka_agent_facts::memory::MemoryAdmission::Enabled
                    | maka_agent_facts::memory::MemoryAdmission::Disabled
            ) {
            match self
                .capture_automatic_memory_epoch(
                    id,
                    &session.configuration,
                    automatic_grant,
                    master_epoch,
                    pinned
                        .as_ref()
                        .map(|capture| capture.scopes.project.location.as_str()),
                )
                .await
            {
                Ok(epoch) => epoch,
                Err(error) => {
                    tracing::warn!(session=id, %error, "Automatic memory capture unavailable");
                    None
                }
            }
        } else {
            None
        };
        let memory = match pinned {
            Some(capture) => self
                .store
                .data_writer()
                .map_err(|e| e.to_string())?
                .query(capture)
                .await
                .map_err(|e| e.to_string())?
                .map(Arc::new),
            None => None,
        };
        let basis = CapturedRun {
            automatic_memory_epoch,
            memory_admission,
            memory,
            mcp_revision: selected_catalog.revision.clone(),
            client_mcp: selected_catalog.client_mcp,
            mcp_catalog: Some(selected_catalog.clone()),
            language,
            compaction_prompt: Some(self.effective_compaction_prompt(
                session.configuration.compaction_prompt.as_deref(),
                &snapshot,
                language,
            )),
            collaboration_mode: session.configuration.collaboration_mode,
            background_kind: BackgroundKind::Interactive,
            tool_discovery: (!external || host_bridge)
                && !read_only_discovery
                && self.settings.tool_discovery,
            allowed_tools,
            background: None,
            background_sandbox_ceiling: None,
            internal_bindings: if external && !host_bridge {
                Arc::default()
            } else {
                selected_catalog.bindings.clone()
            },
            behavior,
            model,
            executor,
            workspace: session.configuration.workspace.clone(),
            binding: session.configuration.binding,
            fingerprint,
        };
        Ok(basis)
    }

    pub async fn send(
        self: &Arc<Self>,
        input: Send,
        operation: &maka_plugin_core::operation::RecoveryRef,
        parent: &maka_capabilities::call::Scope,
    ) -> Result<NativeMutation<SendResult>, String> {
        if input.quotes.len() > 16 || input.quotes.iter().any(|q| q.text.trim().is_empty()) {
            return Err("agent_message_invalid".into());
        }
        let mut input = input;
        input.stage_context = input
            .stage_context
            .and_then(maka_agent_facts::input::StageContextRef::normalize);
        if self
            .rooms()?
            .exists(&input.session_id)
            .await
            .map_err(|error| error.to_string())?
        {
            return self.send_room(input, operation, parent).await;
        }
        if !input.mentions.is_empty() || input.reply_to.is_some() {
            return Err("agent_room_message_required".into());
        }
        let key = self.send_key(operation, &input.session_id);
        match self
            .prepare_user_send(input, &key, operation, parent)
            .await?
        {
            PreparedSend::Returned(value) => Ok(NativeMutation::Returned(value)),
            PreparedSend::Ready { value, statement } => {
                let revision = statement
                    .queue
                    .command
                    .expected_revision
                    .checked_add(1)
                    .ok_or("agent_queue_revision_exhausted")?;
                Ok(NativeMutation::Commit {
                    value: value.receipt(revision),
                    change: self.message_writer(parent)?.prepare(*statement),
                })
            }
        }
    }

    pub(super) async fn prepare_user_send(
        self: &Arc<Self>,
        mut input: Send,
        key: &str,
        operation: &maka_plugin_core::operation::RecoveryRef,
        parent: &maka_capabilities::call::Scope,
    ) -> Result<PreparedSend, String> {
        let mut message: MessageInput = std::mem::take(&mut input.message).into();
        message.quotes = (!input.quotes.is_empty()).then(|| std::mem::take(&mut input.quotes));
        message.stage_context = input.stage_context.take();
        message.attachments = self
            .attachment_refs(
                &input.session_id,
                std::mem::take(&mut input.attachments),
                parent,
            )
            .await?;
        let origin = match parent.identity.agent() {
            Some(execution) => Some(MessageOrigin::Session {
                execution: execution.clone(),
                hop_count: self.caller_room_hop(execution, None).await?,
            }),
            None => None,
        };
        self.prepare_agent_send(input, message, origin, key, operation, parent)
            .await
    }

    pub(super) fn send_key(
        &self,
        operation: &maka_plugin_core::operation::RecoveryRef,
        target: &str,
    ) -> String {
        maka_operation_id::agent_send_key(&self.operation_id(operation), target)
    }

    pub(super) async fn prepare_agent_send(
        self: &Arc<Self>,
        input: Send,
        unprepared: MessageInput,
        origin: Option<MessageOrigin>,
        key: &str,
        operation: &maka_plugin_core::operation::RecoveryRef,
        parent: &maka_capabilities::call::Scope,
    ) -> Result<PreparedSend, String> {
        self.require_execution(&input.session_id).await?;
        if !self.may_control(parent, &input.session_id).await? {
            return Ok(PreparedSend::Returned(SendResult::NotYourWorker {
                session_id: input.session_id,
            }));
        }
        let completion_request = self
            .completion_request(parent, &input.session_id, input.on_complete)
            .await?;
        let Send {
            session_id: id,
            message: _,
            quotes: _,
            stage_context: _,
            backend,
            attachments: _,
            delivery,
            expected_run_id,
            on_complete: _,
            mentions: _,
            reply_to: _,
        } = input;
        let delivery = delivery.unwrap_or(SendDelivery::Steer);
        if !unprepared.has_content() {
            return Err("agent_message_invalid".into());
        }
        struct PreflightState {
            basis: CapturedRun,
            active_run: Option<maka_agent_facts::durable::RunId>,
            handoff_interrupted: Option<maka_agent_facts::durable::RunId>,
            active_delivery: ActiveDelivery,
            pins: PinCapture,
            session_revision: u64,
            policy_epoch: (u64, u64),
            catalog_revision: u64,
            skill_tools: Vec<String>,
            catalog_digest: Option<String>,
            message: MessageInput,
            required_tools: std::collections::BTreeSet<String>,
        }
        let mut preflight: Option<PreflightState> = None;
        if let Some(decisions_policy) = self.decisions_enabled_and_ready(parent).await {
            if self.stop.is_cancelled() {
                return Err("agent_closed".into());
            }
            let probe_latest = self.latest_session_run(&id).await?;
            let probe_handoff = match (&probe_latest, delivery) {
                (Some(view), SendDelivery::Steer) => self
                    .durable
                    .queue()
                    .interrupt_handoff(view)
                    .await
                    .map_err(|error| error.to_string())?,
                _ => None,
            };
            if let Some(expected) = expected_run_id
                && probe_handoff.is_none_or(|h| h.interrupted() != expected)
            {
                let view = self
                    .session_run(&id, expected)
                    .await?
                    .ok_or("agent_execution_unavailable")?;
                if view.stopped || view.terminal.is_some() {
                    return Ok(PreparedSend::Returned(SendResult::Rejected {
                        session_id: id,
                        reason: SendRejection::TurnStopped,
                        skills: None,
                    }));
                }
            }
            if probe_latest
                .as_ref()
                .is_some_and(|view| view.blocks_followup())
            {
                return Ok(PreparedSend::Returned(SendResult::Rejected {
                    session_id: id,
                    reason: SendRejection::OriginalOperationUnsettled,
                    skills: None,
                }));
            }
            let probe_active = if probe_handoff.is_some() {
                probe_latest
            } else if probe_latest.as_ref().is_some_and(|view| view.stopped) {
                None
            } else {
                probe_latest.filter(|view| view.terminal.is_none())
            };
            let probe_active_delivery = match (&probe_active, delivery, &probe_handoff) {
                (Some(view), SendDelivery::Steer, None) => self.active_delivery(view).await?,
                _ => ActiveDelivery::Queue,
            };
            let mut probe_backend = backend.clone();
            if let Some(view) = &probe_active
                && (probe_handoff.is_some()
                    || matches!(probe_active_delivery, ActiveDelivery::InterruptResume))
                && let BackendSpec::Executor { selection, .. } = &view.spec.backend
            {
                probe_backend.get_or_insert_with(|| BackendPreference::Executor {
                    selection: selection.clone(),
                });
            }
            let probe_pins = if origin.is_some() {
                PinCapture::Excluded
            } else if probe_active.is_some() {
                PinCapture::Queued
            } else {
                PinCapture::NewRun
            };
            let probe_session_revision = self.mutable_session(&id).await?.revision;
            let (probe_policy_snap, probe_memory_epoch) = self
                .configuration
                .runtime_policy_with_memory_epoch()
                .await
                .map_err(|_| "agent_preferences_unavailable")?;
            let probe_catalog_revision = self
                .configuration
                .catalog()
                .await
                .map_err(|_| "agent_preferences_unavailable")?
                .revision;
            let probe_basis = match self
                .capture_current_run(
                    &id,
                    probe_backend,
                    operation.fingerprint.clone(),
                    probe_pins,
                    parent,
                )
                .await
            {
                Ok(basis) => basis,
                Err(
                    error @ (CaptureError::ModelUnavailable | CaptureError::WorkspaceUnavailable),
                ) => {
                    return Ok(PreparedSend::Returned(SendResult::Rejected {
                        session_id: id,
                        reason: match error {
                            CaptureError::WorkspaceUnavailable => {
                                SendRejection::WorkspaceUnavailable
                            }
                            _ => SendRejection::ModelUnavailable,
                        },
                        skills: None,
                    }));
                }
                Err(error) => return Err(error.into()),
            };
            let probe_steering =
                probe_active.is_some() && matches!(probe_active_delivery, ActiveDelivery::Steer);
            if !probe_steering {
                self.check_pinned_model(&id, &probe_basis)?;
            }
            if let Some(model) = &probe_basis.model {
                let selected = self
                    .selected_tools(&id, &probe_basis, model.editing_tools)
                    .ok();
                let skill_tools = selected
                    .as_ref()
                    .map(crate::tools::Declarations::names)
                    .unwrap_or_default();
                let catalog_digest = selected.as_ref().map(|s| s.as_catalog().digest());
                match self
                    .prepare_skills(
                        unprepared.clone(),
                        probe_basis.language,
                        Some(probe_basis.workspace.clone()),
                        parent,
                        skill_tools.clone(),
                        decisions_policy.recommend_skills,
                    )
                    .await?
                {
                    skills::Input::Ready {
                        mut message,
                        required_tools,
                        available_skills,
                    } => {
                        let catalog = selected
                            .as_ref()
                            .map(crate::tools::Declarations::as_catalog);
                        let nested = catalog.map(maka_tools::ToolCatalog::nested);
                        let deferred_tools = match (catalog, nested.as_ref()) {
                            (Some(catalog), Some(nested)) if probe_basis.tool_discovery => nested
                                .definitions()
                                .filter(|def| !catalog.visible_before_search(&def.name))
                                .collect(),
                            _ => Vec::new(),
                        };
                        self.prepare_turn_recommendations(
                            decisions_policy,
                            decisions::RecommendationContext {
                                tool_mode: model.tool_mode,
                                code_language: model.code_language,
                                tool_discovery: probe_basis.tool_discovery,
                                deferred_tools,
                                available_skills: available_skills.as_ref(),
                            },
                            &mut message,
                            parent,
                        )
                        .await;
                        preflight = Some(PreflightState {
                            active_run: probe_active.as_ref().map(|v| v.run),
                            handoff_interrupted: probe_handoff.as_ref().map(|h| h.interrupted()),
                            active_delivery: probe_active_delivery,
                            pins: probe_pins,
                            session_revision: probe_session_revision,
                            policy_epoch: (probe_policy_snap.revision, probe_memory_epoch),
                            catalog_revision: probe_catalog_revision,
                            basis: probe_basis,
                            skill_tools,
                            catalog_digest,
                            message: *message,
                            required_tools,
                        });
                    }
                    skills::Input::Rejected { reason, skills } => {
                        return Ok(PreparedSend::Returned(SendResult::Rejected {
                            session_id: id,
                            reason,
                            skills,
                        }));
                    }
                }
            }
        }
        let admission = self.runs.session(&id).await;
        if admission.state().await.closing || self.stop.is_cancelled() {
            return Err("agent_closed".into());
        }
        let latest = self.latest_session_run(&id).await?;
        let handoff = match (&latest, delivery) {
            (Some(view), SendDelivery::Steer) => self
                .durable
                .queue()
                .interrupt_handoff(view)
                .await
                .map_err(|error| error.to_string())?,
            _ => None,
        };
        if let Some(expected) = expected_run_id
            && handoff.is_none_or(|h| h.interrupted() != expected)
        {
            let view = self
                .session_run(&id, expected)
                .await?
                .ok_or("agent_execution_unavailable")?;
            if view.stopped || view.terminal.is_some() {
                return Ok(PreparedSend::Returned(SendResult::Rejected {
                    session_id: id,
                    reason: SendRejection::TurnStopped,
                    skills: None,
                }));
            }
        }
        if latest.as_ref().is_some_and(|view| view.blocks_followup()) {
            return Ok(PreparedSend::Returned(SendResult::Rejected {
                session_id: id,
                reason: SendRejection::OriginalOperationUnsettled,
                skills: None,
            }));
        }
        let mut after_stop = None;
        let active = if handoff.is_some() {
            latest
        } else if latest.as_ref().is_some_and(|view| view.stopped) {
            if admission.state().await.busy(&id) {
                return Err("agent_admission_failed".into());
            }
            after_stop = Some(
                self.store
                    .try_session_work_fence(&id)
                    .await
                    .map_err(|_| "agent_admission_failed")?
                    .ok_or("agent_admission_failed")?,
            );
            None
        } else {
            latest.filter(|view| view.terminal.is_none())
        };
        let active_delivery = match (&active, delivery, &handoff) {
            (Some(view), SendDelivery::Steer, None) => self.active_delivery(view).await?,
            _ => ActiveDelivery::Queue,
        };
        // A later Run captures its own memory projection. Steering cannot change
        // the active Run's projection, even when it falls back to a followup.
        let queued_eligibility = if origin.is_none()
            && matches!(
                parent.identity,
                maka_capabilities::call::Identity::Native
                    | maka_capabilities::call::Identity::Remote { .. }
            ) {
            maka_agent_facts::memory::MemoryAdmission::Disabled
        } else {
            maka_agent_facts::memory::MemoryAdmission::Excluded
        };
        let mut backend = backend;
        let followup = active.as_ref().map(|view| {
            if handoff.is_some() || matches!(active_delivery, ActiveDelivery::InterruptResume) {
                if let BackendSpec::Executor { selection, .. } = &view.spec.backend {
                    backend.get_or_insert_with(|| BackendPreference::Executor {
                        selection: selection.clone(),
                    });
                }
                if let Some(handoff) = handoff {
                    return Followup::Resume(handoff);
                }
                Followup::Interrupt {
                    run: view.run,
                    stop: self.control_id(operation, &format!("{key}:steering_interrupt")),
                }
            } else {
                Followup::Queued(view.run)
            }
        });
        let pins = if origin.is_some() {
            PinCapture::Excluded
        } else if active.is_some() {
            PinCapture::Queued
        } else {
            PinCapture::NewRun
        };
        let current_active_run = active.as_ref().map(|v| v.run);
        let current_handoff_id = handoff.as_ref().map(|h| h.interrupted());
        let reuse_probe_basis = if let Some(state) = preflight.as_ref() {
            state.active_run == current_active_run
                && state.handoff_interrupted == current_handoff_id
                && std::mem::discriminant(&state.active_delivery)
                    == std::mem::discriminant(&active_delivery)
                && state.pins == pins
                && self.mutable_session(&id).await.ok().map(|s| s.revision)
                    == Some(state.session_revision)
                && self
                    .configuration
                    .runtime_policy_with_memory_epoch()
                    .await
                    .ok()
                    .map(|(snap, epoch)| (snap.revision, epoch))
                    == Some(state.policy_epoch)
                && self
                    .configuration
                    .catalog()
                    .await
                    .ok()
                    .map(|cat| cat.revision)
                    == Some(state.catalog_revision)
                && state.basis.mcp_catalog.as_ref().is_some_and(|cat| {
                    self.mcp_projects
                        .current_activation(&state.basis.workspace, &id, cat)
                        .is_ok_and(|cur| Arc::ptr_eq(&cur, cat))
                })
        } else {
            false
        };
        let (mut basis, current_skill_tools, preprepared) = if reuse_probe_basis {
            let state = preflight.take().expect("validated preflight state");
            (
                state.basis,
                state.skill_tools,
                Some((state.message, state.required_tools)),
            )
        } else {
            let basis = match self
                .capture_current_run(&id, backend, operation.fingerprint.clone(), pins, parent)
                .await
            {
                Ok(basis) => basis,
                Err(
                    error @ (CaptureError::ModelUnavailable | CaptureError::WorkspaceUnavailable),
                ) => {
                    return Ok(PreparedSend::Returned(SendResult::Rejected {
                        session_id: id,
                        reason: match error {
                            CaptureError::WorkspaceUnavailable => {
                                SendRejection::WorkspaceUnavailable
                            }
                            _ => SendRejection::ModelUnavailable,
                        },
                        skills: None,
                    }));
                }
                Err(error) => return Err(error.into()),
            };
            let selected = self.selected_tools(
                &id,
                &basis,
                basis.model.as_ref().and_then(|m| m.editing_tools),
            )?;
            let current_skill_tools = selected.names();
            let current_catalog_digest = Some(selected.as_catalog().digest());
            let current_model_mode = basis
                .model
                .as_ref()
                .map(|model| (model.tool_mode, model.code_language));
            let preprepared = preflight.take().and_then(|state| {
                let probe_model_mode = state
                    .basis
                    .model
                    .as_ref()
                    .map(|model| (model.tool_mode, model.code_language));
                (state.basis.language == basis.language
                    && state.basis.workspace.path == basis.workspace.path
                    && state.skill_tools == current_skill_tools
                    && state.catalog_digest == current_catalog_digest
                    && probe_model_mode == current_model_mode
                    && state.basis.tool_discovery == basis.tool_discovery)
                    .then_some((state.message, state.required_tools))
            });
            (basis, current_skill_tools, preprepared)
        };
        if let (Some(view), ActiveDelivery::Steer) = (&active, &active_delivery) {
            basis.memory_admission = queued_eligibility;
            return self
                .steer_message(
                    unprepared,
                    preprepared,
                    origin,
                    key,
                    view,
                    &basis,
                    operation,
                    parent,
                    completion_request,
                )
                .await;
        }
        // Check known fixed inputs for immediate feedback. The queue carries only
        // eligibility; the scheduler freezes the projection for the actual Run.
        self.check_pinned_model(&id, &basis)?;
        basis.memory = None;
        basis.memory_admission = queued_eligibility;
        let (message, required_tools) = match preprepared {
            Some(prepared) => prepared,
            None => match self
                .prepare_skills(
                    unprepared.clone(),
                    basis.language,
                    Some(basis.workspace.clone()),
                    parent,
                    current_skill_tools,
                    false,
                )
                .await?
            {
                skills::Input::Ready {
                    message,
                    required_tools,
                    ..
                } => (*message, required_tools),
                skills::Input::Rejected { reason, skills } => {
                    return Ok(PreparedSend::Returned(SendResult::Rejected {
                        session_id: id,
                        reason,
                        skills,
                    }));
                }
            },
        };
        let independent_append = matches!(
            &origin,
            Some(MessageOrigin::Room {
                root_id: Some(_),
                ..
            })
        );
        let source = RootSourceMessage {
            message: DeliveredMessage {
                origin,
                message_id: maka_operation_id::message_id(key),
                submitted_content_digest: unprepared.content_digest().map_err(|e| e.to_string())?,
                content: message,
            },
            unprepared_content: unprepared,
            submitted_placement: if active.is_some() {
                Placement::NextTurn
            } else {
                Placement::CurrentTurn
            },
            disposition: if active.is_some() {
                MessageDisposition::Followup
            } else {
                MessageDisposition::TurnStarted
            },
            submitted_intent: None,
        };
        let message_id = source.message.message_id.clone();
        let (request, contents) = self
            .freeze_request(&id, source, &basis, required_tools, key, parent)
            .await?;
        // An independent wake binds the queue head inside its receipt transaction.
        let revision = if independent_append {
            0
        } else {
            self.durable
                .queue()
                .revision(id.clone())
                .await
                .map_err(|e| e.to_string())?
        };
        let command = QueueCommand {
            id: self.control_id(operation, &format!("{key}:send")),
            at: UnixMillis(now().try_into().map_err(|_| "invalid clock")?),
            expected_revision: revision,
            edit: QueueEdit::Enqueue {
                request: Box::new(request),
                placement: QueuePlacement::Followup,
            },
        };
        let completion = completion_request
            .as_ref()
            .map(|_| CompletionRegistration::Registered);
        let completion_statement = completion_request
            .map(|request| self.completion_statement(&id, &message_id, request))
            .transpose()?;
        // Keep the scheduler and notification producers behind the steering receipt.
        let order = matches!(
            followup,
            Some(Followup::Interrupt { .. } | Followup::Resume(_))
        )
        .then(|| Arc::new(admission.into_ordered()));
        let statement = PreparedAgentSend {
            independent_append,
            queue: PreparedEnqueue {
                session: id.clone(),
                command,
                contents,
                followup,
                work_fence: after_stop.map(Arc::new),
            },
            completion: completion_statement,
            order,
        };
        Ok(PreparedSend::Ready {
            value: QueuedSend {
                completion,
                session_id: id,
                message_id,
            },
            statement: Box::new(statement),
        })
    }
}
