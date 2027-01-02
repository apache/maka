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

#[derive(Clone)]
pub(super) struct PreparedSendCopies {
    pub copies: Vec<maka_agent_state::artifacts::CopyArtifact>,
    pub artifacts: maka_agent_state::artifacts::ArtifactStore,
    pub writer: maka_event_log::root_store::DataWriter,
}

impl PreparedSendCopies {
    fn retain(&self) -> Vec<Arc<dyn std::marker::Send + Sync>> {
        let mut retained = Vec::new();
        for copy in &self.copies {
            retained.extend(
                self.artifacts
                    .copy_statement(copy.clone(), &self.writer)
                    .retain(),
            );
        }
        retained
    }

    fn execute(
        &self,
        connection: &rusqlite::Connection,
    ) -> Result<(bool, maka_event_log::writeback::Notification), StoreError> {
        let mut changed = false;
        let mut notification = maka_event_log::writeback::Notification::NONE;
        for copy in &self.copies {
            let copied = self
                .artifacts
                .copy_statement(copy.clone(), &self.writer)
                .execute(connection)?;
            changed |= copied.changed;
            notification = notification.combine(copied.notification);
        }
        Ok((changed, notification))
    }
}

pub(super) struct PreparedAgentSend {
    pub independent_append: bool,
    pub copies: Option<Box<PreparedSendCopies>>,
    pub queue: PreparedEnqueue,
    pub completion: Option<RegisterCompletion>,
    pub order: Option<Arc<runs::Ordered>>,
    pub host_authority: Option<super::settings_tools::HostAuthorityCommit>,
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
        let (copy_changed, copy_notification) = match &self.copies {
            Some(copies) => copies.execute(connection)?,
            None => (false, maka_event_log::writeback::Notification::NONE),
        };
        let mut queued = self.queue.execute_with_current_revision(connection)?;
        queued.changed |= copy_changed;
        queued.notification = queued.notification.combine(copy_notification);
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
        let (copy_changed, copy_notification) = match &self.copies {
            Some(copies) => copies.execute(connection)?,
            None => (false, maka_event_log::writeback::Notification::NONE),
        };
        let mut queued = self.queue.execute_for_room(connection)?;
        queued.changed |= copy_changed;
        queued.notification = queued.notification.combine(copy_notification);
        if let Some(completion) = &self.completion {
            let registered = completion.execute(connection)?;
            queued.changed |= registered.changed;
            queued.notification = queued.notification.combine(registered.notification);
        }
        Ok(queued)
    }

    pub(super) fn execute_for_baka_choice(
        &self,
        connection: &rusqlite::Connection,
    ) -> Result<(Prepared<maka_agent_state::queue::QueueCommit>, bool), StoreError> {
        self.validate_workspace(connection)?;
        let (copy_changed, copy_notification) = match &self.copies {
            Some(copies) => copies.execute(connection)?,
            None => (false, maka_event_log::writeback::Notification::NONE),
        };
        let (mut queued, steered) = self.queue.execute_for_baka_choice(connection)?;
        queued.changed |= copy_changed;
        queued.notification = queued.notification.combine(copy_notification);
        if let Some(completion) = &self.completion {
            let registered = completion.execute(connection)?;
            queued.changed |= registered.changed;
            queued.notification = queued.notification.combine(registered.notification);
        }
        Ok((queued, steered))
    }
}

impl Statement for PreparedAgentSend {
    type Value = (
        maka_agent_state::queue::QueueCommit,
        Option<super::settings_tools::HostAuthorityCommit>,
    );
    type Output = maka_agent_state::queue::QueueCommit;

    fn allows_optimistic_batch(&self) -> bool {
        self.copies.is_none()
            && self.queue.allows_optimistic_batch()
            && self
                .completion
                .as_ref()
                .is_none_or(Statement::allows_optimistic_batch)
    }

    fn retain(&self) -> Vec<Arc<dyn std::marker::Send + Sync>> {
        let mut retained = self.queue.retain();
        if let Some(copies) = &self.copies {
            retained.extend(copies.retain());
        }
        if let Some(order) = &self.order {
            retained.push(order.clone());
        }
        retained
    }

