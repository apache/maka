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

mod automatic;
mod automatic_controls;
mod conversation;
mod extraction;
mod workflow;

use super::*;
use maka_agent_state::memory as stored;
use maka_capabilities::call::{Identity, Scope};
use maka_plugin_core::operation::RecoveryRef;
use workflow::{ExtractionAuthority, ExtractionStage};

use maka_event_log::{StoreError, connection::BoxFuture};
use maka_fs_tools::workspace::project as filesystem;
use stored::automatic::{CheckpointMemoryAuthority, CheckpointMemoryPolicy};

pub(super) struct CheckpointPolicy(pub(super) Arc<maka_config::ConfigurationStore>);

impl CheckpointMemoryPolicy for CheckpointPolicy {
    fn acquire(&self) -> BoxFuture<'_, Result<CheckpointMemoryAuthority, StoreError>> {
        Box::pin(async {
            let authority = self
                .0
                .memory_authority()
                .await
                .map_err(std::io::Error::other)?;
            Ok(CheckpointMemoryAuthority {
                enabled_epoch: authority.enabled.then_some(authority.epoch),
                guard: Arc::new(authority),
            })
        })
    }
}

fn management(scope: &Scope) -> Result<(), String> {
    if !matches!(scope.identity, Identity::Native | Identity::Remote { .. }) {
        return Err("agent_memory_user_management_required".into());
    }
    Ok(())
}

struct MemoryProject {
    path: std::path::PathBuf,
    directory: cap_std::fs::Dir,
}

impl MemoryProject {
    fn location(&self) -> Result<String, String> {
        let resolved = filesystem::resolve_selected_sync(&self.path).map_err(|e| e.to_string())?;
        if resolved.path != self.path
            || !resolved
                .observation
                .matches(&self.directory)
                .map_err(|e| e.to_string())?
        {
            return Err("agent_memory_workspace_changed".into());
        }
        resolved.identity().map_err(|e| e.to_string())
    }

    fn verify(&self, expected: &str) -> Result<(), String> {
        if self.location()? != expected {
            return Err("agent_memory_workspace_changed".into());
        }
        Ok(())
    }

    async fn verify_location(self: &Arc<Self>, expected: &str) -> Result<(), String> {
        let project = self.clone();
        let expected = expected.to_owned();
        tokio::task::spawn_blocking(move || project.verify(&expected))
            .await
            .map_err(|e| e.to_string())?
    }
}

struct MemoryGeneration {
    resolution: MemoryResolution,
    origin: MemoryGenerationOrigin,
    system: String,
    prompt: String,
    attempt: u32,
    authority: Option<Arc<ExtractionAuthority>>,
}

#[derive(Clone)]
enum MemoryGenerationOrigin {
    Application {
        reference: Box<RecoveryRef>,
        dispatch: Box<maka_event_log::applications::operations::OperationDispatchScope>,
    },
    Automatic {
        execution: ExecutionIdentity,
        operation: Uuid,
        claim_attempt: u32,
    },
}

impl MemoryGenerationOrigin {
    fn application(
        reference: RecoveryRef,
        dispatch: maka_event_log::applications::operations::OperationDispatchScope,
    ) -> Self {
        Self::Application {
            reference: Box::new(reference),
            dispatch: Box::new(dispatch),
        }
    }

    fn operation(&self) -> Uuid {
        match self {
            Self::Application { reference, .. } => reference.operation,
            Self::Automatic { operation, .. } => *operation,
        }
    }
}

const MEMORY_REPLY_TOKENS: u64 = 8192;

fn memory_input_limit(
    context: Option<&maka_agent_facts::context::ModelRequestContext>,
    admitted: Option<u64>,
) -> u64 {
    // An unadvertised window still needs a finite per-stage token budget.
    maka_agent_facts::context::effective_input_limit(
        context.and_then(|c| c.model_context_window),
        context.and_then(|c| c.context_window),
    )
    .or(admitted)
    .unwrap_or(MEMORY_REPLY_TOKENS)
}

fn visible_reply_limit(
    prompt: u64,
    input: Option<u64>,
    total: Option<u64>,
    thinking: u64,
    output: Option<u64>,
) -> Result<u64, String> {
    let available = total.map_or(u64::MAX, |window| {
        window.saturating_sub(prompt).saturating_sub(thinking)
    });
    let visible = available
        .min(output.unwrap_or(u64::MAX))
        .min(MEMORY_REPLY_TOKENS);
    if visible == 0 || input.is_some_and(|limit| prompt > limit) {
        return Err(
            "memory request exceeds the selected model input window; select a smaller range".into(),
        );
    }
    Ok(visible)
}

