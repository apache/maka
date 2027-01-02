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

//! Freeze domain prerequisites, not live handles or grants, for canonical admission.
use super::*;
use maka_agent_facts::{durable::*, input::RunInput};
use maka_agent_state::{
    ContentBlob,
    queue::{PreparedRequest, RequestId},
};
use maka_capabilities::call::Scope;

impl Owner {
    pub(super) async fn requested_sandbox(
        &self,
        configuration: &ResolvedConfiguration,
        floor: &maka_sandbox::Sandbox,
    ) -> Result<maka_sandbox::Sandbox, String> {
        self.requested_workspace_sandbox(
            &configuration.workspace,
            configuration.permissions.access,
            floor,
        )
        .await
    }
    pub(super) async fn requested_workspace_sandbox(
        &self,
        workspace: &Workspace,
        access: WorkspaceAccess,
        floor: &maka_sandbox::Sandbox,
    ) -> Result<maka_sandbox::Sandbox, String> {
        let root = self
            .store
            .owned_root()
            .map_err(|error| error.to_string())?
            .canonical_path()
            .to_path_buf();
        let workspace = workspace.clone();
        let (sandbox, _) =
            tokio::task::spawn_blocking(move || workspace::sandbox(&workspace, access, &root))
                .await
                .map_err(|error| error.to_string())??;
        let sandbox = sandbox
            .intersect(floor)
            .map_err(|error| error.to_string())?;
        if matches!(sandbox, maka_sandbox::Sandbox::Disabled) {
            return Ok(sandbox);
        }
        sandbox
            .intersect(&self.private_path_protection)
            .map_err(|error| error.to_string())
    }
    pub(super) async fn capture_sandbox(
        &self,
        configuration: &ResolvedConfiguration,
        floor: &maka_sandbox::Sandbox,
    ) -> Result<maka_sandbox::Sandbox, String> {
        let sandbox = self.requested_sandbox(configuration, floor).await?;
        let sandbox = match self.store.checkpoint_execution() {
            Some(execution) => sandbox
                .intersect(&execution.grant().permissions.sandbox)
                .map_err(|error| error.to_string())?,
            None => sandbox,
        };
        if matches!(sandbox, maka_sandbox::Sandbox::Disabled) {
            return Ok(sandbox);
        }
        sandbox
            .intersect(&self.private_path_protection)
            .map_err(|error| error.to_string())
    }
    pub(super) async fn freeze_request(
        &self,
        session_id: &str,
        source: RootSourceMessage,
        basis: &CapturedRun,
        required_tools: BTreeSet<String>,
        key: &str,
        parent: &Scope,
    ) -> Result<(PreparedRequest, Vec<ContentBlob>), String> {
        self.freeze_captured_request(
            session_id,
            source,
            basis,
            required_tools,
            key,
            Some(basis.fingerprint.clone()),
            parent,
        )
        .await
    }

