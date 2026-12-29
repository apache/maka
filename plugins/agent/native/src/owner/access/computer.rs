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
use maka_agent_api::{contract::WorkspaceAccess, session::ResolvedConfiguration};
use maka_agent_authority::computer::{
    ComputerAccess, ComputerPreviewAccess, NativeCallAccess, NativeCallContext,
};
use maka_agent_facts::{
    artifact::Artifact,
    interaction::{PermissionSource, SessionGrant, SystemPermissionGrant},
    tool_call::ToolOrigin,
};
use maka_agent_state::artifacts::{ArtifactStore, SessionArtifactWrite, SessionScope};
use maka_computer_use::ConfirmOutcome;
use maka_host_runtime::application::Context;
use maka_plugin_core::{
    authorization::{Boundary, SessionBoundary},
    operation::RecoveryRef,
};
use tokio_util::sync::CancellationToken;

pub(crate) struct BoundCall {
    access: Arc<RunAccess>,
    call: ToolCallContext,
    target: AuthorizationObligation,
    tool: String,
    file_approval_base: Option<maka_sandbox::Sandbox>,
    cancellation: CancellationToken,
    host_original: std::sync::OnceLock<RecoveryRef>,
}
impl RunAccess {
    pub(crate) async fn native_call(
        self: &Arc<Self>,
        call: ToolCallContext,
        tool: String,
        file_approval_base: Option<maka_sandbox::Sandbox>,
        cancellation: CancellationToken,
        computer: bool,
    ) -> Result<(Arc<NativeCallContext>, Arc<BoundCall>), ToolError> {
        if computer && !matches!(tool.as_str(), "Desktop" | "Bakadive" | "Browser") {
            return Err(ToolError::Failed("Unknown computer capability".into()));
        }
        let (target, _) = self.check_call_origin_fast(&call, Some(&tool)).await?;
        let bound = Arc::new(BoundCall {
            access: self.clone(),
            call,
            target,
            tool,
            file_approval_base,
            cancellation,
            host_original: Default::default(),
        });
        let capsule = Arc::new(if computer {
            NativeCallContext::Computer(bound.clone())
        } else {
            NativeCallContext::Agent(bound.clone())
        });
        Ok((capsule, bound))
    }
}
impl BoundCall {
    pub(crate) fn tool_original_binding(&self) -> Option<&RecoveryRef> {
        match &self.target {
            AuthorizationObligation::Tool { .. } => self.host_original.get(),
            _ => None,
        }
    }