impl Owner {
    pub(super) fn check_pinned_model(
        &self,
        session: &str,
        basis: &CapturedRun,
    ) -> Result<(), String> {
        if let (Some(memory), Some(model)) = (&basis.memory, &basis.model) {
            let catalog = self.selected_tools(session, basis, model.editing_tools)?;
            let tokens = self.tool_catalog.fixed_schema_tokens(
                model,
                basis.tool_discovery,
                catalog.definitions(),
            );
            memory.check_admitted_window(model.input_limit, basis.behavior.as_ref(), tokens)?;
        }
        Ok(())
    }

    pub(super) fn memory_admission(
        &self,
        configuration: &ResolvedConfiguration,
        user_run: bool,
        policy: &RuntimePolicySnapshot,
    ) -> maka_agent_facts::memory::MemoryAdmission {
        use maka_agent_facts::memory::MemoryAdmission;
        if !user_run
            || configuration.incognito
            || configuration.parent_session_id.is_some()
            || configuration.tools.is_some()
        {
            return MemoryAdmission::Excluded;
        }
        if !policy.policy.memory.enabled || !policy.policy.memory.agent_read_enabled {
            return MemoryAdmission::Disabled;
        }
        MemoryAdmission::Enabled
    }

    pub(super) async fn admit_memory(
        &self,
        session: &str,
        configuration: &ResolvedConfiguration,
        user_run: bool,
        policy: &RuntimePolicySnapshot,
    ) -> Result<
        (
            maka_agent_facts::memory::MemoryAdmission,
            Option<Arc<MemoryProjection>>,
        ),
        String,
    > {
        let admission = self.memory_admission(configuration, user_run, policy);
        let memory = if admission == maka_agent_facts::memory::MemoryAdmission::Enabled {
            self.capture_pinned(session, configuration, policy.revision)
                .await?
        } else {
            None
        };
        Ok((admission, memory))
    }

    pub(super) async fn capture_pinned(
        &self,
        session: &str,
        configuration: &ResolvedConfiguration,
        policy_revision: u64,
    ) -> Result<Option<Arc<MemoryProjection>>, String> {
        let capture = self
            .pin_capture(session, configuration, policy_revision)
            .await?;
        self.store
            .data_writer()
            .map_err(|e| e.to_string())?
            .query(capture)
            .await
            .map(|memory| memory.map(Arc::new))
            .map_err(|e| e.to_string())
    }

    pub(super) async fn pin_capture(
        &self,
        session: &str,
        configuration: &ResolvedConfiguration,
        policy_revision: u64,
    ) -> Result<stored::pinned::ProjectionCapture, String> {
        Ok(stored::pinned::ProjectionCapture {
            scopes: stored::pinned::Capture {
                project: self.project_memory_scope(session, configuration).await?,
                personal: self.memory_scope(MemoryScope::Personal).await?,
                at: now() as i64,
            },
            policy_revision,
        })
    }

    pub(crate) async fn loaded_memories(
        self: &Arc<Self>,
        input: LoadedMemoriesRead,
        scope: &Scope,
    ) -> Result<Vec<LoadedMemory>, String> {
        management(scope)?;
        self.resource_work(scope, move |owner, _| {
            Box::pin(async move {
                owner.session(&input.session_id).await?;
                let source = owner
                    .durable
                    .session_history(owner.run_owner(), input.session_id)
                    .run_source(input.run_id)
                    .await
                    .map_err(|e| e.to_string())?;
                let Some(reference) = source.spec.memory_projection else {
                    return Ok(Vec::new());
                };
                let projection: MemoryProjection = owner
                    .run_content(source.run, &reference)
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(projection
                    .entries
                    .into_iter()
                    .map(|entry| entry.loaded)
                    .collect())
            })
        })
        .await
    }

    pub(crate) fn memory_data(
        &self,
        scope: &Scope,
    ) -> Result<maka_event_log::root_store::DataWriter, String> {
        if let Some(execution) = scope.identity.agent() {
            self.store.data_writer_for_work(
                scope
                    .work_custody()
                    .ok_or("agent_work_unavailable")?
                    .as_ref(),
                &execution.session_id,
            )
        } else {
            self.store.data_writer()
        }
        .map_err(|e| e.to_string())
    }
    pub(crate) async fn memory_source(
        self: &Arc<Self>,
        selection: MemorySourceSelection,
        scope: &Scope,
    ) -> Result<MemoryEvidenceReference, String> {
        management(scope)?;
        self.resource_work(scope, move |owner, _| {
            Box::pin(async move {
                let scope = owner
                    .memory_scope(MemoryScope::Project {
                        session_id: selection.session_id.clone(),
                    })
                    .await?;
                let data = owner.store.data_writer().map_err(|e| e.to_string())?;
                maka_agent_state::recall::ensure_session_caught_up(
                    &data,
                    &owner.run_owner(),
                    &selection.session_id,
                )
                .await
                .map_err(|e| e.to_string())?;
                data.query(stored::CaptureEvidence { scope, selection })
                    .await
                    .map_err(|e| e.to_string())
            })
        })
        .await
    }
    pub(crate) async fn pending_memory_targets(
        self: &Arc<Self>,
        input: MemoryRead,
        call: &Scope,
    ) -> Result<PendingMemoryTargets, String> {
        management(call)?;
        self.resource_work(call, move |owner, call| {
            Box::pin(async move {
                let scope = owner.memory_scope(input.scope).await?;
                owner
                    .memory_data(&call)?
                    .query(stored::pending::Targets {
                        scope,
                        id: input.id,
                    })
                    .await
                    .map_err(|e| e.to_string())
            })
        })
        .await
    }