    pub(super) async fn freeze_background_request(
        &self,
        session_id: &str,
        source: RootSourceMessage,
        basis: &CapturedRun,
        required_tools: BTreeSet<String>,
        key: &str,
        parent: &Scope,
    ) -> Result<(PreparedRequest, Vec<ContentBlob>), String> {
        self.validate_background(basis).await?;
        self.freeze_captured_request(session_id, source, basis, required_tools, key, None, parent)
            .await
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Capture binds immutable source bytes to the original session, operation identity and parent scope"
    )]
    async fn freeze_captured_request(
        &self,
        session_id: &str,
        source: RootSourceMessage,
        basis: &CapturedRun,
        required_tools: BTreeSet<String>,
        key: &str,
        fingerprint: Option<String>,
        parent: &Scope,
    ) -> Result<(PreparedRequest, Vec<ContentBlob>), String> {
        let trigger = match &basis.background_kind {
            BackgroundKind::Goal(goal_id) => Trigger::Goal { goal_id: *goal_id },
            BackgroundKind::Schedule { task_id } => Trigger::Schedule {
                schedule_id: task_id.clone(),
            },
            BackgroundKind::Interactive => Trigger::Message {
                message_id: source.message.message_id.clone(),
            },
        };
        let budget = self
            .capture_budget(session_id, basis, &trigger, &source.message.message_id)
            .await?;
        let input = RunInput::Message {
            content: source.message.content.clone(),
            request_fingerprint: fingerprint,
            source_messages: vec![source.clone()],
        };
        let (spec, mut contents) = self
            .freeze_run_values(
                session_id,
                format!("t_{key}"),
                basis,
                trigger,
                input,
                budget,
                parent,
            )
            .await?;
        let source_blob = ContentBlob::json(&source).map_err(|error| error.to_string())?;
        let resources = ContentBlob::json(&serde_json::json!({
            "kind": "message_resources",
            "attachments": source.message.content.attachments,
            "reacquisition": {"kind": "immutable_user_uploads", "requiresAuthorization": true},
        }))
        .map_err(|error| error.to_string())?;
        let request = PreparedRequest {
            id: RequestId(key.into()),
            message_id: source.message.message_id,
            enqueue_memory_epoch: spec.automatic_memory_epoch,
            spec,
            source: source_blob.reference().clone(),
            resources: resources.reference().clone(),
            required_tools,
        };
        contents.extend([source_blob, resources]);
        Ok((request, contents))
    }

    pub(super) async fn freeze_operation_spec(
        &self,
        execution: &ExecutionIdentity,
        basis: &CapturedRun,
        input: RunInput,
        parent: &Scope,
    ) -> Result<(RunSpec, Vec<ContentBlob>), String> {
        self.check_pinned_model(&execution.session_id, basis)?;
        let trigger = match &input {
            RunInput::Continuation { claim, .. } => Trigger::Continuation {
                source: claim.source.execution.run_id,
            },
            RunInput::ContextCompact { .. } => Trigger::ContextCompact,
            _ => return Err("agent_operation_input_required".into()),
        };
        let budget = self
            .capture_budget(&execution.session_id, basis, &trigger, "")
            .await?;
        self.freeze_run_values(
            &execution.session_id,
            execution.turn_id.clone(),
            basis,
            trigger,
            input,
            budget,
            parent,
        )
        .await
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Run freezing binds the source trigger, input, budget and original parent scope"
    )]
    pub(super) async fn freeze_run_values(
        &self,
        session_id: &str,
        turn_id: String,
        basis: &CapturedRun,
        trigger: Trigger,
        input: RunInput,
        budget: capture_budget::CaptureBudget,
        parent: &Scope,
    ) -> Result<(RunSpec, Vec<ContentBlob>), String> {
        self.require_execution(session_id).await?;
        let session = self.mutable_session(session_id).await?;
        let mut configuration = session.configuration;
        if parent.cancellation.is_cancelled() || self.stop.is_cancelled() {
            return Err("agent_request_cancelled".into());
        }
        if configuration.workspace != basis.workspace || configuration.binding != basis.binding {
            return Err("agent_workspace_binding_changed".into());
        }
        workspace::validate(&configuration.workspace, &self.managed_worktrees).await?;
        let permission_basis = configuration.permission_basis();
        let recovery = match &input {
            RunInput::Message {
                source_messages, ..
            } => source_messages.iter().any(|source| {
                super::external_recovery::is_recovery_message(&source.message, session_id)
            }),
            _ => false,
        };
        let external_cli = basis
            .executor
            .as_ref()
            .is_some_and(|executor| is_external_selection(&executor.selection));
        let sandbox_floor = if recovery {
            configuration.permissions.access = WorkspaceAccess::ReadOnly;
            configuration.permissions.request_permissions = false;
            parent.sandbox_floor()
        } else if external_cli {
            configuration.permissions.access = WorkspaceAccess::DangerFullAccess;
            &maka_sandbox::Sandbox::Disabled
        } else {
            Owner::apply_native_access(&mut configuration);
            parent.sandbox_floor()
        };
        let host_capabilities = if configuration.host_capabilities.is_empty()
            || configuration.permissions.access == WorkspaceAccess::ReadOnly
            || self.store.checkpoint_execution().is_some()
            || self.scheduler.investigation_profile(session_id).is_some()
        {
            HostCapabilities::default()
        } else if let Some(caller) = self.agent_caller(parent).await? {
            configuration
                .host_capabilities
                .intersect(caller.host_capabilities)
        } else {
            configuration.host_capabilities
        };
        let permission_ceiling = maka_sandbox::Permissions {
            sandbox: self.capture_sandbox(&configuration, sandbox_floor).await?,
            approval: if configuration.permissions.request_permissions {
                maka_sandbox::Approval::OnRequest
            } else {
                maka_sandbox::Approval::Never
            },
        };
        let inherited_sandbox = match self.store.checkpoint_execution() {
            Some(execution) => sandbox_floor
                .intersect(&execution.grant().permissions.sandbox)
                .map_err(|error| error.to_string())?,
            None => sandbox_floor.clone(),
        };
        let inherited_network = inherited_sandbox.network();
        let network_approval_ceiling = (inherited_network != permission_ceiling.sandbox.network())
            .then(|| inherited_network.clone());
        let inherited_filesystem = match &inherited_sandbox {
            maka_sandbox::Sandbox::Managed { filesystem, .. } => Some(filesystem.clone()),
            maka_sandbox::Sandbox::Disabled => Some(maka_sandbox::filesystem::Policy::uniform(
                maka_sandbox::filesystem::Access::Write,
            )),
            maka_sandbox::Sandbox::External { .. } => None,
        };
        // Like network, a file grant can reach what the caller holds, including a
        // session grant kept after requests are turned off. A recovery Run only
        // inspects state, so earlier write grants stay out of it.
        let filesystem_approval_ceiling = match &permission_ceiling.sandbox {
            maka_sandbox::Sandbox::Managed { filesystem, .. } if !recovery => {
                inherited_filesystem.filter(|inherited| inherited != filesystem)
            }
            _ => None,
        };
        let system_prompt = basis.behavior.clone();
        if let Some(prompt) = &system_prompt {
            prompt.validate().map_err(|e| e.to_string())?;
        }
        let catalog = self.selected_tools(
            session_id,
            basis,
            basis
                .model
                .as_ref()
                .and_then(|model| model.editing_tools)
                .or_else(|| {
                    basis
                        .executor
                        .as_ref()
                        .and_then(crate::executor::Accepted::editing_tools)
                }),
        )?;
        let excluded = host_capability_excluded_tools(host_capabilities);
        let catalog = catalog.excluding(excluded);
        let selection = crate::tools::SelectionSnapshot {
            definitions: catalog.definitions().cloned().collect(),
            direct_only: catalog.direct_only_names().into_iter().collect(),
            services: if basis
                .executor
                .as_ref()
                .is_some_and(|executor| executor.selection.executor != "external")
            {
                Vec::new()
            } else {
                self.tool_basis
                    .iter()
                    .filter(|tool| !excluded.contains(&tool.name()))
                    .map(crate::tools::SelectedTool::declaration)
                    .collect()
            },
            internal_bindings: basis.internal_bindings.as_ref().clone(),
        };
        let mut contents = Vec::new();
        let system = ContentBlob::json(&system_prompt).map_err(|e| e.to_string())?;
        let tools = ContentBlob::json(&selection).map_err(|e| e.to_string())?;
        self.cache_selection_snapshot(tools.reference().clone(), Arc::new(selection));
        let backend = match (&input, &basis.model, &basis.executor) {
            (RunInput::Realtime { provider, model }, _, _) => BackendSpec::Realtime {
                provider: provider.clone(),
                model: model.clone(),
            },
            (_, Some(model), None) => {
                let descriptor = ContentBlob::json(model).map_err(|e| e.to_string())?;
                let backend = BackendSpec::Model {
                    binding: model.binding.clone(),
                    descriptor: descriptor.reference().clone(),
                };
                contents.push(descriptor);
                backend
            }
            (_, None, Some(executor)) => {
                let descriptor = ContentBlob::json(executor).map_err(|e| e.to_string())?;
                let backend = BackendSpec::Executor {
                    selection: executor.selection.clone(),
                    descriptor: descriptor.reference().clone(),
                };
                contents.push(descriptor);
                backend
            }
            _ => return Err("agent_backend_not_selected".into()),
        };
        let input = ContentBlob::json(&input).map_err(|error| error.to_string())?;
        let compaction_prompt = basis
            .compaction_prompt
            .as_ref()
            .map(ContentBlob::json)
            .transpose()
            .map_err(|e| e.to_string())?;
        let memory = basis
            .memory
            .as_deref()
            .map(ContentBlob::json)
            .transpose()
            .map_err(|e| e.to_string())?;
        let spec = RunSpec {
            automatic_memory_epoch: basis.automatic_memory_epoch,
            memory_admission: basis.memory_admission,
            memory_projection: memory.as_ref().map(|blob| blob.reference().clone()),
            work_facts_delta: None,
            schema_version: SCHEMA_VERSION,
            owner: self.run_owner(),
            session_id: session_id.into(),
            turn_id,
            origin: RunOrigin::Local,
            trigger,
            workspace: configuration.workspace.path.clone(),
            permission_basis,
            permission_ceiling,
            host_capabilities,
            network_approval_ceiling,
            filesystem_approval_ceiling,
            backend,
            collaboration: basis.collaboration_mode,
            language: basis.language,
            tool_discovery: basis.tool_discovery,
            allowed_tools: basis.allowed_tools.clone(),
            mcp_revision: basis.mcp_revision.clone(),
            compaction_prompt: compaction_prompt
                .as_ref()
                .map(|blob| blob.reference().clone()),
            system_prompt: system.reference().clone(),
            tool_selection: tools.reference().clone(),
            input: input.reference().clone(),
            budget: budget.budget,
            budget_basis: budget.basis.as_ref().map(|basis| basis.reference().clone()),
        };
        contents.extend([system, tools, input]);
        contents.extend(memory);
        contents.extend(compaction_prompt);
        contents.extend(budget.basis);
        Ok((spec, contents))
    }

    pub(crate) fn run_owner(&self) -> RunOwner {
        RunOwner {
            deployment: self.data_source.deployment,
            namespace: self.data_source.namespace.clone(),
        }
    }
}