    fn id(&self, action: &str, operation: &str) -> FactId {
        let digest = Sha256::digest(
            serde_json::to_vec(&(&self.call.execution, &self.target, action, operation))
                .expect("native computer identity"),
        );
        let mut bytes: [u8; 16] = digest[..16].try_into().expect("SHA256 prefix");
        bytes[6] = (bytes[6] & 0x0f) | 0x80;
        bytes[8] = (bytes[8] & 0x3f) | 0x80;
        FactId::try_from(Uuid::from_bytes(bytes)).expect("nonnil native computer fact")
    }
    fn time() -> UnixMillis {
        UnixMillis(now().try_into().expect("Unix milliseconds"))
    }
    async fn original(&self, reference: &RecoveryRef) -> Result<(), ToolError> {
        let operation_id = match &self.target {
            AuthorizationObligation::Tool { tool } => format!("{}:{}", tool.attempt, tool.call),
            AuthorizationObligation::Cell { cell, operation } => format!("cell:{cell}:{operation}"),
            AuthorizationObligation::External { task, operation } => {
                format!("external:{task}:{operation}")
            }
        };
        let operation = crate::tools::operation_uuid(&self.call.execution, &operation_id);
        if self.call.operation_id != operation_id || reference.operation != operation {
            return Err(ToolError::Failed(
                "Native original differs from actual call obligation".into(),
            ));
        }
        let owner = self.access.owner().map_err(ToolError::Failed)?;
        let selection = owner
            .selection_snapshot(
                &owner.durable,
                self.call.execution.run_id,
                &self.access.spec.tool_selection,
            )
            .await
            .map_err(|error| ToolError::Persistence(error.to_string()))?;
        let selected = selection
            .selected_service(&owner.services, &owner.tool_basis, &self.tool)
            .map_err(ToolError::Failed)?
            .ok_or_else(|| {
                ToolError::Failed("Native original has no captured service selection".into())
            })?;
        let request = selected
            .1
            .request_with_work(
                maka_capabilities::call::Identity::Agent {
                    execution: self.call.execution.clone(),
                    operation_id: Some(operation_id.clone()),
                },
                self.cancellation.child_token(),
                self.access.custody.clone(),
            )
            .map_err(ToolError::Failed)?;
        let request = self.access.track_binding_request(request).await;
        let lookup = match request.lookup_intent(operation) {
            Ok(observer) => observer.await.map_err(ToolError::Failed),
            Err(error) => Err(ToolError::Failed(error)),
        };
        self.access.settle_binding_request(&request).await?;
        let intent = lookup?
            .filter(|intent| intent.reference == *reference)
            .ok_or_else(|| ToolError::Failed("Native original caller intent differs".into()))?;
        selection
            .validate_recovery_service(
                &owner.services,
                &owner.tool_basis,
                &intent,
                &self.call.execution,
                &operation_id,
                &selected,
            )
            .map_err(ToolError::Failed)
    }
}
impl Interactions for BoundCall {
    fn execution(&self) -> &ExecutionIdentity {
        &self.call.execution
    }
    fn changes(&self) -> Result<tokio::sync::watch::Receiver<()>, String> {
        self.access.changes()
    }
    fn read<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Option<InteractionRecord>, String>> {
        self.access.read(id)
    }
    fn settled(&self, record: &InteractionRecord) {
        self.access.settled(record);
    }
    fn establish<'a>(
        &'a self,
        record: &'a InteractionRecord,
    ) -> BoxFuture<'a, Result<InteractionRecord, String>> {
        Box::pin(async move {
            self.current().await.map_err(|e| e.to_string())?;
            match &record.request {
                InteractionRequest::Permissions { target, .. } => {
                    if target != &self.target {
                        return Err("permission target differs from actual native call".into());
                    }
                    let original = self
                        .host_original
                        .get()
                        .ok_or("Native permissions require their actual bound Host context")?;
                    self.access
                        .establish_for_host(record, &self.target, original)
                        .await
                }
                InteractionRequest::ClientCapability { .. }
                | InteractionRequest::SessionApproval { .. } => {
                    let original = self
                        .host_original
                        .get()
                        .ok_or("Native approval requires its actual bound Host context")?;
                    self.access
                        .establish_for_host(record, &self.target, original)
                        .await
                }
                InteractionRequest::ServiceApproval { .. } => {
                    if matches!(self.tool.as_str(), "Desktop" | "Bakadive" | "Browser")
                        && let Some(original) = self.host_original.get()
                    {
                        self.access
                            .establish_for_host(record, &self.target, original)
                            .await
                    } else {
                        self.access.establish_for_target(record, &self.target).await
                    }
                }
                _ => self.access.establish(record).await,
            }
        })
    }
    fn commit_outcome<'a>(
        &'a self,
        id: &'a str,
        outcome: InteractionOutcome,
    ) -> BoxFuture<'a, Result<InteractionRecord, String>> {
        self.access.commit_outcome(id, outcome)
    }
}
impl Access for BoundCall {
    fn permission_request_original(&self) -> Result<Option<&RecoveryRef>, ToolError> {
        self.host_original.get().map(Some).ok_or_else(|| {
            ToolError::Failed("Native permissions require their actual bound Host context".into())
        })
    }
    fn live_configuration(&self) -> BoxFuture<'_, Result<ResolvedConfiguration, ToolError>> {
        self.current()
    }
    fn permission_grants<'a>(
        &'a self,
        target: &'a AuthorizationObligation,
        basis: &'a PermissionBasis,
        source: PermissionSource,
    ) -> BoxFuture<'a, Result<Vec<PermissionGrant>, ToolError>> {
        Box::pin(async move {
            if target != &self.target {
                return Err(ToolError::Failed(
                    "Permission target differs from actual native call".into(),
                ));
            }
            self.access.permission_grants(target, basis, source).await
        })
    }
}
impl NativeCallAccess for BoundCall {
    fn read_joined_room<'a>(
        &'a self,
        address: &'a maka_agent_facts::read::QualifiedResourceAddress,
        context: &'a Context,
    ) -> BoxFuture<'a, Result<Option<maka_agent_authority::computer::RoomResource>, ToolError>>
    {
        Box::pin(async move {
            self.current().await?;
            self.access
                .owner()
                .map_err(ToolError::Failed)?
                .read_joined_resource(address, context.scope())
                .await
                .map_err(ToolError::Failed)
        })
    }
    fn call(&self) -> &ToolCallContext {
        &self.call
    }
    fn run_owner(&self) -> &maka_agent_facts::durable::RunOwner {
        &self.access.spec.owner
    }
    fn target(&self) -> &AuthorizationObligation {
        &self.target
    }
    fn language(&self) -> maka_agent_facts::language::Language {
        self.access.spec.language
    }
    fn permission_ceiling(&self) -> &maka_sandbox::Sandbox {
        &self.access.spec.permission_ceiling.sandbox
    }
    fn file_approval_base(&self) -> Option<&maka_sandbox::Sandbox> {
        self.file_approval_base.as_ref()
    }
    fn current(&self) -> BoxFuture<'_, Result<ResolvedConfiguration, ToolError>> {
        Box::pin(async move {
            let (target, current) = self
                .access
                .check_call_origin_fast(&self.call, Some(&self.tool))
                .await?;
            if target != self.target {
                return Err(ToolError::Failed("Native source changed".into()));
            }
            let owner = self.access.owner().map_err(ToolError::Failed)?;
            crate::workspace::validate(&current.workspace, &owner.managed_worktrees)
                .await
                .map_err(ToolError::Failed)?;
            Ok(current)
        })
    }
    fn bind_original<'a>(
        &'a self,
        context: &'a Context,
    ) -> BoxFuture<'a, Result<RecoveryRef, ToolError>> {
        Box::pin(async move {
            self.current().await?;
            let capsule = context
                .native_context::<NativeCallContext>()
                .ok_or_else(|| ToolError::Failed("Native caller context unavailable".into()))?;
            if !std::ptr::addr_eq(capsule.access(), self as &dyn NativeCallAccess)
                || context
                    .work_custody()
                    .is_none_or(|c| !Arc::ptr_eq(c, &self.access.custody))
            {
                return Err(ToolError::Failed(
                    "Native dispatch has different actual custody".into(),
                ));
            }
            let reference = context.operation().cloned().ok_or_else(|| {
                ToolError::Failed("Computer requires an original Host mutation".into())
            })?;
            if context
                .operation_scope()
                .is_none_or(|scope| scope.reference() != &reference)
            {
                return Err(ToolError::Failed(
                    "Original native dispatch proof unavailable".into(),
                ));
            }
            self.original(&reference).await?;
            let fact = match &self.target {
                AuthorizationObligation::Tool { tool } => Fact::ToolOriginalBound {
                    tool: tool.clone(),
                    reference: reference.clone(),
                },
                AuthorizationObligation::Cell { cell, operation } => Fact::Cell {
                    event: maka_agent_facts::cells::CellEvent::ChildBound {
                        cell: *cell,
                        operation: *operation,
                        reference: reference.clone(),
                    },
                },
                AuthorizationObligation::External { task, operation } => Fact::ExternalEffect {
                    event: maka_agent_facts::external_effects::ExternalEffectEvent::Bound {
                        key: maka_agent_facts::external_effects::ExternalEffectKey {
                            task: *task,
                            operation: *operation,
                        },
                        reference: reference.clone(),
                    },
                },
            };
            self.access
                .owner()
                .map_err(ToolError::Failed)?
                .durable
                .observe(
                    self.call.execution.run_id,
                    vec![maka_agent_state::Change {
                        id: self.id("native_original", &self.call.operation_id),
                        at: Self::time(),
                        fact,
                    }],
                    vec![],
                )
                .await
                .map_err(|e| ToolError::Persistence(e.to_string()))?;
            if self.host_original.get_or_init(|| reference.clone()) != &reference {
                return Err(ToolError::Failed(
                    "Native Host source changed its original reference".into(),
                ));
            }
            Ok(reference)
        })
    }
    fn resources_only(&self) -> bool {
        self.access.resources_only()
    }
    fn authorize_session_read<'a>(
        &'a self,
        session_id: &'a str,
        context: &'a Context,
    ) -> BoxFuture<'a, Result<(), ToolError>> {
        Box::pin(async move {
            self.current().await?;
            let owner = self.access.owner().map_err(ToolError::Failed)?;
            owner
                .scoped_session(context.scope(), session_id)
                .await
                .map(|_| ())
                .map_err(|e| {
                    ToolError::Failed(crate::owner::session_tools::humanize_agent_error(e))
                })
        })
    }
    fn render_session_resource<'a>(
        &'a self,
        session_id: &'a str,
        through: Option<u64>,
        before: Option<&'a str>,
        context: &'a Context,
    ) -> BoxFuture<'a, Result<(String, Option<u64>), ToolError>> {
        Box::pin(async move {
            self.current().await?;
            let owner = self.access.owner().map_err(ToolError::Failed)?;
            owner
                .render_session_markdown(session_id, through, before, None, context.scope())
                .await
                .map_err(ToolError::Failed)
        })
    }
    fn read_external_history<'a>(
        &'a self,
        task_id: &'a str,
        request: &'a maka_agent_facts::read::ReadRequest,
        budget: usize,
        context: &'a Context,
    ) -> BoxFuture<'a, Result<maka_agent_facts::read::ReadPage, ToolError>> {
        Box::pin(async move {
            self.read_external_history_page(task_id, request, budget, &context.scope().cancellation)
                .await
        })
    }
}