    pub(crate) async fn resolve_pending_memory(
        self: &Arc<Self>,
        input: ResolvePendingMemory,
        operation: &RecoveryRef,
        call: &Scope,
    ) -> Result<NativeMutation<MemoryResult>, String> {
        management(call)?;
        let operation = operation.operation;
        self.resource_work(call, move |owner, call| {
            Box::pin(async move {
                let resolution = stored::pending::Resolve {
                    scope: owner.memory_scope(input.scope).await?,
                    id: input.id,
                    expected_revision: input.expected_revision,
                    decision: input.decision,
                    operation,
                    at: i64::try_from(now()).map_err(|e| e.to_string())?,
                };
                let change = owner
                    .memory_data(&call)?
                    .prepare_result(|_| Ok(resolution))
                    .map_err(|e| e.to_string())?;
                Ok(NativeMutation::Computed { change })
            })
        })
        .await
    }

    pub(crate) async fn memory_evidence(
        self: &Arc<Self>,
        input: MemoryEvidenceRead,
        scope: &Scope,
    ) -> Result<MemoryEvidencePage, String> {
        management(scope)?;
        if !(1..=100).contains(&input.limit) {
            return Err("agent_memory_page_limit".into());
        }
        self.resource_work(scope, move |owner, _| {
            Box::pin(async move {
                let scope = owner.memory_scope(input.scope).await?;
                let mut evidence = owner
                    .store
                    .data_writer()
                    .map_err(|e| e.to_string())?
                    .query(stored::Evidence {
                        scope,
                        id: input.id,
                        assertion: input.assertion,
                        after: input.after,
                        limit: input.limit + 1,
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                let next = if evidence.len() > input.limit as usize {
                    evidence.pop();
                    evidence.last().map(|e| e.id)
                } else {
                    None
                };
                Ok(MemoryEvidencePage { evidence, next })
            })
        })
        .await
    }
    pub(crate) async fn memory_history(
        self: &Arc<Self>,
        input: MemoryHistoryRead,
        scope: &Scope,
    ) -> Result<MemoryHistoryPage, String> {
        management(scope)?;
        if !(1..=100).contains(&input.limit) {
            return Err("agent_memory_page_limit".into());
        }
        self.resource_work(scope, move |owner, _| {
            Box::pin(async move {
                let scope = owner.memory_scope(input.scope).await?;
                let mut versions = owner
                    .store
                    .data_writer()
                    .map_err(|e| e.to_string())?
                    .query(stored::History {
                        scope,
                        id: input.id,
                        after: input.after,
                        limit: input.limit + 1,
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                let next = if versions.len() > input.limit as usize {
                    versions.pop();
                    versions.last().map(|r| r.revision)
                } else {
                    None
                };
                Ok(MemoryHistoryPage { versions, next })
            })
        })
        .await
    }

    pub(super) async fn memory_scope(
        &self,
        requested: MemoryScope,
    ) -> Result<stored::Scope, String> {
        Ok(self.observe_memory_scope(requested).await?.0)
    }

    async fn observe_memory_scope(
        &self,
        requested: MemoryScope,
    ) -> Result<(stored::Scope, Option<filesystem::ResolvedProject>), String> {
        match requested {
            MemoryScope::Personal => Ok((
                stored::Scope {
                    namespace: serde_json::to_string(&self.run_owner())
                        .map_err(|e| e.to_string())?,
                    location: "personal".into(),
                    binding: stored::ScopeBinding::Personal,
                },
                None,
            )),
            MemoryScope::Project { session_id } => {
                let session = self.session(&session_id).await?;
                let scope = self
                    .project_memory_scope(&session_id, &session.configuration)
                    .await?;
                Ok((scope, None))
            }
            MemoryScope::RegisteredProject { project_id, path } => {
                let (record, path, physical) = self
                    .project_selection(project_id, &path)
                    .await?
                    .ok_or("agent_project_unavailable")?;
                let scope = stored::Scope {
                    namespace: serde_json::to_string(&self.run_owner())
                        .map_err(|e| e.to_string())?,
                    location: physical.identity().map_err(|e| e.to_string())?,
                    binding: stored::ScopeBinding::RegisteredProject {
                        id: record.id,
                        identity: record.identity,
                        path,
                    },
                };
                Ok((scope, Some(physical)))
            }
        }
    }

    pub(super) async fn project_memory_scope(
        &self,
        session: &str,
        configuration: &ResolvedConfiguration,
    ) -> Result<stored::Scope, String> {
        Ok(self.observed_project_scope(session, configuration).await?.0)
    }

    async fn observed_project_scope(
        &self,
        session: &str,
        configuration: &ResolvedConfiguration,
    ) -> Result<(stored::Scope, MemoryProject), String> {
        let selected = configuration.workspace.clone();
        let managed = self.managed_worktrees.clone();
        let (project, location) = tokio::task::spawn_blocking(move || {
            let (path, directory, _) =
                workspace::open_workspace_observation_sync(&selected, &managed)?;
            let project = MemoryProject { path, directory };
            let location = project.location()?;
            Ok::<_, String>((project, location))
        })
        .await
        .map_err(|e| e.to_string())??;
        Ok((
            stored::Scope {
                namespace: serde_json::to_string(&self.run_owner()).map_err(|e| e.to_string())?,
                location,
                binding: stored::ScopeBinding::Session {
                    id: session.into(),
                    basis: configuration.permission_basis(),
                },
            },
            project,
        ))
    }

    pub(super) async fn memory_read_access_for_session(
        &self,
        caller_session_id: &str,
        requested: &MemoryScope,
    ) -> Result<(), String> {
        match requested {
            MemoryScope::Personal => {}
            MemoryScope::Project { session_id } if session_id == caller_session_id => {}
            _ => return Err("agent_memory_scope_denied".into()),
        }
        let policy = self
            .configuration
            .runtime_policy()
            .await
            .map_err(|e| e.to_string())?
            .policy
            .memory;
        if !policy.enabled || !policy.agent_read_enabled {
            return Err("agent_memory_read_disabled".into());
        }
        let session = self.session(caller_session_id).await?;
        if session.configuration.incognito {
            return Err("agent_memory_incognito".into());
        }
        if session.configuration.parent_session_id.is_some()
            || session.configuration.tools.is_some()
        {
            return Err("agent_memory_model_read_not_admitted".into());
        }
        Ok(())
    }

    pub(super) async fn memory_read_access(
        &self,
        scope: &Scope,
        requested: &MemoryScope,
    ) -> Result<(), String> {
        if let Some(execution) = scope.identity.agent() {
            let access = self.access_for_scope(scope).await?;
            self.memory_read_access_for_session(&execution.session_id, requested)
                .await?;
            if !matches!(
                access.spec().origin,
                maka_agent_facts::durable::RunOrigin::Local
            ) {
                return Err("agent_memory_model_read_not_admitted".into());
            }
            return Ok(());
        }
        management(scope)
    }

    pub(crate) async fn memories(
        self: &Arc<Self>,
        input: MemoriesRead,
        scope: &Scope,
    ) -> Result<MemoryPage, String> {
        self.memory_read_access(scope, &input.scope).await?;
        self.memory_records_page(input, stored::PageFilter::Active, scope)
            .await
    }

    pub(crate) async fn pending_memories(
        self: &Arc<Self>,
        input: MemoriesRead,
        scope: &Scope,
    ) -> Result<MemoryPage, String> {
        management(scope)?;
        self.memory_records_page(input, stored::PageFilter::Pending, scope)
            .await
    }

    pub(crate) async fn memory_section(
        self: &Arc<Self>,
        input: MemorySectionRead,
        scope: &Scope,
    ) -> Result<MemoryPage, String> {
        management(scope)?;
        self.memory_records_page(
            MemoriesRead {
                scope: input.scope,
                after: input.after,
                limit: input.limit,
            },
            stored::PageFilter::Section(input.section),
            scope,
        )
        .await
    }

    async fn memory_records_page(
        self: &Arc<Self>,
        input: MemoriesRead,
        filter: stored::PageFilter,
        scope: &Scope,
    ) -> Result<MemoryPage, String> {
        if !(1..=100).contains(&input.limit) {
            return Err("agent_memory_page_limit".into());
        }
        self.resource_work(scope, move |owner, call| {
            Box::pin(async move {
                owner.memory_read_access(&call, &input.scope).await?;
                let scope = owner.memory_scope(input.scope).await?;
                let mut records = owner
                    .memory_data(&call)?
                    .query(stored::Page {
                        scope,
                        filter,
                        after: input.after,
                        limit: input.limit + 1,
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                let next = if records.len() > input.limit as usize {
                    records.pop();
                    records.last().map(|r| r.id.clone())
                } else {
                    None
                };
                Ok(MemoryPage { records, next })
            })
        })
        .await
    }

    pub(crate) async fn memory(
        self: &Arc<Self>,
        input: MemoryRead,
        scope: &Scope,
    ) -> Result<Option<MemoryRecord>, String> {
        self.memory_read_access(scope, &input.scope).await?;
        self.resource_work(scope, move |owner, call| {
            Box::pin(async move {
                owner.memory_read_access(&call, &input.scope).await?;
                let scope = owner.memory_scope(input.scope).await?;
                let record = owner
                    .memory_data(&call)?
                    .query(stored::Read {
                        scope: scope.clone(),
                        id: input.id,
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(record)
            })
        })
        .await
    }
    pub(crate) async fn change_memory(
        self: &Arc<Self>,
        input: MemoryChange,
        operation: &RecoveryRef,
        scope: &Scope,
        dispatch: maka_event_log::applications::operations::OperationDispatchScope,
    ) -> Result<NativeMutation<MemoryResult>, String> {
        management(scope)?;
        let operation = operation.clone();
        self.resource_work(scope, move |owner, call| {
            Box::pin(async move {
                let request = ReconcileMemories {
                    scope: input.scope,
                    writes: vec![MemoryWrite {
                        edit: input.edit,
                        evidence: None,
                    }],
                    resolution: input.resolution,
                };
                match owner
                    .prepare_memory_resolution(request, &operation, &call, dispatch)
                    .await?
                {
                    Ok(commit) => {
                        let writer = owner.memory_data(&call)?;
                        let change = writer
                            .prepare_result(|_| Ok(stored::resolution::SingleCommit(commit)))
                            .map_err(|e| e.to_string())?;
                        Ok(NativeMutation::Computed { change })
                    }
                    Err(reason) => Ok(NativeMutation::Returned(MemoryResult::Retryable { reason })),
                }
            })
        })
        .await
    }
    pub(crate) async fn reconcile_memories(
        self: &Arc<Self>,
        input: ReconcileMemories,
        operation: &RecoveryRef,
        scope: &Scope,
        dispatch: maka_event_log::applications::operations::OperationDispatchScope,
    ) -> Result<NativeMutation<MemoryBatchResult>, String> {
        management(scope)?;
        let operation = operation.clone();
        self.resource_work(scope, move |owner, call| {
            Box::pin(async move {
                match owner
                    .prepare_memory_resolution(input, &operation, &call, dispatch)
                    .await?
                {
                    Ok(commit) => {
                        let writer = owner.memory_data(&call)?;
                        let change = writer
                            .prepare_result(|_| Ok(commit))
                            .map_err(|e| e.to_string())?;
                        Ok(NativeMutation::Computed { change })
                    }
                    Err(reason) => Ok(NativeMutation::Returned(MemoryBatchResult::Retryable {
                        reason,
                    })),
                }
            })
        })
        .await
    }
    async fn prepare_memory_resolution(
        self: &Arc<Self>,
        input: ReconcileMemories,
        operation: &RecoveryRef,
        call: &Scope,
        dispatch: maka_event_log::applications::operations::OperationDispatchScope,
    ) -> Result<Result<stored::resolution::Commit, String>, String> {
        stored::resolution::validate(&input.writes).map_err(|e| e.to_string())?;
        let project = !matches!(&input.scope, MemoryScope::Personal);
        let (scope, observed) = self.observe_memory_scope(input.scope).await?;
        let mut source_scopes = Vec::new();
        for write in &input.writes {
            let reference = write.evidence.as_ref().or(match &write.edit {
                MemoryEdit::AddEvidence { reference, .. } => Some(reference),
                _ => None,
            });
            if let Some(reference) = reference {
                let source = self.session(&reference.session_id).await?;
                if source.configuration.incognito {
                    return Err("agent_memory_incognito_source".into());
                }
                let origin = self
                    .memory_scope(MemoryScope::Project {
                        session_id: reference.session_id.clone(),
                    })
                    .await?;
                if project && scope.location != origin.location {
                    return Err("agent_memory_evidence_scope".into());
                }
                source_scopes.push(origin);
            }
        }
        if let Some(resolution) = &input.resolution {
            let session = self.scoped_session(call, &resolution.session_id).await?;
            if session.configuration.incognito {
                return Err("agent_memory_incognito".into());
            }
            source_scopes.push(
                self.memory_scope(MemoryScope::Project {
                    session_id: resolution.session_id.clone(),
                })
                .await?,
            );
        }
        let writer = self.memory_data(call)?;
        if let Ok(expected_owner) =
            serde_json::from_str::<maka_agent_facts::durable::RunOwner>(&scope.namespace)
        {
            for write in &input.writes {
                let reference = write.evidence.as_ref().or(match &write.edit {
                    MemoryEdit::AddEvidence { reference, .. } => Some(reference),
                    _ => None,
                });
                if let Some(reference) = reference {
                    maka_agent_state::recall::ensure_session_caught_up_through(
                        &writer,
                        &expected_owner,
                        &reference.session_id,
                        Some(reference.sequence),
                        None,
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                }
            }
        }
        for attempt in 0..2 {
            let snapshot = writer
                .query(stored::resolution::Inspect {
                    scope: scope.clone(),
                    writes: input.writes.clone(),
                })
                .await
                .map_err(|e| e.to_string())?;
            let decisions = match snapshot.deterministic(&input.writes) {
                Some(decisions) => decisions,
                None => {
                    let Some(resolution) = input.resolution.clone() else {
                        return Ok(Err("semantic comparison requires resolution.sessionId and resolution.model".into()));
                    };
                    let prompt = serde_json::to_string(
                        &serde_json::json!({"writes":input.writes,"snapshot":snapshot}),
                    )
                    .map_err(|e| e.to_string())?;
                    let text = self
                        .generate_memory(
                            call,
                            MemoryGeneration {
                                resolution,
                                origin: MemoryGenerationOrigin::application(
                                    operation.clone(),
                                    dispatch.clone(),
                                ),
                                system: include_str!("memory/resolution-prompt.md").into(),
                                prompt,
                                attempt,
                                authority: None,
                            },
                        )
                        .await?;
                    extraction::parse_json(&text)
                        .map_err(|e| format!("invalid memory semantic response: {e}"))?
                }
            };
            let current = writer
                .query(stored::resolution::Inspect {
                    scope: scope.clone(),
                    writes: input.writes.clone(),
                })
                .await
                .map_err(|e| e.to_string())?;
            if current.revision != snapshot.revision {
                if attempt == 0 {
                    continue;
                }
                return Ok(Err(
                    "memory scope changed during both resolution attempts".into()
                ));
            }
            if let Some(project) = &observed
                && filesystem::resolve_selected(&project.path)
                    .await
                    .map_err(|e| e.to_string())?
                    != *project
            {
                return Err("agent_memory_workspace_changed".into());
            }
            return Ok(Ok(stored::resolution::Commit {
                scope,
                source_scopes,
                writes: input.writes,
                snapshot,
                decisions,
                operation: operation.operation,
                at: i64::try_from(now()).map_err(|e| e.to_string())?,
            }));
        }
        unreachable!()
    }

    async fn memory_model_source(
        &self,
        model: ModelSelection,
        session: String,
        authority: Option<&ExtractionAuthority>,
    ) -> Result<crate::model::Source, maka_agent_facts::tools::ToolError> {
        if let Some(accepted) = authority.and_then(ExtractionAuthority::automatic_model) {
            return crate::model::Source::restore(
                self.configuration.clone(),
                self.credentials.clone(),
                accepted.clone(),
                session,
                self.revision.clone(),
            )
            .map_err(auxiliary::failed);
        }
        let source = crate::model::Source::select(
            self.configuration.clone(),
            self.catalog.clone(),
            self.credentials.clone(),
            model,
            None,
            session,
            self.revision.clone(),
        )
        .await
        .map_err(auxiliary::failed)?;
        if let Some(authority) = authority {
            authority
                .authorize_route(&source.accepted)
                .map_err(auxiliary::failed)?;
        }
        Ok(source)
    }

    async fn generate_memory(
        self: &Arc<Self>,
        parent: &Scope,
        arguments: MemoryGeneration,
    ) -> Result<String, String> {
        let MemoryGeneration {
            resolution,
            origin,
            system,
            prompt,
            attempt,
            authority,
        } = arguments;
        let attempt_deadline = tokio::time::Instant::now() + Duration::from_secs(45);
        let deadline = authority
            .as_ref()
            .map_or(attempt_deadline, |a| a.deadline.min(attempt_deadline));
        use auxiliary::{failed, persistence};
        use futures_util::FutureExt;
        use maka_agent_facts::tools::ToolError;
        use maka_model::{ModelRequest, prompt::Message};

        let owned = maka_capabilities::call::Owned::new(parent.child().map_err(|e| e.to_string())?);
        let scope = owned.scope();
        let policy = self
            .configuration
            .runtime_policy()
            .await
            .map_err(|e| e.to_string())?;
        let language = self.resolve_language(&policy);
        let generation = async {
            self.check_memory_resolution(&scope, &resolution.session_id)
                .await?;
            let runs = self.runs.lock().await;
            if runs.closing {
                return Err(failed("Agent owner closing"));
            }
            let mut call_ticket = scope.resources.reserve().map_err(failed)?;
            let mut original_ticket = parent.resources.reserve().map_err(failed)?;
            let mut owner_ticket = self.auxiliary.resources.reserve().map_err(failed)?;
            let owner = self.clone();
            let scope = scope.clone();
            let session = resolution.session_id.clone();
            let model = resolution.model.clone();
            let (reply, result) = tokio::sync::oneshot::channel();
            self.workers.spawn(async move {
                call_ticket.start();
                original_ticket.start();
                owner_ticket.start();
                let result = std::panic::AssertUnwindSafe(async {
                    let cancellation = scope.cancellation.child_token();
                    let _cancel = cancellation.clone().drop_guard();
                    let operation = async {
                        let source = owner.memory_model_source(model, session.clone(), authority.as_deref()).await?;
                        let source = match &owner.pricing {
                            Some(pricing) => source.with_pricing(Arc::clone(pricing)),
                            None => source,
                        };
                        let prepared = source.capture_auxiliary().await.map_err(failed)?;
                        let messages = vec![
                            Message::System {
                                content: system,
                                provider_options: None,
                            },
                            Message::user(prompt),
                        ];
                        let context = prepared.context.as_ref();
                        let estimate = maka_agent_facts::context::measure::estimate(&messages);
                        let visible = visible_reply_limit(
                            estimate,
                            authority.as_ref().map(|_| memory_input_limit(context, source.accepted.input_limit)).or_else(|| context.and_then(|c| c.context_window)),
                            context.and_then(|c| c.model_context_window),
                            maka_providers::api::fixed_thinking_tokens(&prepared.options),
                            prepared.main_output_limit,
                        )
                        .map_err(failed)?;
                        if authority.as_ref().and_then(|a| a.automatic_budget()).is_some_and(|budget| estimate > budget) {
                            return Err(failed(workflow::AUTOMATIC_INPUT_EXCEEDED).into());
                        }
                        let quote = source.quote(&prepared).await.map_err(persistence)?;
                        owner.check_memory_resolution(&scope, &session).await?;
                        let execution = auxiliary::Execution::Prepared(auxiliary::IdleLease(Some(
                            owner
                                .auxiliary_lease(&scope, &session)
                                .await
                                .map_err(ToolError::from)?,
                        )));
                        let authorize_send = authority.map(|authority| {
                            Arc::new(move || {
                                let authority = Arc::clone(&authority);
                                Box::pin(async move {
                                    authority.check().await.map_err(maka_model::ModelError::LocalAuthorization)
                                }) as BoxFuture<'static, _>
                            }) as maka_model::SendAuthorization
                        });
                        let binding = source.accepted.binding.clone();
                        let purpose = maka_agent_facts::context::ModelPurpose::Main;
                        let admission = match origin {
                            MemoryGenerationOrigin::Application { reference, dispatch } => auxiliary::Admission::Operation {
                                authorize_send,
                                final_answer_only: true,
                                reference,
                                attempt: std::num::NonZeroU32::new(attempt),
                                scope: dispatch,
                                execution,
                                binding,
                                purpose,
                                session_id: session,
                            },
                            MemoryGenerationOrigin::Automatic { execution: source, operation, claim_attempt } => auxiliary::Admission::Source {
                                source: maka_agent_facts::accounting::AuxiliarySource::MemoryExtraction { execution: source, operation, claim_attempt, attempt },
                                authorize_send,
                                final_answer_only: true,
                                execution,
                                binding,
                                purpose,
                            },
                        };
                        owner
                            .auxiliary
                            .generate(
                                ModelRequest {
                                    operation: maka_agent_facts::context::ModelOperation::Inference,
                                    language,
                                    provider: prepared.provider,
                                    prompt: messages.into(),
                                    tools: Vec::new(),
                                    tool_choice: Default::default(),
                                    provider_options: prepared.options,
                                    max_output_tokens: Some(visible),
                                },
                                cancellation.clone(),
                                &owner.store,
                                admission,
                                quote,
                            )
                            .await
                    };
                    tokio::pin!(operation);
                    let result = tokio::select! {
                        biased;
                        _ = owner.stop.cancelled() => { cancellation.cancel(); operation.await },
                        result = &mut operation => result,
                    };
                    match result {
                        Err(
                            error @ (auxiliary::Error::Cleanup(_) | auxiliary::Error::Metadata(_)),
                        ) => Err(error),
                        Err(
                            error @ auxiliary::Error::Tool(
                                ToolError::Persistence(_) | ToolError::CleanupUnconfirmed(_),
                            ),
                        ) => Err(error),
                        _ if cancellation.is_cancelled() => {
                            Err(auxiliary::Error::Tool(ToolError::OutcomeUnknown(
                                "Auxiliary generation cancelled; read its original receipt".into(),
                            )))
                        }
                        Err(auxiliary::Error::Model(maka_model::ModelError::LocalAuthorization(cause)))
                            if matches!(cause.as_str(), stored::extraction::AUTOMATIC_SOURCE_UNAVAILABLE | extraction::INFRASTRUCTURE_UNAVAILABLE) => Err(failed(cause).into()),
                        Err(auxiliary::Error::Model(error)) if !error.cleanup_unconfirmed() => {
                            match error.failure_cause() {
                                Some(cause) => {
                                    Err(failed(format!("memory model request failed: {cause:?}"))
                                        .into())
                                }
                                None => Err(auxiliary::Error::Model(error)),
                            }
                        }
                        result => result,
                    }
                })
                .catch_unwind()
                .await
                .unwrap_or_else(|_| {
                    Err(auxiliary::Error::Tool(ToolError::CleanupUnconfirmed(
                        "Auxiliary worker disappeared".into(),
                    )))
                });
                let result = match result {
                    Err(auxiliary::Error::Cleanup(error)) => {
                        let message = error.to_string();
                        let _ = reply.send(Err(ToolError::CleanupUnconfirmed(message.clone())));
                        match error.wait_physical().await {
                            Ok(auxiliary::PhysicalSettlement::Acknowledged) => {
                                call_ticket.complete(Ok(()));
                                original_ticket.complete(Ok(()));
                                owner_ticket.complete(Ok(()));
                            }
                            Ok(auxiliary::PhysicalSettlement::MetadataFailure(failure)) => {
                                let diagnostic = failure.to_string();
                                call_ticket.unconfirmed(diagnostic.clone(), failure.clone());
                                original_ticket.unconfirmed(diagnostic.clone(), failure.clone());
                                owner_ticket.unconfirmed(diagnostic, failure);
                            }
                            Err(_) => {
                                let error = Arc::new(error);
                                call_ticket.unconfirmed(message.clone(), error.clone());
                                original_ticket.unconfirmed(message.clone(), error.clone());
                                owner_ticket.unconfirmed(message, error);
                            }
                        }
                        return;
                    }
                    Err(auxiliary::Error::Metadata(failure)) => {
                        let diagnostic = failure.to_string();
                        call_ticket.unconfirmed(diagnostic.clone(), failure.clone());
                        original_ticket.unconfirmed(diagnostic.clone(), failure.clone());
                        owner_ticket.unconfirmed(diagnostic, failure.clone());
                        let _ =
                            reply.send(Err(ToolError::from(auxiliary::Error::Metadata(failure))));
                        return;
                    }
                    result => result.map_err(ToolError::from),
                };
                let cleanup = match &result {
                    Err(ToolError::CleanupUnconfirmed(error)) => Err(error.clone()),
                    _ => Ok(()),
                };
                call_ticket.complete(cleanup.clone());
                original_ticket.complete(cleanup.clone());
                owner_ticket.complete(cleanup);
                let _ = reply.send(result);
            });
            drop(runs);
            result
                .await
                .map_err(|e| ToolError::CleanupUnconfirmed(e.to_string()))?
        };
        let result = tokio::time::timeout_at(deadline, generation).await;
        scope.cancellation.cancel();
        owned.finish().await.map_err(|e| e.to_string())?;
        let generation = result
            .map_err(|_| "memory semantic resolution timed out")?
            .map_err(|error| match error {
                ToolError::Failed(cause)
                    if matches!(
                        cause.as_str(),
                        stored::extraction::AUTOMATIC_SOURCE_UNAVAILABLE
                            | extraction::INFRASTRUCTURE_UNAVAILABLE
                    ) =>
                {
                    cause
                }
                error => error.to_string(),
            })?;
        if generation.finish_reason != maka_agent_facts::model::ModelFinishReason::Stop {
            return Err("memory semantic resolution incomplete".into());
        }
        Ok(generation.text)
    }

    async fn check_memory_resolution(
        &self,
        scope: &Scope,
        session: &str,
    ) -> Result<(), maka_agent_facts::tools::ToolError> {
        if self.stop.is_cancelled() || scope.cancellation.is_cancelled() {
            return Err(auxiliary::failed("memory resolution cancelled"));
        }
        let session = self
            .scoped_session(scope, session)
            .await
            .map_err(auxiliary::failed)?;
        if session.configuration.incognito {
            return Err(auxiliary::failed(
                "memory resolution cannot use an incognito session",
            ));
        }
        Ok(())
    }
}