    fn execute(
        &self,
        connection: &rusqlite::Connection,
    ) -> Result<Prepared<Self::Value>, StoreError> {
        let queued = if self.independent_append {
            self.execute_with_current_revision(connection)?
        } else {
            self.validate_workspace(connection)?;
            let (copy_changed, copy_notification) = match &self.copies {
                Some(copies) => copies.execute(connection)?,
                None => (false, maka_event_log::writeback::Notification::NONE),
            };
            let mut queued = self.queue.execute(connection)?;
            queued.changed |= copy_changed;
            queued.notification = queued.notification.combine(copy_notification);
            if let Some(completion) = &self.completion {
                let registered = completion.execute(connection)?;
                queued.changed |= registered.changed;
                queued.notification = queued.notification.combine(registered.notification);
            }
            queued
        };
        Ok(Prepared {
            value: (queued.value, self.host_authority.clone()),
            changed: queued.changed,
            notification: queued.notification,
        })
    }

    fn committed((commit, authority): Self::Value) -> Self::Output {
        if let Some(authority) = authority {
            authority.apply();
        }
        commit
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
    McpTrustRequired,
    RouteChanged,
    Other(String),
}
impl From<String> for CaptureError {
    fn from(error: String) -> Self {
        match error.as_str() {
            "agent_workspace_unavailable" => Self::WorkspaceUnavailable,
            "agent_mcp_trust_required" => Self::McpTrustRequired,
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
            CaptureError::McpTrustRequired => "agent_mcp_trust_required".into(),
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
    None,
    Queued,
    NewRun,
    Realtime { desktop: bool },
    Continuation,
}

impl PinCapture {
    fn main_model(
        self,
        selected: Result<crate::model::Source, RunError>,
    ) -> Result<Option<crate::model::Source>, CaptureError> {
        match selected {
            Ok(source) => Ok(Some(source)),
            Err(RunError::ModelUnavailable | RunError::AuthenticationRequired)
                if matches!(self, Self::Realtime { .. }) =>
            {
                Ok(None)
            }
            Err(RunError::ModelUnavailable) => Err(CaptureError::ModelUnavailable),
            Err(RunError::AuthenticationRequired) => Err(CaptureError::AuthenticationRequired),
            Err(error) => Err(CaptureError::Other(public_error(error))),
        }
    }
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
        let snapshot = self
            .configuration
            .runtime_policy()
            .await
            .map_err(|_| "agent_preferences_unavailable")?;
        if self.rooms()?.exists(id).await.map_err(|e| e.to_string())? {
            return Err("agent_room_has_no_backend".into());
        }
        if self.settings.baka {
            self.baka.load().await.map_err(|error| error.to_string())?;
        }
        let session = self.mutable_session(id).await?;
        if session.archived {
            return Err("agent_session_configuration_changed".into());
        }
        workspace::validate(&session.configuration.workspace, &self.managed_worktrees).await?;
        let mut selection = selection.or_else(|| session.configuration.backend.clone());
        if selection.is_none() {
            selection = self.remembered_backend(id).await?;
        }
        if selection.is_none()
            && let Some(caller) = parent.identity.agent()
        {
            selection = if caller.is_automation() {
                self.automation_backend(&caller.session_id).await?
            } else {
                self.return_route(caller)
                    .await
                    .ok()
                    .map(|route| route.backend.preference())
            };
        }
        let (model, executor, input_modalities) = match selection {
            None if matches!(pins, PinCapture::Realtime { .. }) => (None, None, None),
            None => return Err(CaptureError::ModelUnavailable),
            Some(BackendPreference::Model {
                host_root_id,
                connection_id,
                model_id,
                service_tier,
                thinking_level,
            }) => {
                let source = crate::model::Source::select(
                    self.configuration.clone(),
                    self.catalog.clone(),
                    self.credentials.clone(),
                    ModelSelection {
                        host_root_id,
                        connection_id,
                        model_id,
                        service_tier,
                    },
                    thinking_level,
                    id.to_owned(),
                    self.revision.clone(),
                )
                .await;
                match pins.main_model(source)? {
                    Some(source) => (Some(source.accepted), None, source.input_modalities),
                    None => (None, None, None),
                }
            }
            Some(BackendPreference::Executor { selection }) => {
                if self.store.checkpoint_execution().is_some() {
                    return Err("execution_grant_requires_native_model_backend".into());
                }
                let backend = self.executors.select(selection)?;
                (None, Some(backend.accepted), None)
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
        let mcp_sandbox_floor = if running_external_cli {
            mcp_configuration.permissions.access = WorkspaceAccess::DangerFullAccess;
            &maka_sandbox::Sandbox::Disabled
        } else {
            Owner::apply_native_access(&mut mcp_configuration);
            parent.sandbox_floor()
        };
        let mcp_floor = self
            .capture_sandbox(&mcp_configuration, mcp_sandbox_floor)
            .await?;
        let is_baka = self.settings.baka && self.baka.is(id);
        let read_only_discovery =
            self.scheduler.investigation_profile(id) == Some(DiscoveryWorkerTools::ReadOnly);
        let selected_catalog = if read_only_discovery || is_baka || (external && !host_bridge) {
            self.mcp_projects.base_ready().await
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
        let selected_catalog = if read_only_discovery || is_baka {
            selected_catalog
        } else {
            self.mcp_projects.with_client(id, selected_catalog)?
        };
        if external && !host_bridge && selected_catalog.revision.is_some() {
            return Err("agent_executor_cannot_use_session_mcp".into());
        }
        let mut allowed_tools = self.admitted_tools(id, &session.configuration.tools);
        if matches!(pins, PinCapture::Realtime { desktop: true })
            && session.configuration.allows_tool("Desktop")
            && let Some(tools) = &mut allowed_tools
        {
            tools.push("Desktop".into());
        }
        let advertise_roles = allowed_tools
            .as_deref()
            .is_none_or(|names| names.iter().any(|name| name == "SessionCreate"));
        let baka_memory_eligible = is_baka
            && !matches!(pins, PinCapture::None)
            && snapshot.policy.memory.enabled
            && snapshot.policy.memory.agent_read_enabled;
        let memory_admission = match pins {
            PinCapture::None => maka_agent_facts::memory::MemoryAdmission::Unknown,
            PinCapture::Queued => maka_agent_facts::memory::MemoryAdmission::Disabled,
            PinCapture::NewRun | PinCapture::Realtime { .. } | PinCapture::Continuation => {
                if baka_memory_eligible {
                    maka_agent_facts::memory::MemoryAdmission::Enabled
                } else {
                    maka_agent_facts::memory::MemoryAdmission::Unknown
                }
            }
        };
        let automatic_memory_epoch = None;
        let exposed: Vec<String> = self
            .select_catalog_tools(
                &selected_catalog.tools,
                Some(id),
                allowed_tools.as_deref(),
                None,
            )
            .definitions()
            .map(|definition| definition.name.clone())
            .collect();
        let core = if is_baka {
            baka::baka_prompt(language, &exposed, input_modalities)
        } else {
            baka::ordinary_prompt(
                language,
                &self.settings,
                Some(&exposed),
                self.settings.baka && self.inherits_baka_history(id).await?,
            )
        };
        let behavior = self
            .capture_behavior(
                core,
                (!host_bridge).then_some(&session.configuration.workspace),
                Some(&session.configuration.workspace),
                &snapshot,
                language,
                session.configuration.applied_role.as_ref(),
                session.configuration.system_prompt.as_deref(),
                advertise_roles,
            )
            .await?;
        let new_run = matches!(pins, PinCapture::NewRun | PinCapture::Realtime { .. });
        let backend_changed = if baka_memory_eligible && new_run {
            self.latest_session_run(id).await?.is_some_and(|latest| {
                match (&latest.spec.backend, &model, &executor) {
                    (BackendSpec::Model { binding: prev, .. }, Some(curr), None) => {
                        prev != &curr.binding
                    }
                    (
                        BackendSpec::Executor {
                            selection: prev, ..
                        },
                        None,
                        Some(curr),
                    ) => {
                        prev.executor != curr.selection.executor
                            || prev.settings != curr.selection.settings
                    }
                    _ => true,
                }
            })
        } else {
            false
        };
        let memory = if baka_memory_eligible && (new_run || pins == PinCapture::Continuation) {
            match pins {
                PinCapture::NewRun => {
                    if model.is_some() {
                        self.capture_baka_memory_projection_preflight(id, backend_changed)
                            .await?
                    } else {
                        None
                    }
                }
                PinCapture::Realtime { .. } => {
                    self.capture_baka_memory_projection(id, backend_changed, false)
                        .await?
                }
                PinCapture::Continuation => {
                    self.capture_baka_memory_projection(id, true, true).await?
                }
                PinCapture::None | PinCapture::Queued => None,
            }
        } else {
            None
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
                is_baka,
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
        caller: Option<&maka_host_runtime::application::Caller>,
    ) -> Result<NativeMutation<SendResult>, String> {
        let mut input = input;
        for quote in &mut input.quotes {
            quote.source_snapshot = None;
        }
        if maka_agent_facts::input::validate_quotes(&input.quotes).is_err() {
            return Err("agent_message_invalid".into());
        }
        if matches!(input.on_complete, Some(OnComplete::DeliverToUser)) {
            input.delivery = Some(SendDelivery::Queue);
        }
        input.stage_context = input
            .stage_context
            .and_then(maka_agent_facts::input::StageContextRef::normalize);
        if self
            .rooms()?
            .exists(&input.session_id)
            .await
            .map_err(|error| error.to_string())?
        {
            if matches!(input.on_complete, Some(OnComplete::DeliverToUser)) {
                return Err("Room posts cannot deliver worker answers".into());
            }
            if input.on_complete.is_some()
                && parent
                    .identity
                    .agent()
                    .is_some_and(|source| source.is_automation())
            {
                self.completion_request(parent, &input.session_id, input.on_complete)
                    .await?;
            }
            return self.send_room(input, operation, parent).await;
        }
        if !input.mentions.is_empty() || input.reply_to.is_some() {
            return Err("agent_room_message_required".into());
        }
        let key = self.send_key(operation, &input.session_id);
        match box_future(|| self.prepare_user_send(input, &key, operation, parent, caller)).await? {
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
        input: Send,
        key: &str,
        operation: &maka_plugin_core::operation::RecoveryRef,
        parent: &maka_capabilities::call::Scope,
        caller: Option<&maka_host_runtime::application::Caller>,
    ) -> Result<PreparedSend, String> {
        self.prepare_user_send_with_display_text(input, None, key, operation, parent, caller)
            .await
    }

    pub(super) async fn prepare_user_send_with_display_text(
        self: &Arc<Self>,
        mut input: Send,
        display_text: Option<String>,
        key: &str,
        operation: &maka_plugin_core::operation::RecoveryRef,
        parent: &maka_capabilities::call::Scope,
        caller: Option<&maka_host_runtime::application::Caller>,
    ) -> Result<PreparedSend, String> {
        // Source snapshots are Host-owned; never admit caller-provided context as such.
        for quote in &mut input.quotes {
            quote.source_snapshot = None;
        }
        let mut message: MessageInput = std::mem::take(&mut input.message).into();
        message.display_text = display_text.filter(|text| !text.trim().is_empty());
        message.quotes = (!input.quotes.is_empty()).then(|| std::mem::take(&mut input.quotes));
        message.stage_context = input.stage_context.take();
        let copy_prefix = format!("{}_send_att", self.operation_id(operation));
        let artifacts = self.durable.artifacts();
        let (attachments, _, copies) = box_future(|| {
            self.prepare_message_attachments(
                &input.session_id,
                std::mem::take(&mut input.attachments),
                parent,
                &copy_prefix,
                now(),
                &artifacts,
                false,
            )
        })
        .await?;
        message.attachments = attachments;
        let prepared_copies = if copies.is_empty() {
            None
        } else {
            Some(Box::new(PreparedSendCopies {
                copies,
                artifacts,
                writer: self.message_writer(parent)?,
            }))
        };
        let origin = match parent.identity.agent() {
            Some(execution) => Some(MessageOrigin::Session {
                execution: execution.clone(),
                hop_count: self.caller_room_hop(execution, None).await?,
            }),
            None => None,
        };
        let mut prepared = box_future(|| {
            self.prepare_agent_send(input, message, origin, key, operation, parent, caller)
        })
        .await?;
        if let PreparedSend::Ready { statement, .. } = &mut prepared {
            statement.copies = prepared_copies;
        }
        Ok(prepared)
    }

    pub(super) async fn prepare_baka_quote_sources(
        &self,
        session: &str,
        message: &mut MessageInput,
    ) -> Result<(), String> {
        if !self.settings.baka || !self.baka.is(session) {
            return Ok(());
        }
        let Some(quotes) = message.quotes.as_deref_mut() else {
            return Ok(());
        };
        let mut resolved = std::collections::HashSet::new();
        for quote in quotes {
            if quote
                .source
                .as_ref()
                .is_some_and(|source| source.session_id != session)
            {
                continue;
            }
            let Some(sequence) = quote
                .source_message_id
                .as_deref()
                .and_then(|id| id.strip_prefix("baka/"))
                .and_then(|id| id.parse::<u64>().ok())
            else {
                continue;
            };
            // Direct replies intentionally retain their compact excerpt.
            if quote.is_reply || resolved.contains(&sequence) {
                continue;
            }
            let Some(source) = self
                .baka
                .outbox_message(session, sequence)
                .await
                .map_err(|error| error.to_string())?
            else {
                continue;
            };
            // Quoting already supplies an excerpt. Missing or stale addressing only
            // skips optional enrichment; it must not reject the user's message.
            if source.turn_id != quote.source_turn_id {
                continue;
            }
            resolved.insert(sequence);
            if !source.text.trim().is_empty() && source.text != quote.text {
                quote.source_snapshot = Some(source.text);
            }
        }
        Ok(())
    }

    pub(super) fn send_key(
        &self,
        operation: &maka_plugin_core::operation::RecoveryRef,
        target: &str,
    ) -> String {
        maka_operation_id::agent_send_key(&self.operation_id(operation), target)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Agent send preparation needs input, unprepared message, origin, key, operation ref, scope, and Host caller authority"
    )]
    pub(super) async fn prepare_agent_send(
        self: &Arc<Self>,
        input: Send,
        unprepared: MessageInput,
        origin: Option<MessageOrigin>,
        key: &str,
        operation: &maka_plugin_core::operation::RecoveryRef,
        parent: &maka_capabilities::call::Scope,
        caller: Option<&maka_host_runtime::application::Caller>,
    ) -> Result<PreparedSend, String> {
        self.require_execution(&input.session_id).await?;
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
        if self.settings.baka {
            self.baka.load().await.map_err(|error| error.to_string())?;
        }
        let is_baka = self.settings.baka && self.baka.is(&id);
        let channel_origin = if origin.is_none() && is_baka {
            self.configuration
                .channel_inbox_origin_for_operation(operation.operation)
                .await
                .map_err(|error| error.to_string())?
        } else {
            None
        };
        let from_channel = is_baka && channel_origin.is_some();
        let delivery = if is_baka {
            match origin {
                Some(MessageOrigin::Room { .. } | MessageOrigin::RoomSpace { .. }) => {
                    SendDelivery::Queue
                }
                Some(MessageOrigin::Session { .. }) => delivery.unwrap_or(SendDelivery::Queue),
                _ => delivery.unwrap_or(SendDelivery::Steer),
            }
        } else {
            delivery.unwrap_or(SendDelivery::Steer)
        };
        if !unprepared.has_content() {
            return Err("agent_message_invalid".into());
        }
        // Probe readiness outside the global lifecycle read guard; no user content leaves the Host.
        let decisions_policy = self.decisions_enabled_and_ready(parent).await;
        let mut admission = Some(self.runs.session(&id).await);
        if admission.as_ref().expect("admission").state().await.closing || self.stop.is_cancelled()
        {
            return Err("agent_closed".into());
        }
        let latest = self.latest_session_run(&id).await?;
        let mut handoff = match (&latest, delivery) {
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
        if let Some(view) = &latest
            && self.followup_blocked(view).await?
        {
            return Ok(PreparedSend::Returned(SendResult::Rejected {
                session_id: id,
                reason: SendRejection::OriginalOperationUnsettled,
                skills: None,
            }));
        }
        let mut active = if handoff.is_some() {
            latest
        } else {
            latest.filter(|view| !view.stopped && view.terminal.is_none())
        };
        let mut active_delivery = match (&active, delivery, &handoff) {
            (Some(view), SendDelivery::Steer, None) => self.active_delivery(view).await?,
            _ => ActiveDelivery::Queue,
        };
        // A later Run captures its own memory projection at dequeue time.
        let queued_eligibility = maka_agent_facts::memory::MemoryAdmission::Disabled;
        let mut backend = backend;
        let mut followup = active.as_ref().map(|view| {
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
        let pins = if active.is_some() {
            PinCapture::Queued
        } else {
            PinCapture::NewRun
        };
        let mut basis = match box_future(|| {
            self.capture_current_run(&id, backend, operation.fingerprint.clone(), pins, parent)
        })
        .await
        {
            Ok(basis) => basis,
            Err(
                error @ (CaptureError::ModelUnavailable
                | CaptureError::WorkspaceUnavailable
                | CaptureError::McpTrustRequired),
            ) => {
                return Ok(PreparedSend::Returned(SendResult::Rejected {
                    session_id: id,
                    reason: match error {
                        CaptureError::WorkspaceUnavailable => SendRejection::WorkspaceUnavailable,
                        CaptureError::McpTrustRequired => SendRejection::McpTrustRequired,
                        _ => SendRejection::ModelUnavailable,
                    },
                    skills: None,
                }));
            }
            Err(error) => return Err(error.into()),
        };
        let initial_steering = active.is_some() && matches!(active_delivery, ActiveDelivery::Steer);
        if !initial_steering {
            self.check_pinned_model(&id, &basis)?;
        }
        let skill_tools = self.skill_tool_names(
            &id,
            &basis,
            basis.model.as_ref().and_then(|m| m.editing_tools),
        )?;
        let decisions_policy = decisions_policy.filter(|_| basis.model.is_some());
        let (mut message, required_tools, available_skills) = match self
            .prepare_skills(
                unprepared.clone(),
                basis.language,
                Some(basis.workspace.clone()),
                parent,
                skill_tools,
                decisions_policy.is_some_and(|policy| policy.recommend_skills),
            )
            .await?
        {
            skills::Input::Ready {
                message,
                required_tools,
                available_skills,
            } => (*message, required_tools, available_skills),
            skills::Input::Rejected { reason, skills } => {
                return Ok(PreparedSend::Returned(SendResult::Rejected {
                    session_id: id,
                    reason,
                    skills,
                }));
            }
        };
        self.prepare_baka_quote_sources(&id, &mut message).await?;
        if let (Some(model), Some(decisions_policy)) = (&basis.model, decisions_policy) {
            let initial_interrupt_target = matches!(
                followup,
                Some(Followup::Interrupt { .. } | Followup::Resume(_))
            )
            .then(|| active.as_ref().map(|view| view.run))
            .flatten();
            let selected = self.selected_tools(&id, &basis, model.editing_tools).ok();
            let catalog = selected
                .as_ref()
                .map(crate::tools::Declarations::as_catalog);
            let nested = catalog.map(maka_tools::ToolCatalog::nested);
            let deferred_tools = match (catalog, nested.as_ref()) {
                (Some(catalog), Some(nested)) if basis.tool_discovery => nested
                    .definitions()
                    .filter(|def| !catalog.visible_before_search(&def.name))
                    .collect(),
                _ => Vec::new(),
            };
            // Release global lifecycle read guard before external Decisions API HTTP I/O.
            drop(admission.take());
            self.prepare_turn_recommendations(
                decisions_policy,
                decisions::RecommendationContext {
                    tool_mode: model.tool_mode,
                    code_language: model.code_language,
                    tool_discovery: basis.tool_discovery,
                    deferred_tools,
                    available_skills: available_skills.as_ref(),
                    surface: if is_baka {
                        decisions::effort::EffortSurface::Baka
                    } else {
                        decisions::effort::EffortSurface::Chat
                    },
                    protocol: &model.route.protocol,
                    ephemeral_effort: model.ephemeral_effort,
                    anchor_thinking_level: model.thinking_level,
                    supported_thinking_levels: model.declared_thinking_levels(),
                    origin: origin.as_ref(),
                },
                &mut message,
                parent,
            )
            .await;
            admission = Some(self.runs.session(&id).await);
            if admission.as_ref().expect("admission").state().await.closing
                || self.stop.is_cancelled()
            {
                return Err("agent_closed".into());
            }
            let latest = self.latest_session_run(&id).await?;
            handoff = match (&latest, delivery) {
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
            if let Some(view) = &latest
                && self.followup_blocked(view).await?
            {
                return Ok(PreparedSend::Returned(SendResult::Rejected {
                    session_id: id,
                    reason: SendRejection::OriginalOperationUnsettled,
                    skills: None,
                }));
            }
            active = if handoff.is_some() {
                latest
            } else {
                latest.filter(|view| !view.stopped && view.terminal.is_none())
            };
            active_delivery = match (&active, delivery, &handoff) {
                (Some(view), SendDelivery::Steer, None) => self.active_delivery(view).await?,
                _ => ActiveDelivery::Queue,
            };
            let demoted_interrupt = active.as_ref().is_some_and(|view| {
                (handoff.is_some() || matches!(active_delivery, ActiveDelivery::InterruptResume))
                    && matches!(&view.spec.backend, BackendSpec::Executor { .. })
                    && initial_interrupt_target != Some(view.run)
            });
            if demoted_interrupt && active.as_ref().is_some_and(|view| view.stopped) {
                active = None;
            }
            followup = match active.as_ref() {
                Some(view)
                    if !demoted_interrupt
                        && (handoff.is_some()
                            || matches!(active_delivery, ActiveDelivery::InterruptResume)) =>
                {
                    if let Some(handoff) = handoff {
                        Some(Followup::Resume(handoff))
                    } else {
                        Some(Followup::Interrupt {
                            run: view.run,
                            stop: self.control_id(operation, &format!("{key}:steering_interrupt")),
                        })
                    }
                }
                Some(view) => Some(Followup::Queued(view.run)),
                None => None,
            };
        }
        let eligible_host_caller = if origin.is_none() && !from_channel {
            caller
        } else {
            None
        };
        if let (Some(view), ActiveDelivery::Steer) = (&active, &active_delivery) {
            basis.memory_admission = queued_eligibility;
            let mut prepared = self
                .steer_message(
                    unprepared,
                    Some((message, required_tools)),
                    origin,
                    from_channel,
                    key,
                    view,
                    &basis,
                    operation,
                    parent,
                    completion_request,
                )
                .await?;
            if let PreparedSend::Ready { value, statement } = &mut prepared {
                statement.host_authority = Some(
                    self.prepare_message_host_authority(&value.message_id, eligible_host_caller)
                        .await,
                );
            }
            return Ok(prepared);
        }
        // Check known fixed inputs for immediate feedback. The queue carries only
        // eligibility; the scheduler freezes the projection for the actual Run.
        if initial_steering {
            self.check_pinned_model(&id, &basis)?;
        }
        basis.memory = None;
        basis.memory_admission = queued_eligibility;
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
            from_channel,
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
        .then(|| Arc::new(admission.expect("admission").into_ordered()));
        let host_authority = Some(
            self.prepare_message_host_authority(&message_id, eligible_host_caller)
                .await,
        );
        let statement = PreparedAgentSend {
            independent_append,
            copies: None,
            queue: PreparedEnqueue {
                session: id.clone(),
                command,
                contents,
                followup,
            },
            completion: completion_statement,
            order,
            host_authority,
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

#[test]
fn realtime_can_connect_without_a_usable_main_model_but_sends_still_require_one() {
    for error in [RunError::ModelUnavailable, RunError::AuthenticationRequired] {
        assert!(
            PinCapture::Realtime { desktop: false }
                .main_model(Err(error))
                .unwrap()
                .is_none()
        );
    }
    assert!(matches!(
        PinCapture::NewRun.main_model(Err(RunError::AuthenticationRequired)),
        Err(CaptureError::AuthenticationRequired)
    ));
    assert!(matches!(
        PinCapture::NewRun.main_model(Err(RunError::ModelUnavailable)),
        Err(CaptureError::ModelUnavailable)
    ));
}