impl BoundCall {
    pub(crate) async fn read_external_history_page(
        &self,
        task_id: &str,
        request: &maka_agent_facts::read::ReadRequest,
        budget: usize,
        cancellation: &CancellationToken,
    ) -> Result<maka_agent_facts::read::ReadPage, ToolError> {
        let requested_task = uuid::Uuid::parse_str(task_id)
            .ok()
            .and_then(|id| ExternalTaskId::try_from(id).ok())
            .ok_or_else(|| ToolError::Failed("Invalid external history task ID".into()))?;
        let caller_task = match &self.call.call.origin {
            ToolOrigin::External { task, .. } => Some(*task),
            ToolOrigin::CodeMode {
                owner: maka_agent_facts::cells::CellOwner::External { run, key },
                ..
            }
            | ToolOrigin::CodeCell {
                owner: maka_agent_facts::cells::CellOwner::External { run, key },
                ..
            } if *run == self.call.execution.run_id => Some(key.task),
            _ => None,
        };
        match caller_task {
            None => {
                return Err(ToolError::Failed(
                    "External canonical history is only readable by an active external task".into(),
                ));
            }
            Some(task) if task != requested_task => {
                return Err(ToolError::Failed(
                    "External canonical history belongs to another task".into(),
                ));
            }
            Some(_) => {}
        }
        self.current().await?;
        self.access.check_live_external_task(requested_task).await?;
        let snapshot = self
            .access
            .external_history_snapshot(requested_task)
            .ok_or_else(|| {
                ToolError::Failed(
                    "External canonical history resource is not active for this task".into(),
                )
            })?;
        let owner = self.access.owner().map_err(ToolError::Failed)?;
        let data = owner
            .store
            .data_writer_for_work(
                self.access.custody().as_ref(),
                &self.call.execution.session_id,
            )
            .map_err(|error| ToolError::Failed(error.to_string()))?;
        let state = owner
            .durable
            .with_data_writer(data)
            .map_err(|error| ToolError::Failed(error.to_string()))?;
        let history = state.session_history(
            self.access.spec().owner.clone(),
            self.call.execution.session_id.clone(),
        );
        let exclude_memory_tools = self.access.spec().memory_admission
            == maka_agent_facts::memory::MemoryAdmission::Excluded;
        if cancellation.is_cancelled() {
            return Err(ToolError::Failed("agent_history_cancelled".into()));
        }
        let resume = snapshot.select_resume(request);
        let mut active_stream = tokio::select! {
            biased;
            () = cancellation.cancelled() => {
                return Err(ToolError::Failed("agent_history_cancelled".into()));
            }
            guard = snapshot.active_stream().lock() => guard,
        };
        if cancellation.is_cancelled() {
            return Err(ToolError::Failed("agent_history_cancelled".into()));
        }
        let output = crate::service::history::readable_context_page(
            &history,
            &snapshot.cut,
            snapshot.after_run,
            exclude_memory_tools,
            request,
            budget,
            &snapshot.digest,
            &resume,
            &mut active_stream,
            cancellation,
        )
        .await
        .map_err(ToolError::Failed)?;
        drop(active_stream);
        if cancellation.is_cancelled() {
            return Err(ToolError::Failed("agent_history_cancelled".into()));
        }
        snapshot.record_progress(
            output.next_resume,
            output.result.start_utf16,
            output.result.end_utf16,
            output.result.reached_eof,
        );
        Ok(output.result.page)
    }
}
struct RetainedPreview {
    access: std::sync::Weak<RunAccess>,
    execution: ExecutionIdentity,
    basis: PermissionBasis,
    tool: String,
}
impl RetainedPreview {
    fn access(&self) -> Result<Arc<RunAccess>, ToolError> {
        self.access
            .upgrade()
            .ok_or_else(|| ToolError::Failed("Computer preview Run retired".into()))
    }
}
impl ComputerPreviewAccess for RetainedPreview {
    fn execution(&self) -> &ExecutionIdentity {
        &self.execution
    }
    fn permission_basis(&self) -> PermissionBasis {
        self.basis
    }
    fn current(&self) -> BoxFuture<'_, Result<ResolvedConfiguration, ToolError>> {
        Box::pin(async move {
            let access = self.access()?;
            match access
                ._work
                .session_retirement(&self.execution.session_id)
                .await
            {
                Ok(None) => {}
                Ok(Some(_)) => {
                    return Err(ToolError::Failed("Computer preview Session retired".into()));
                }
                Err(maka_event_log::StoreError::ConnectionClosed)
                    if matches!(
                        access._work.work_custody(),
                        Err(maka_event_log::StoreError::ConnectionClosed)
                    ) =>
                {
                    return Err(ToolError::Failed("Computer preview Run retired".into()));
                }
                Err(error) => return Err(ToolError::Persistence(error.to_string())),
            }
            let current = access.live_configuration().await?;
            if current.permission_basis() != self.basis || !current.allows_tool(&self.tool) {
                return Err(ToolError::Failed(
                    "Computer preview permission boundary changed".into(),
                ));
            }
            Ok(current)
        })
    }
    fn granted<'a>(
        &'a self,
        target: &'a maka_agent_facts::interaction::GrantTarget,
    ) -> BoxFuture<'a, Result<(), ToolError>> {
        Box::pin(async move {
            let access = self.access()?;
            let grant = access
                .owner()
                .map_err(ToolError::Failed)?
                .durable
                .interactions()
                .client_capability_grant(&self.execution.session_id, target)
                .await
                .map_err(|e| ToolError::Persistence(e.to_string()))?;
            if grant.is_none_or(|grant| grant.basis != Some(self.basis)) {
                return Err(ToolError::Failed(
                    "Computer preview grant missing or revoked".into(),
                ));
            }
            Ok(())
        })
    }
}

struct RetainedAudioPolicy {
    session: maka_event_log::root_store::SessionStore,
    basis: PermissionBasis,
    tool: String,
    stopping: CancellationToken,
}
impl maka_agent_authority::computer::SessionAudioRetention for RetainedAudioPolicy {
    fn current(&self) -> BoxFuture<'_, Result<bool, ToolError>> {
        Box::pin(async move {
            if self.stopping.is_cancelled() {
                return Ok(false);
            }
            let session = match self
                .session
                .get::<maka_agent_api::session::StoredSessionConfiguration>()
                .await
            {
                Ok(Some(session)) if !session.archived => session,
                Ok(_) | Err(maka_event_log::StoreError::ConnectionClosed) => return Ok(false),
                Err(error) => return Err(ToolError::Persistence(error.to_string())),
            };
            if self
                .session
                .session_retirement(self.session.id())
                .await
                .map_err(|error| ToolError::Persistence(error.to_string()))?
                .is_some()
            {
                return Ok(false);
            }
            let configuration = maka_agent_authority::permissions::resolve_session(session)
                .map_err(|error| ToolError::Persistence(error.to_string()))?
                .configuration;
            Ok(configuration.permission_basis() == self.basis
                && configuration.allows_tool(&self.tool))
        })
    }
}
async fn wait_for_confirmation(
    chat: impl Future<Output = Result<InteractionOutcome, &'static str>>,
    pill: impl Future<Output = ConfirmOutcome>,
    commit: impl AsyncFnOnce(InteractionOutcome) -> Result<InteractionOutcome, ToolError>,
    cancel: &CancellationToken,
) -> Result<Option<InteractionOutcome>, ToolError> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Ok(None),
        _ = tokio::time::sleep(std::time::Duration::from_secs(60)) => Ok(None),
        outcome = chat => outcome.map(Some).map_err(|error| ToolError::Failed(error.into())),
        click @ (ConfirmOutcome::Allowed | ConfirmOutcome::Cancelled) = pill => {
            let decision = if click == ConfirmOutcome::Allowed { Decision::Allow } else { Decision::Deny };
            commit(InteractionOutcome::ServiceApprovalDecision { decision, committed_at: now() }).await.map(Some)
        }
    }
}

impl ComputerAccess for BoundCall {
    fn confirm_action<'a>(
        &'a self,
        surface: &'a maka_computer_use::cursor::Confirmation,
        prompt: maka_computer_use::ConfirmPrompt,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<bool, ToolError>> {
        Box::pin(async move {
            use maka_agent_authority::interaction_wait::{wait, withdraw};
            let owner = self.access.owner().map_err(ToolError::Failed)?;
            let session = &self.call.execution.session_id;
            let through = owner
                .durable
                .session_history(owner.run_owner(), session.clone())
                .capture()
                .await
                .map_err(|e| ToolError::Persistence(e.to_string()))?
                .through_sequence;
            let record = self
                .establish(&InteractionRecord {
                    execution: self.call.execution.clone(),
                    request_id: format!("computer_{}", Uuid::new_v4().simple()),
                    created_at: now(),
                    outcome: None,
                    request: InteractionRequest::ServiceApproval {
                        tool_use_id: self.call.tool_use_id(),
                        tool_name: self.tool.clone(),
                        service: prompt.detail.clone(),
                        method: prompt.title.clone(),
                        binding: self.call.operation_id.to_string(),
                        through,
                    },
                })
                .await
                .map_err(ToolError::Persistence)?;
            let result = wait_for_confirmation(
                wait(self, &record, cancel),
                surface.show(prompt),
                async |outcome| {
                    let committed = owner
                        .durable
                        .interactions()
                        .commit_outcome(session, &record.request_id, outcome)
                        .await
                        .map_err(|e| ToolError::Persistence(e.to_string()))?;
                    self.settled(&committed);
                    committed
                        .outcome
                        .ok_or_else(|| ToolError::Persistence("interaction_outcome_missing".into()))
                },
                cancel,
            )
            .await;
            match result {
                Ok(Some(InteractionOutcome::ServiceApprovalDecision {
                    decision: Decision::Allow,
                    ..
                })) => Ok(!cancel.is_cancelled()),
                Ok(Some(_)) => Ok(false),
                other => {
                    withdraw(self, &record)
                        .await
                        .map_err(|e| ToolError::Persistence(e.into()))?;
                    other.map(|_| false)
                }
            }
        })
    }

    fn assess_risk<'a>(
        &'a self,
        evidence: maka_agent_authority::computer::ComputerRiskEvidence<'a>,
        context: &'a Context,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<f64>, ToolError>> {
        Box::pin(async move {
            let owner = self.access.owner().map_err(ToolError::Failed)?;
            tokio::select! {
                biased;
                _ = self.cancellation.cancelled() => Err(ToolError::Failed("Computer call stopped".into())),
                score = owner.assess_computer_risk(evidence, context.scope(), cancel) => score,
            }
        })
    }

    fn sample<'a>(
        &'a self,
        input: maka_agent_api::contract::SampleInput,
        pictures: Vec<Vec<u8>>,
        attempt: std::num::NonZeroU32,
        text: Arc<dyn Fn(&str) + std::marker::Send + Sync>,
        context: &'a Context,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<maka_agent_api::contract::SampleOutput, ToolError>> {
        Box::pin(async move {
            let owner = self.access.owner().map_err(ToolError::Failed)?;
            let original = self
                .host_original
                .get()
                .ok_or_else(|| ToolError::Failed("Computer call has no bound original".into()))?;
            let dispatch = context
                .operation_scope()
                .filter(|scope| scope.reference() == original)
                .ok_or_else(|| {
                    ToolError::Failed("Original native dispatch proof unavailable".into())
                })?
                .clone();
            let spec = self.access.spec();
            let descriptor = script_model(&spec.backend)?;
            let accepted = owner
                .durable
                .content(self.call.execution.run_id, descriptor.clone())
                .await
                .map_err(|error| ToolError::Failed(error.to_string()))
                .and_then(|bytes| {
                    crate::model::AcceptedModel::from_backend(&spec.backend, &bytes)
                        .map_err(|error| ToolError::Failed(error.to_string()))
                })?;
            let scope = context.scope().with_child_cancellation()?;
            let stop = scope.cancellation.clone();
            let input = maka_agent_api::contract::SampleInput {
                session_id: Some(self.call.execution.session_id.clone()),
                model: Some(accepted.selection()),
                thinking_level: Some(maka_agent_api::contract::SampleThinking::Least),
                ..input
            };
            let sample = owner.sample(
                input,
                pictures,
                &scope,
                original,
                dispatch,
                Some(attempt),
                move |chunk| text(chunk),
            );
            tokio::pin!(sample);
            let output = tokio::select! {
                biased;
                output = &mut sample => output,
                _ = cancel.cancelled() => {
                    stop.cancel();
                    sample.await
                }
                _ = self.cancellation.cancelled() => {
                    stop.cancel();
                    sample.await
                }
            };
            output.map_err(ToolError::Failed)
        })
    }

    fn run_current(&self) -> BoxFuture<'_, Result<(), ToolError>> {
        Box::pin(async move {
            self.access.fresh().await.map_err(ToolError::Failed)?;
            Ok(())
        })
    }
    fn retain_preview<'a>(
        &'a self,
        basis: &'a PermissionBasis,
    ) -> BoxFuture<'a, Result<Arc<dyn ComputerPreviewAccess>, ToolError>> {
        Box::pin(async move {
            let current = self.current().await?;
            if current.permission_basis() != *basis || self.host_original.get().is_none() {
                return Err(ToolError::Failed(
                    "Computer preview requires its admitted Host original".into(),
                ));
            }
            let retained: Arc<dyn ComputerPreviewAccess> = Arc::new(RetainedPreview {
                access: Arc::downgrade(&self.access),
                execution: self.call.execution.clone(),
                basis: *basis,
                tool: self.tool.clone(),
            });
            retained.current().await?;
            Ok(retained)
        })
    }
    fn file_sandbox_floor(&self) -> BoxFuture<'_, Result<maka_sandbox::Sandbox, ToolError>> {
        Box::pin(self.access.sandbox_floor(&self.call.call.origin))
    }

    fn session_audio_retention<'a>(
        &'a self,
        basis: &'a PermissionBasis,
    ) -> BoxFuture<
        'a,
        Result<Arc<dyn maka_agent_authority::computer::SessionAudioRetention>, ToolError>,
    > {
        Box::pin(async move {
            let current = self.current().await?;
            if current.permission_basis() != *basis || self.host_original.get().is_none() {
                return Err(ToolError::Failed(
                    "Audio output lost its admitted original permission boundary".into(),
                ));
            }
            let owner = self.access.owner().map_err(ToolError::Failed)?;
            let session = owner
                .store
                .session(&self.call.execution.session_id)
                .await
                .map_err(|error| ToolError::Persistence(error.to_string()))?;
            // This handle is deliberately not derived from the Run work lease.
            let retained: Arc<dyn maka_agent_authority::computer::SessionAudioRetention> =
                Arc::new(RetainedAudioPolicy {
                    session,
                    basis: *basis,
                    tool: self.tool.clone(),
                    stopping: owner.stop.clone(),
                });
            Ok(retained)
        })
    }
    fn boundary(&self) -> BoxFuture<'_, Result<Boundary, ToolError>> {
        Box::pin(async move {
            let current = self.current().await?;
            let origin = if current.workspace.worktree.is_some() {
                maka_sandbox::workspace::WorkspaceOrigin::Allocated
            } else {
                maka_sandbox::workspace::WorkspaceOrigin::Selected
            };
            let mode = match current.permissions.access {
                WorkspaceAccess::ReadOnly => maka_sandbox::Mode::ReadOnly,
                WorkspaceAccess::WorkspaceWrite => maka_sandbox::Mode::WorkspaceWrite,
                WorkspaceAccess::DangerFullAccess => maka_sandbox::Mode::DangerFullAccess,
            };
            Ok(Boundary::Session {
                boundary: SessionBoundary {
                    workspace_origin: origin,
                    session_id: self.call.execution.session_id.clone(),
                    boundary_revision: current.boundary_revision,
                    sandbox_mode: mode,
                    approval_policy: if current.permissions.request_permissions {
                        maka_sandbox::Approval::OnRequest
                    } else {
                        maka_sandbox::Approval::Never
                    },
                    cwd: current.workspace.path,
                },
            })
        })
    }
    fn client_grant<'a>(
        &'a self,
        target: &'a maka_agent_facts::interaction::GrantTarget,
    ) -> BoxFuture<'a, Result<Option<SessionGrant>, ToolError>> {
        Box::pin(async move {
            self.current().await?;
            self.access
                .owner()
                .map_err(ToolError::Failed)?
                .durable
                .interactions()
                .client_capability_grant(&self.call.execution.session_id, target)
                .await
                .map_err(|e| ToolError::Persistence(e.to_string()))
        })
    }
    fn system_permission_observed<'a>(
        &'a self,
        request: &'a str,
        grants: Vec<SystemPermissionGrant>,
    ) -> BoxFuture<'a, Result<InteractionRecord, ToolError>> {
        Box::pin(async move {
            let record = self
                .read(request)
                .await
                .map_err(ToolError::Persistence)?
                .ok_or_else(|| ToolError::Failed("System permission request missing".into()))?;
            let InteractionRequest::SystemPermission {
                tool_use_id,
                grants: expected,
                ..
            } = &record.request
            else {
                return Err(ToolError::Failed("Not a system permission request".into()));
            };
            if *tool_use_id != self.call.tool_use_id()
                || expected.len() != grants.len()
                || !expected.iter().all(|g| grants.contains(g))
            {
                return Err(ToolError::Failed(
                    "System permission observation differs from original request".into(),
                ));
            }
            self.access
                .owner()
                .map_err(ToolError::Failed)?
                .durable
                .interactions()
                .commit_outcome(
                    &self.call.execution.session_id,
                    request,
                    InteractionOutcome::SystemPermissionGranted {
                        committed_at: now(),
                    },
                )
                .await
                .map_err(|e| ToolError::Persistence(e.to_string()))
        })
    }
    fn prepare_artifact<'a>(
        &'a self,
        original: &'a RecoveryRef,
        artifact: Artifact,
        bytes: Vec<u8>,
    ) -> BoxFuture<'a, Result<maka_event_log::root_store::DataChange, ToolError>> {
        Box::pin(async move {
            if artifact.session_id != self.call.execution.session_id
                || artifact.turn_id != self.call.execution.turn_id
            {
                return Err(ToolError::Failed(
                    "Computer artifact differs from original producer".into(),
                ));
            }
            let provenance = ContentBlob::json(&serde_json::json!({
                "kind": "computer_output",
                "execution": self.call.execution,
                "call": self.call.call,
                "operationId": self.call.operation_id,
                "original": original,
            }))
            .map_err(|e| ToolError::Persistence(e.to_string()))?;
            let owner = self.access.owner().map_err(ToolError::Failed)?;
            Ok(ArtifactStore::new(
                owner
                    .store
                    .data_writer_for_work(
                        self.access.custody.as_ref(),
                        &self.call.execution.session_id,
                    )
                    .map_err(|e| ToolError::Persistence(e.to_string()))?,
            )
            .prepare_register(SessionArtifactWrite::new(
                SessionScope {
                    owner: self.access.spec.owner.clone(),
                    session: self.call.execution.session_id.clone(),
                },
                owner.operation_id(original),
                artifact,
                bytes,
                provenance,
            )))
        })
    }
}

/// The model that this run was admitted with, which is the only one Bakadive may ask: the
/// request carries what the screen shows. A run of an external agent has no such model, and
/// neither the default model nor a later choice of the Session stands in for it.
fn script_model(
    backend: &maka_agent_facts::durable::BackendSpec,
) -> Result<&maka_agent_facts::durable::ContentRef, ToolError> {
    match backend {
        maka_agent_facts::durable::BackendSpec::Model { descriptor, .. } => Ok(descriptor),
        _ => Err(ToolError::Failed(
            "Bakadive takes its script from the model of its own run, and this run has none: use Desktop instead"
                .into(),
        )),
    }
}

#[cfg(test)]
mod script_model_tests {
    use super::script_model;
    use maka_agent_facts::{
        durable::{BackendSpec, ContentRef},
        executor::{Selection, Settings},
    };

    #[test]
    fn a_run_of_an_external_agent_gives_bakadive_no_model() {
        let descriptor = ContentRef {
            digest: String::new(),
            bytes: 0,
        };
        let external = BackendSpec::Executor {
            selection: Selection {
                host_root_id: None,
                executor: "claude-code".into(),
                settings: Settings {
                    model: None,
                    thinking_level: None,
                    runtime: None,
                },
            },
            descriptor,
        };
        for backend in [external, BackendSpec::Historical {}] {
            let refused = script_model(&backend).unwrap_err().to_string();
            assert!(refused.contains("use Desktop instead"), "{refused}");
        }
    }
}

#[cfg(test)]
mod confirmation_tests {
    use super::*;
    use std::future::{pending, ready};
    use tokio::sync::oneshot;

    fn answer(decision: Decision) -> InteractionOutcome {
        InteractionOutcome::ServiceApprovalDecision {
            decision,
            committed_at: 123,
        }
    }

    #[tokio::test]
    async fn a_click_submits_a_service_decision_and_uses_the_committed_winner() {
        for (click, expected, winner) in [
            (ConfirmOutcome::Allowed, Decision::Allow, Decision::Allow),
            (ConfirmOutcome::Cancelled, Decision::Deny, Decision::Deny),
            (ConfirmOutcome::Allowed, Decision::Allow, Decision::Deny),
        ] {
            let (tx, rx) = oneshot::channel();
            let result = wait_for_confirmation(
                pending(),
                ready(click),
                async move |outcome| {
                    tx.send(outcome).unwrap();
                    Ok(answer(winner))
                },
                &CancellationToken::new(),
            )
            .await
            .unwrap();
            let InteractionOutcome::ServiceApprovalDecision { decision, .. } = rx.await.unwrap()
            else {
                panic!("expected a service approval decision");
            };
            assert_eq!(decision, expected);
            assert_eq!(result, Some(answer(winner)));
        }
    }

    #[tokio::test]
    async fn a_dismissed_panel_leaves_chat_pending() {
        let (tx, rx) = oneshot::channel();
        let stop = CancellationToken::new();
        let waiting = wait_for_confirmation(
            async { Ok(rx.await.unwrap()) },
            ready(ConfirmOutcome::Dismissed),
            async |_| panic!("dismissal cannot answer"),
            &stop,
        );
        tokio::pin!(waiting);
        assert!(futures_util::poll!(&mut waiting).is_pending());
        tx.send(answer(Decision::Deny)).unwrap();
        assert_eq!(waiting.await.unwrap(), Some(answer(Decision::Deny)));
    }

    #[tokio::test(start_paused = true)]
    async fn chat_stop_and_timeout_close_the_display_channel() {
        for event in ["chat", "stop", "timeout"] {
            let stop = CancellationToken::new();
            let (chat, answer_rx) = oneshot::channel();
            let (pill, click_rx) = oneshot::channel();
            let waiting = wait_for_confirmation(
                async { Ok(answer_rx.await.unwrap()) },
                async { click_rx.await.unwrap() },
                async |_| panic!("no click"),
                &stop,
            );
            tokio::pin!(waiting);
            assert!(futures_util::poll!(&mut waiting).is_pending());
            assert!(!pill.is_closed());
            let expected = match event {
                "chat" => {
                    chat.send(answer(Decision::Allow)).unwrap();
                    Some(answer(Decision::Allow))
                }
                "stop" => {
                    stop.cancel();
                    None
                }
                _ => {
                    tokio::time::advance(std::time::Duration::from_secs(59)).await;
                    assert!(futures_util::poll!(&mut waiting).is_pending());
                    tokio::time::advance(std::time::Duration::from_secs(1)).await;
                    None
                }
            };
            assert_eq!(
                futures_util::poll!(&mut waiting).map(Result::unwrap),
                std::task::Poll::Ready(expected)
            );
            assert!(pill.is_closed());
        }
    }
}
