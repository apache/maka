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

//! Agent-facing non-sensitive application settings tools (`SettingsGet` and `SettingsUpdate`).
//!
//! Both tools stay deferred so they never bloat eager tool schemas or disturb
//! the prompt prefix cache. Projection and patching delegate to the canonical
//! non-sensitive preference types in `maka_agent_facts::configuration::policy`.
//! Mutations check run entry and consumed turn messages (denying Read-Only
//! runs/modes, child/worker sessions, non-local or non-interactive triggers,
//! unattended non-human wakeups, and IM channel turns without interactive
//! desktop confirmation), then follow the human approval model aligned with
//! `mcp/tools.rs`. MakaBaka mutations and mixed-provenance turns always require
//! explicit confirmation even under `DangerFullAccess`.

use crate::owner::{Owner, access::RunAccess};
use maka_agent_api::contract::WorkspaceAccess;
use maka_agent_authority::permissions::Access;
use maka_agent_facts::{
    configuration::{
        policy::{
            NonSensitivePreferences, NonSensitivePreferencesPatch, PreferenceChange,
            RuntimePolicyMutationResult,
        },
        validation,
    },
    durable::{ApprovalId, AuthorizationObligation, RequestSpec, RunId, RunOrigin, Trigger},
    input::RunInput,
    message::{MessageOrigin, RootSourceMessage},
    tool_call::ToolRejection,
    tool_output::ToolSuccess,
    tools::{
        PreparationFuture, PreparedEffect, ToolCallContext, ToolDefinition, ToolError, ToolHandler,
        ToolNesting, ToolPreparer, ToolRegistration, ToolSemantics,
    },
};
use maka_config::ConfigurationStore;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

mod read_only;

pub(crate) const GET: &str = "SettingsGet";
pub(crate) const UPDATE: &str = "SettingsUpdate";
pub(crate) const NAMES: &[&str] = &[GET, UPDATE];

const MAX_RUN_LINEAGE_DEPTH: usize = 64;

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GetInput {}

#[derive(Clone, Debug)]
struct UpdateRequest {
    expected_revision: Option<u64>,
    patch: NonSensitivePreferencesPatch,
}

fn schema_for<T: schemars::JsonSchema>() -> Value {
    maka_tool_catalog::input::inline_refs(
        serde_json::to_value(schemars::schema_for!(T)).expect("settings tool schema"),
    )
}

fn update_input_schema() -> Value {
    let mut schema = schema_for::<NonSensitivePreferencesPatch>();
    if let Some(properties) = schema.get_mut("properties").and_then(Value::as_object_mut) {
        properties.insert(
            "expectedRevision".into(),
            json!({
                "type": "integer",
                "format": "uint64",
                "minimum": 0,
                "maximum": validation::MAX_SAFE_INTEGER,
                "description": "Optional optimistic-concurrency revision from SettingsGet or a previous SettingsUpdate. When omitted, the revision captured during preparation is used for CAS."
            }),
        );
    }
    schema
}

fn parse_update_input(input: Value) -> Result<UpdateRequest, String> {
    let mut map = match input {
        Value::Object(map) => map,
        _ => return Err("expected JSON object".into()),
    };
    let expected_revision = match map.remove("expectedRevision") {
        Some(raw) => {
            let revision: u64 = serde_json::from_value(raw)
                .map_err(|error| format!("invalid expectedRevision: {error}"))?;
            validation::revision(revision, false)?;
            Some(revision)
        }
        None => None,
    };
    let patch: NonSensitivePreferencesPatch =
        serde_json::from_value(Value::Object(map)).map_err(|error| error.to_string())?;
    Ok(UpdateRequest {
        expected_revision,
        patch,
    })
}

pub(in crate::owner) fn declarations() -> Vec<ToolRegistration> {
    [
        (
            GET,
            "Read Maka settings and revision for optimistic concurrency before advising on configuration. Only the eight settings groups (personalization, language, memory, workspace instructions, predictions, compaction prompt, shell titles and decision toggles) are eligible for SettingsUpdate. channelsSummary (IM counts by kind) and readOnlySettings (redacted dictation, model providers, sharing, image generation, storage, templates, external agents and agent settings, plus host networkProxy, remoteAccess, builtinServer and shell/permission defaults in host-management-authorized primary interactive conversations only) are read-only. For MCP servers and tools use McpList, for plugin deployments and instances use PluginInstances, and for desktop Quick Tools settings use QuickToolsSettingsGet. Null or omitted summaries mean unavailable or restricted for this caller, not disabled. Desktop-only appearance and OS grants are not reported. For IM credentials or QR sign-in direct users to Settings → Channels.",
            schema_for::<GetInput>(),
            ToolSemantics::Parallel,
        ),
        (
            UPDATE,
            "Update non-sensitive Maka application settings (personalization, language, memory, workspace instructions, composer predictions, compaction prompt, shell titles, or recommendation toggles). ONLY call this tool when the user explicitly asks to change Maka settings; never modify settings autonomously during background automations, scheduled tasks, patrols, worker runs, messaging channels, or external/Room messages (which are denied). Rejects security, proxy, shell executable, sandbox, and credential fields. Returns field-level before/after diffs; no-op updates return status 'unchanged' without prompting for approval or incrementing revision. Baka always requires explicit user confirmation via the confirmation card (even in Full Access), ordinary sessions require approval outside Full Access, and all mutations are prohibited in Read-Only mode.",
            update_input_schema(),
            ToolSemantics::ExclusiveStep,
        ),
    ]
    .into_iter()
    .map(|(name, description, input_schema, semantics)| ToolRegistration {
        definition: ToolDefinition {
            provider: None,
            name: name.into(),
            description: description.into(),
            input_schema,
            output_schema: None,
            freeform: None,
        },
        nesting: ToolNesting::Nestable,
        semantics,
        handler: ToolHandler::Declaration(name.into()),
    })
    .collect()
}

pub(in crate::owner) fn bind_for_run(
    owner: Arc<Owner>,
    access: Arc<RunAccess>,
    declarations: &crate::tools::Declarations,
    tools: maka_tools::ToolCatalog,
) -> Result<maka_tools::ToolCatalog, String> {
    let present: Vec<&str> = NAMES
        .iter()
        .copied()
        .filter(|name| tools.contains(name))
        .collect();
    if present.is_empty() {
        return Ok(tools);
    }
    let preparer: Arc<dyn ToolPreparer> = Arc::new(SettingsTools { owner, access });
    let handlers: Vec<_> = present
        .iter()
        .map(|name| ((*name).to_owned(), ToolHandler::Prepared(preparer.clone())))
        .collect();
    tools
        .excluding(&present)
        .with_rebound_from(declarations.as_catalog(), handlers)
        .map_err(|error| error.to_string())
}

struct SettingsTools {
    owner: Arc<Owner>,
    access: Arc<RunAccess>,
}

impl ToolPreparer for SettingsTools {
    fn names(&self) -> Vec<String> {
        NAMES.iter().map(|name| (*name).to_owned()).collect()
    }

    fn prepare(
        &self,
        name: String,
        input: Value,
        context: ToolCallContext,
        cancellation: CancellationToken,
    ) -> PreparationFuture {
        let owner = self.owner.clone();
        let access = self.access.clone();
        Box::pin(async move {
            access.target_for_context(&context).await.map_err(|error| {
                ToolRejection::PreparationFailed {
                    message: error.to_string(),
                }
            })?;
            if cancellation.is_cancelled() {
                return Err(ToolRejection::Cancelled);
            }
            match name.as_str() {
                GET => {
                    serde_json::from_value::<GetInput>(input).map_err(|error| {
                        ToolRejection::InvalidInput {
                            message: format!("Invalid SettingsGet arguments: {error}"),
                        }
                    })?;
                    let scope = evaluate_read_scope(&owner, &access, &context)
                        .await
                        .map_err(|message| ToolRejection::PreparationFailed { message })?;
                    Ok(PreparedEffect::new(move |cancel| {
                        Box::pin(async move { execute_get(owner, scope, cancel).await })
                    }))
                }
                UPDATE => {
                    let confirmation_input = input.clone();
                    let parsed = parse_update_input(input).map_err(|message| {
                        ToolRejection::InvalidInput {
                            message: format!("Invalid SettingsUpdate arguments: {message}"),
                        }
                    })?;
                    prepare_update(
                        owner,
                        access,
                        parsed,
                        confirmation_input,
                        context,
                        cancellation,
                    )
                    .await
                }
                _ => Err(ToolRejection::Unavailable),
            }
        })
    }
}

const MAX_TRUSTED_MESSAGE_AUTHORITIES: usize = 4096;

#[derive(Default)]
pub(in crate::owner) struct TrustedMessageAuthorities {
    entries: std::collections::HashMap<String, maka_host_runtime::application::HostCallerAuthority>,
    order: std::collections::VecDeque<String>,
}

impl TrustedMessageAuthorities {
    pub(in crate::owner) fn record(
        &mut self,
        message_id: String,
        authority: maka_host_runtime::application::HostCallerAuthority,
    ) {
        if let Some(existing) = self.entries.get_mut(&message_id) {
            *existing = authority;
            return;
        }
        while self.entries.len() >= MAX_TRUSTED_MESSAGE_AUTHORITIES {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.entries.remove(&oldest);
        }
        self.order.push_back(message_id.clone());
        self.entries.insert(message_id, authority);
    }

    pub(in crate::owner) fn remove(&mut self, message_id: &str) {
        if self.entries.remove(message_id).is_some() {
            self.order.retain(|id| id != message_id);
        }
    }

    pub(in crate::owner) fn get(
        &self,
        message_id: &str,
    ) -> Option<maka_host_runtime::application::HostCallerAuthority> {
        self.entries.get(message_id).cloned()
    }
}

#[derive(Clone)]
pub(in crate::owner) struct HostAuthorityCommit {
    table: Arc<std::sync::Mutex<TrustedMessageAuthorities>>,
    message_id: String,
    authority: Option<maka_host_runtime::application::HostCallerAuthority>,
}

impl HostAuthorityCommit {
    pub(in crate::owner) fn apply(self) {
        let mut guard = self.table.lock().unwrap();
        match self.authority {
            Some(authority) => guard.record(self.message_id, authority),
            None => guard.remove(&self.message_id),
        }
    }
}

impl Owner {
    /// Resolve Host management authority during preparation without mutating
    /// `trusted_message_authorities`; apply the returned handle only in `Statement::committed`.
    pub(in crate::owner) async fn prepare_message_host_authority(
        &self,
        message_id: &str,
        caller: Option<&maka_host_runtime::application::Caller>,
    ) -> HostAuthorityCommit {
        let authority =
            match caller.and_then(maka_host_runtime::application::Caller::host_authority) {
                Some(authority)
                    if self
                        .host_management
                        .can_manage_host(authority)
                        .await
                        .unwrap_or(false) =>
                {
                    Some(authority.clone())
                }
                _ => None,
            };
        HostAuthorityCommit {
            table: self.trusted_message_authorities.clone(),
            message_id: message_id.to_owned(),
            authority,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::owner) enum ReadOnlyScope {
    Full,
    Restricted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::owner) enum SettingsMutationPolicy {
    Denied(String),
    RequireApproval,
    AllowDirect,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum TurnMessageProvenance {
    LocalInteractiveHuman,
    Channel,
    NonHuman(MessageOrigin),
}

const CHANNEL_DENIED_REASON: &str = "Application settings cannot be modified from messaging channels because interactive confirmation is unavailable. Ask the user to update settings in the Maka desktop app.";

fn denied_reason_for_origin(origin: &MessageOrigin) -> &'static str {
    match origin {
        MessageOrigin::Discovery { .. } | MessageOrigin::DiscoveryReport { .. } => {
            "Application settings cannot be modified during discovery patrols or reports."
        }
        MessageOrigin::WorkFactsDelta {} | MessageOrigin::BakaWorker { .. } => {
            "Application settings cannot be modified from worker wakeups."
        }
        MessageOrigin::Automation { .. } => {
            "Application settings cannot be modified during automated runs."
        }
        MessageOrigin::Goal { .. } => {
            "Application settings cannot be modified during autonomous goal runs."
        }
        MessageOrigin::SessionCompletion { .. } => {
            "Application settings cannot be modified from session completion notifications."
        }
        MessageOrigin::Session { .. } => {
            "Application settings cannot be modified from inter-session messages."
        }
        MessageOrigin::Room { .. } | MessageOrigin::RoomSpace { .. } => {
            "Application settings cannot be modified from Room messages."
        }
        MessageOrigin::CrossRoot { .. } => {
            "Application settings cannot be modified from cross-root messages."
        }
    }
}

fn evaluate_workspace_policy(
    spec_sandbox: &maka_sandbox::Sandbox,
    access: WorkspaceAccess,
    is_baka: bool,
) -> SettingsMutationPolicy {
    if !crate::mcp::floor_allows_mcp(spec_sandbox) {
        SettingsMutationPolicy::Denied(
            "Application settings cannot be modified in a read-only run.".into(),
        )
    } else if access == WorkspaceAccess::ReadOnly {
        SettingsMutationPolicy::Denied(
            "Application settings cannot be modified in read-only mode.".into(),
        )
    } else if is_baka {
        // Security invariant: MakaBaka must never silently mutate Host settings,
        // even when operating under DangerFullAccess.
        SettingsMutationPolicy::RequireApproval
    } else if matches!(spec_sandbox, maka_sandbox::Sandbox::Disabled)
        && access == WorkspaceAccess::DangerFullAccess
    {
        SettingsMutationPolicy::AllowDirect
    } else {
        SettingsMutationPolicy::RequireApproval
    }
}

fn classify_run_entry(
    origin: &RunOrigin,
    trigger: &Trigger,
    parent_session_id: Option<&str>,
) -> Result<(), String> {
    if !matches!(origin, RunOrigin::Local) {
        return Err("Application settings cannot be modified from imported or forked runs.".into());
    }
    if parent_session_id.is_some() {
        return Err(
            "Application settings cannot be modified from child or worker sessions.".into(),
        );
    }
    match trigger {
        Trigger::Message { .. } => Ok(()),
        Trigger::Schedule { .. } => {
            Err("Application settings cannot be modified during scheduled tasks.".into())
        }
        Trigger::Goal { .. } => {
            Err("Application settings cannot be modified during autonomous goal runs.".into())
        }
        Trigger::Continuation { .. } | Trigger::CheckpointHandoff { .. } => {
            Err("Application settings require verifiable originating run lineage.".into())
        }
        Trigger::ContextCompact | Trigger::HistorySource => {
            Err("Application settings can only be modified during interactive runs.".into())
        }
    }
}

fn classify_turn_messages(
    provenances: &[TurnMessageProvenance],
    base: SettingsMutationPolicy,
) -> SettingsMutationPolicy {
    if matches!(base, SettingsMutationPolicy::Denied(_)) {
        return base;
    }
    let has_local_human = provenances
        .iter()
        .any(|provenance| matches!(provenance, TurnMessageProvenance::LocalInteractiveHuman));
    let first_non_interactive = provenances
        .iter()
        .find(|provenance| !matches!(provenance, TurnMessageProvenance::LocalInteractiveHuman));
    match (has_local_human, first_non_interactive) {
        (false, Some(TurnMessageProvenance::Channel)) => {
            SettingsMutationPolicy::Denied(CHANNEL_DENIED_REASON.into())
        }
        (false, Some(TurnMessageProvenance::NonHuman(origin))) => {
            SettingsMutationPolicy::Denied(denied_reason_for_origin(origin).into())
        }
        // Mixed turns (e.g., worker notification followed by a local user steering/message)
        // never auto-approve so indirect prompt injection cannot bypass confirmation.
        (true, Some(_)) => SettingsMutationPolicy::RequireApproval,
        (true, None) => base,
        // Fail closed when a turn has no verifiable human interactive message.
        (false, None) | (false, Some(TurnMessageProvenance::LocalInteractiveHuman)) => {
            SettingsMutationPolicy::Denied(
                "Application settings can only be modified during interactive runs.".into(),
            )
        }
    }
}

async fn workspace_mutation_policy(
    access: &RunAccess,
    is_baka: bool,
) -> Result<SettingsMutationPolicy, String> {
    let live = access
        .live_configuration()
        .await
        .map_err(|error| error.to_string())?;
    Ok(evaluate_workspace_policy(
        &access.spec().permission_ceiling.sandbox,
        live.permissions.access,
        is_baka,
    ))
}

async fn collect_consumed_steering(
    owner: &Owner,
    run_id: RunId,
) -> Result<Vec<RootSourceMessage>, String> {
    let refs = owner
        .durable
        .run_steering_refs(run_id)
        .await
        .map_err(|error| error.to_string())?;
    let mut steering = Vec::new();
    for step_ref in refs.steps {
        let step_bytes = owner
            .durable
            .content(run_id, step_ref)
            .await
            .map_err(|error| error.to_string())?;
        let step_spec: RequestSpec = serde_json::from_slice(&step_bytes)
            .map_err(|error| format!("Failed to decode step request spec: {error}"))?;
        for steer_ref in &step_spec.steering {
            let steer_bytes = owner
                .durable
                .content(run_id, steer_ref.clone())
                .await
                .map_err(|error| error.to_string())?;
            let source: RootSourceMessage = serde_json::from_slice(&steer_bytes)
                .map_err(|error| format!("Failed to decode steering message: {error}"))?;
            steering.push(source);
        }
    }
    for descriptor_ref in refs.external_steering {
        let desc_bytes = owner
            .durable
            .content(run_id, descriptor_ref)
            .await
            .map_err(|error| error.to_string())?;
        let spec: maka_agent_state::external_steering::ExternalSteeringSpec =
            serde_json::from_slice(&desc_bytes)
                .map_err(|error| format!("Failed to decode external steering spec: {error}"))?;
        for src in &spec.sources {
            let src_bytes = owner
                .durable
                .content(run_id, src.source.clone())
                .await
                .map_err(|error| error.to_string())?;
            let source: RootSourceMessage = serde_json::from_slice(&src_bytes)
                .map_err(|error| format!("Failed to decode external steering source: {error}"))?;
            steering.push(source);
        }
    }
    Ok(steering)
}

enum LineageResolution {
    Resolved {
        root_view: Box<maka_agent_state::fold::RunView>,
        steering_chronological: Vec<RootSourceMessage>,
    },
    Denied(String),
}

/// Walk Continuation / CheckpointHandoff chains back to the originating root Run
/// so automatic compaction or continuation cannot bypass root trigger or source-message guards.
async fn resolve_run_lineage(
    owner: &Owner,
    current_run_id: RunId,
    expected_session_id: &str,
) -> Result<LineageResolution, String> {
    let mut current = owner
        .durable
        .frontier(current_run_id)
        .await
        .map_err(|error| error.to_string())?;
    let mut visited = std::collections::HashSet::from([current.run]);
    let mut steering_reverse = Vec::new();
    let mut depth = 0usize;

    loop {
        if current.spec.session_id != expected_session_id {
            return Ok(LineageResolution::Denied(
                "Application settings cannot be modified when run lineage crosses sessions.".into(),
            ));
        }
        if !matches!(current.spec.origin, RunOrigin::Local) {
            return Ok(LineageResolution::Denied(
                "Application settings cannot be modified from imported or forked runs.".into(),
            ));
        }
        steering_reverse.push(collect_consumed_steering(owner, current.run).await?);

        match &current.spec.trigger {
            Trigger::Continuation { source } | Trigger::CheckpointHandoff { source } => {
                depth += 1;
                if depth > MAX_RUN_LINEAGE_DEPTH || !visited.insert(*source) {
                    return Ok(LineageResolution::Denied(
                        "Application settings cannot be modified when run lineage cannot be verified."
                            .into(),
                    ));
                }
                let Some(parent) = owner
                    .durable
                    .find_run(*source)
                    .await
                    .map_err(|error| error.to_string())?
                else {
                    return Ok(LineageResolution::Denied(
                        "Application settings cannot be modified because the originating run is unavailable."
                            .into(),
                    ));
                };
                current = parent;
            }
            _ => {
                let steering_chronological = steering_reverse.into_iter().rev().flatten().collect();
                return Ok(LineageResolution::Resolved {
                    root_view: Box::new(current),
                    steering_chronological,
                });
            }
        }
    }
}

pub(in crate::owner) async fn prepare_mutation_policy_for(
    owner: &Owner,
    access: &RunAccess,
    context: &ToolCallContext,
    subject: &str,
) -> Result<SettingsMutationPolicy, String> {
    let policy = prepare_mutation_policy(owner, access, context).await?;
    Ok(match policy {
        SettingsMutationPolicy::Denied(message) if subject != "Application settings" => {
            SettingsMutationPolicy::Denied(message.replace("Application settings", subject))
        }
        other => other,
    })
}

async fn prepare_mutation_policy(
    owner: &Owner,
    access: &RunAccess,
    context: &ToolCallContext,
) -> Result<SettingsMutationPolicy, String> {
    let live = access
        .live_configuration()
        .await
        .map_err(|error| error.to_string())?;
    let spec = access.spec();
    let is_baka = owner.is_baka_session(&spec.session_id).await?;
    let policy = evaluate_workspace_policy(
        &spec.permission_ceiling.sandbox,
        live.permissions.access,
        is_baka,
    );
    if matches!(policy, SettingsMutationPolicy::Denied(_)) {
        return Ok(policy);
    }
    if live.parent_session_id.is_some() {
        return Ok(SettingsMutationPolicy::Denied(
            "Application settings cannot be modified from child or worker sessions.".into(),
        ));
    }

    let (root_view, steering_chronological) =
        match resolve_run_lineage(owner, context.execution.run_id, &spec.session_id).await? {
            LineageResolution::Resolved {
                root_view,
                steering_chronological,
            } => (root_view, steering_chronological),
            LineageResolution::Denied(reason) => return Ok(SettingsMutationPolicy::Denied(reason)),
        };

    if let Err(reason) = classify_run_entry(
        &root_view.spec.origin,
        &root_view.spec.trigger,
        live.parent_session_id.as_deref(),
    ) {
        return Ok(SettingsMutationPolicy::Denied(reason));
    }

    let input_bytes = owner
        .durable
        .content(root_view.run, root_view.spec.input.clone())
        .await
        .map_err(|error| error.to_string())?;
    let run_input: RunInput = serde_json::from_slice(&input_bytes)
        .map_err(|error| format!("Failed to decode run input: {error}"))?;
    let RunInput::Message {
        mut source_messages,
        ..
    } = run_input
    else {
        return Ok(SettingsMutationPolicy::Denied(
            "Application settings can only be modified during interactive runs.".into(),
        ));
    };

    source_messages.extend(steering_chronological);
    let mut provenances = Vec::with_capacity(source_messages.len());
    for source in &source_messages {
        if let Some(origin) = &source.message.origin {
            provenances.push(TurnMessageProvenance::NonHuman(origin.clone()));
        } else if source.from_channel {
            provenances.push(TurnMessageProvenance::Channel);
        } else {
            provenances.push(TurnMessageProvenance::LocalInteractiveHuman);
        }
    }
    Ok(classify_turn_messages(&provenances, policy))
}

pub(in crate::owner) async fn verify_execution_policy_for(
    owner: &Owner,
    access: &RunAccess,
    require_approval: bool,
    approved: bool,
    subject: &str,
) -> Result<(), ToolError> {
    verify_execution_policy(owner, access, require_approval, approved)
        .await
        .map_err(|error| match error {
            ToolError::Failed(message) if subject != "Application settings" => {
                ToolError::Failed(message.replace("Application settings", subject))
            }
            other => other,
        })
}

async fn verify_execution_policy(
    owner: &Owner,
    access: &RunAccess,
    require_approval: bool,
    approved: bool,
) -> Result<(), ToolError> {
    if approved {
        access.require_execution().await?;
    }
    let is_baka = owner
        .is_baka_session(&access.spec().session_id)
        .await
        .map_err(ToolError::Failed)?;
    match workspace_mutation_policy(access, is_baka)
        .await
        .map_err(ToolError::Failed)?
    {
        SettingsMutationPolicy::Denied(message) => Err(ToolError::Failed(message)),
        SettingsMutationPolicy::RequireApproval if !approved => Err(ToolError::Failed(
            "Application settings modification requires explicit approval.".into(),
        )),
        SettingsMutationPolicy::AllowDirect if require_approval && !approved => {
            Err(ToolError::Failed(
                "Application settings modification requires explicit approval.".into(),
            ))
        }
        SettingsMutationPolicy::RequireApproval | SettingsMutationPolicy::AllowDirect => Ok(()),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Approval wiring needs access, policy, context, tool, service, method, binding, input, and cancellation"
)]
pub(in crate::owner) async fn request_service_write_approval(
    access: &Arc<RunAccess>,
    policy: &SettingsMutationPolicy,
    context: &ToolCallContext,
    tool_name: &str,
    service: &str,
    method: &str,
    binding: &str,
    confirmation_input: &Value,
    cancellation: &CancellationToken,
) -> Result<Option<ApprovalId>, ToolRejection> {
    match policy {
        SettingsMutationPolicy::Denied(message) => {
            return Err(ToolRejection::PolicyDenied {
                message: message.clone(),
            });
        }
        SettingsMutationPolicy::AllowDirect => return Ok(None),
        SettingsMutationPolicy::RequireApproval => {}
    }
    access
        .require_execution()
        .await
        .map_err(|error| ToolRejection::PreparationFailed {
            message: error.to_string(),
        })?;
    let target = access.target_for_context(context).await.map_err(|error| {
        ToolRejection::PreparationFailed {
            message: error.to_string(),
        }
    })?;
    let approval = if matches!(target, AuthorizationObligation::Tool { .. }) {
        access
            .establish_service(
                context,
                tool_name,
                method,
                binding,
                service,
                confirmation_input,
                cancellation,
            )
            .await
            .map(|(_, approval)| approval)
    } else {
        access
            .confirm_service(
                context,
                tool_name,
                method,
                binding,
                service,
                confirmation_input,
                cancellation,
            )
            .await
    }
    .map_err(|error| ToolRejection::PreparationFailed {
        message: error.to_string(),
    })?;
    Ok(Some(approval))
}

fn format_approval_value(value: &Value) -> String {
    // Emit lossless single-line JSON literals (preserving escapes like \n and full tails)
    // so long prompt edits or newline-only changes can never look identical in confirmation cards.
    serde_json::to_string(value).expect("settings preference value is JSON-serializable")
}

fn approval_method(changes: &[PreferenceChange]) -> String {
    let summary: Vec<String> = changes
        .iter()
        .map(|change| {
            format!(
                "{}: {} -> {}",
                change.field,
                format_approval_value(&change.before),
                format_approval_value(&change.after)
            )
        })
        .collect();
    format!("update[{}]", summary.join(", "))
}

fn classify_source_provenances(
    source_messages: &[RootSourceMessage],
) -> Vec<TurnMessageProvenance> {
    source_messages
        .iter()
        .map(|source| {
            if let Some(origin) = &source.message.origin {
                TurnMessageProvenance::NonHuman(origin.clone())
            } else if source.from_channel {
                TurnMessageProvenance::Channel
            } else {
                TurnMessageProvenance::LocalInteractiveHuman
            }
        })
        .collect()
}

fn classify_read_scope(provenances: &[TurnMessageProvenance]) -> ReadOnlyScope {
    if !provenances.is_empty()
        && provenances
            .iter()
            .all(|provenance| matches!(provenance, TurnMessageProvenance::LocalInteractiveHuman))
    {
        ReadOnlyScope::Full
    } else {
        ReadOnlyScope::Restricted
    }
}

async fn evaluate_read_scope(
    owner: &Owner,
    access: &RunAccess,
    context: &ToolCallContext,
) -> Result<ReadOnlyScope, String> {
    let live = access
        .live_configuration()
        .await
        .map_err(|error| error.to_string())?;
    let spec = access.spec();
    if !crate::mcp::floor_allows_mcp(&spec.permission_ceiling.sandbox)
        || live.permissions.access == WorkspaceAccess::ReadOnly
        || live.parent_session_id.is_some()
    {
        return Ok(ReadOnlyScope::Restricted);
    }
    let is_room = match owner.rooms() {
        Ok(rooms) => rooms.exists(&spec.session_id).await.unwrap_or(true),
        Err(_) => true,
    };
    if is_room {
        return Ok(ReadOnlyScope::Restricted);
    }
    let (root_view, steering_chronological) =
        match resolve_run_lineage(owner, context.execution.run_id, &spec.session_id).await? {
            LineageResolution::Resolved {
                root_view,
                steering_chronological,
            } => (root_view, steering_chronological),
            LineageResolution::Denied(_) => return Ok(ReadOnlyScope::Restricted),
        };
    if classify_run_entry(
        &root_view.spec.origin,
        &root_view.spec.trigger,
        live.parent_session_id.as_deref(),
    )
    .is_err()
    {
        return Ok(ReadOnlyScope::Restricted);
    }
    let input_bytes = owner
        .durable
        .content(root_view.run, root_view.spec.input.clone())
        .await
        .map_err(|error| error.to_string())?;
    let run_input: RunInput = serde_json::from_slice(&input_bytes)
        .map_err(|error| format!("Failed to decode run input: {error}"))?;
    let RunInput::Message {
        mut source_messages,
        ..
    } = run_input
    else {
        return Ok(ReadOnlyScope::Restricted);
    };
    source_messages.extend(steering_chronological);
    let provenances = classify_source_provenances(&source_messages);
    if classify_read_scope(&provenances) != ReadOnlyScope::Full {
        return Ok(ReadOnlyScope::Restricted);
    }
    if verify_messages_host_management(owner, &source_messages).await {
        Ok(ReadOnlyScope::Full)
    } else {
        Ok(ReadOnlyScope::Restricted)
    }
}

async fn verify_messages_host_management(
    owner: &Owner,
    source_messages: &[RootSourceMessage],
) -> bool {
    if source_messages.is_empty() {
        return false;
    }
    let mut authorities = Vec::with_capacity(source_messages.len());
    {
        let guard = owner.trusted_message_authorities.lock().unwrap();
        for source in source_messages {
            let Some(authority) = guard.get(&source.message.message_id) else {
                return false;
            };
            authorities.push(authority);
        }
    }
    let mut checked = Vec::with_capacity(authorities.len());
    for authority in authorities {
        if checked.contains(&authority) {
            continue;
        }
        match owner.host_management.can_manage_host(&authority).await {
            Ok(true) => checked.push(authority),
            Ok(false) | Err(_) => return false,
        }
    }
    true
}

pub(in crate::owner) async fn execute_get(
    owner: Arc<Owner>,
    scope: ReadOnlyScope,
    cancellation: CancellationToken,
) -> Result<ToolSuccess, ToolError> {
    if cancellation.is_cancelled() {
        return Err(ToolError::Failed("SettingsGet cancelled".into()));
    }
    let store = &owner.configuration;
    let snapshot = store
        .runtime_policy()
        .await
        .map_err(|_| ToolError::Failed("Failed to read application settings".into()))?;
    let channels_summary = store
        .channels_summary(owner.data_source.deployment)
        .await
        .map_err(|_| ToolError::Failed("Failed to read messaging channels summary".into()))?;
    let read_only = read_only::ReadOnlySettings::read(&owner, &snapshot.policy, scope).await?;
    Ok(ToolSuccess::from(json!({
        "revision": snapshot.revision,
        "settings": NonSensitivePreferences::from_policy(&snapshot.policy),
        "channelsSummary": channels_summary,
        "readOnlySettings": read_only,
    })))
}

async fn commit_update(
    store: &ConfigurationStore,
    cas_revision: u64,
    patch: &NonSensitivePreferencesPatch,
) -> Result<Value, ToolError> {
    let snapshot = store.runtime_policy().await.map_err(|error| {
        ToolError::Failed(format!("Failed to read application settings: {error}"))
    })?;
    if snapshot.revision != cas_revision {
        return Err(ToolError::Failed(format!(
            "Settings revision conflict: expected {cas_revision}, actual {}. Call SettingsGet to read the latest revision and retry.",
            snapshot.revision
        )));
    }
    let (next_policy, changes) = patch.apply(&snapshot.policy).map_err(ToolError::Failed)?;
    if changes.is_empty() {
        return Ok(json!({
            "status": "unchanged",
            "revision": snapshot.revision,
            "settings": NonSensitivePreferences::from_policy(&snapshot.policy),
            "changes": [],
        }));
    }
    match store
        .replace_runtime_policy(cas_revision, next_policy.clone())
        .await
        .map_err(|error| {
            ToolError::Failed(format!("Failed to save application settings: {error}"))
        })? {
        RuntimePolicyMutationResult::Committed { revision } => Ok(json!({
            "status": "updated",
            "revision": revision,
            "settings": NonSensitivePreferences::from_policy(&next_policy),
            "changes": changes,
        })),
        RuntimePolicyMutationResult::RevisionConflict {
            expected_revision,
            actual_revision,
        } => Err(ToolError::Failed(format!(
            "Settings revision conflict: expected {expected_revision}, actual {actual_revision}. Call SettingsGet to read the latest revision and retry."
        ))),
    }
}

async fn prepare_update(
    owner: Arc<Owner>,
    access: Arc<RunAccess>,
    request: UpdateRequest,
    confirmation_input: Value,
    context: ToolCallContext,
    cancellation: CancellationToken,
) -> Result<PreparedEffect, ToolRejection> {
    let policy = prepare_mutation_policy(&owner, &access, &context)
        .await
        .map_err(|message| ToolRejection::PreparationFailed { message })?;
    if let SettingsMutationPolicy::Denied(message) = policy {
        return Err(ToolRejection::PolicyDenied { message });
    }

    let snapshot = owner
        .configuration
        .runtime_policy()
        .await
        .map_err(|error| ToolRejection::PreparationFailed {
            message: format!("Failed to read application settings: {error}"),
        })?;

    if let Some(expected_revision) = request.expected_revision
        && expected_revision != snapshot.revision
    {
        let actual = snapshot.revision;
        return Ok(PreparedEffect::new(move |_| {
            Box::pin(async move {
                Err(ToolError::Failed(format!(
                    "Settings revision conflict: expected {expected_revision}, actual {actual}. Call SettingsGet to read the latest revision and retry."
                )))
            })
        }));
    }

    let (_, changes) =
        request
            .patch
            .apply(&snapshot.policy)
            .map_err(|message| ToolRejection::InvalidInput {
                message: format!("Invalid SettingsUpdate arguments: {message}"),
            })?;

    if changes.is_empty() {
        let payload = json!({
            "status": "unchanged",
            "revision": snapshot.revision,
            "settings": NonSensitivePreferences::from_policy(&snapshot.policy),
            "changes": [],
        });
        return Ok(PreparedEffect::new(move |_| {
            Box::pin(async move { Ok(ToolSuccess::from(payload)) })
        }));
    }

    let cas_revision = request.expected_revision.unwrap_or(snapshot.revision);
    let method = approval_method(&changes);
    let binding = format!("settings:update:{cas_revision}");
    let approval = request_service_write_approval(
        &access,
        &policy,
        &context,
        UPDATE,
        "settings",
        &method,
        &binding,
        &confirmation_input,
        &cancellation,
    )
    .await?;
    let require_approval = matches!(policy, SettingsMutationPolicy::RequireApproval);
    let approved = approval.is_some();
    let store = owner.configuration.clone();
    let patch = request.patch;
    let prepared = PreparedEffect::new(move |cancel| {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(ToolError::Failed("SettingsUpdate cancelled".into()));
            }
            verify_execution_policy(&owner, &access, require_approval, approved).await?;
            let payload = commit_update(&store, cas_revision, &patch).await?;
            Ok(ToolSuccess::from(payload))
        })
    });
    Ok(match approval {
        Some(id) => prepared.requiring_approval(id),
        None => prepared,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::owner::settings_test_support::AGENT_KEY;
    use maka_agent_facts::{
        configuration::policy::ChatDefaults,
        durable::{ContentRef, RunId},
        execution::SandboxMode,
        language::LanguagePreference,
        message::MessageOrigin,
        room::RoomAuthor,
    };
    use maka_config::channels::{
        Admission, CredentialAction, FeedbackStage, Incoming, OutboxPullResult, Pair,
        PairingDecision, Remove, Save, Updated,
    };
    use maka_event_log::root::{RootNamespaces, RootOwner};
    use maka_mock_ai::{NormalizedRequest, NormalizedRole, TurnPlan};
    use maka_plugin_core::composition::InstanceId;
    use maka_sandbox::Sandbox;
    use std::time::Duration;
    use uuid::Uuid;

    fn sample_ref() -> ContentRef {
        serde_json::from_value(json!({
            "digest": "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            "bytes": 4
        }))
        .expect("content ref")
    }

    #[test]
    fn run_entry_and_workspace_policy_invariants() {
        let ro_sandbox = Sandbox::Managed {
            filesystem: maka_sandbox::filesystem::Policy::uniform(
                maka_sandbox::filesystem::Access::Read,
            ),
            network: maka_sandbox::Network::Denied,
        };
        let ww_sandbox = Sandbox::Managed {
            filesystem: maka_sandbox::filesystem::Policy::uniform(
                maka_sandbox::filesystem::Access::Write,
            ),
            network: maka_sandbox::Network::Allowed,
        };

        assert!(matches!(
            evaluate_workspace_policy(&ro_sandbox, WorkspaceAccess::DangerFullAccess, false),
            SettingsMutationPolicy::Denied(_)
        ));
        assert!(matches!(
            evaluate_workspace_policy(&Sandbox::Disabled, WorkspaceAccess::ReadOnly, false),
            SettingsMutationPolicy::Denied(_)
        ));
        assert_eq!(
            evaluate_workspace_policy(&ww_sandbox, WorkspaceAccess::WorkspaceWrite, false),
            SettingsMutationPolicy::RequireApproval
        );
        assert_eq!(
            evaluate_workspace_policy(&Sandbox::Disabled, WorkspaceAccess::WorkspaceWrite, false),
            SettingsMutationPolicy::RequireApproval
        );
        assert_eq!(
            evaluate_workspace_policy(&Sandbox::Disabled, WorkspaceAccess::DangerFullAccess, false),
            SettingsMutationPolicy::AllowDirect
        );

        assert!(matches!(
            evaluate_workspace_policy(&ro_sandbox, WorkspaceAccess::DangerFullAccess, true),
            SettingsMutationPolicy::Denied(_)
        ));
        assert!(matches!(
            evaluate_workspace_policy(&Sandbox::Disabled, WorkspaceAccess::ReadOnly, true),
            SettingsMutationPolicy::Denied(_)
        ));
        assert_eq!(
            evaluate_workspace_policy(&ww_sandbox, WorkspaceAccess::WorkspaceWrite, true),
            SettingsMutationPolicy::RequireApproval
        );
        assert_eq!(
            evaluate_workspace_policy(&Sandbox::Disabled, WorkspaceAccess::DangerFullAccess, true),
            SettingsMutationPolicy::RequireApproval
        );

        let message_trigger = Trigger::Message {
            message_id: "m1".into(),
        };
        assert!(classify_run_entry(&RunOrigin::Local, &message_trigger, None).is_ok());
        assert!(classify_run_entry(&RunOrigin::Local, &message_trigger, Some("parent-1")).is_err());
        assert!(
            classify_run_entry(
                &RunOrigin::Local,
                &Trigger::Continuation {
                    source: RunId::new(),
                },
                None
            )
            .is_err()
        );
        assert!(
            classify_run_entry(
                &RunOrigin::Local,
                &Trigger::CheckpointHandoff {
                    source: RunId::new(),
                },
                None
            )
            .is_err()
        );

        for denied_trigger in [
            Trigger::Schedule {
                schedule_id: "sched-1".into(),
            },
            Trigger::Goal {
                goal_id: Uuid::new_v4(),
            },
            Trigger::ContextCompact,
            Trigger::HistorySource,
        ] {
            assert!(classify_run_entry(&RunOrigin::Local, &denied_trigger, None).is_err());
        }
        assert!(
            classify_run_entry(
                &RunOrigin::Imported {
                    source: sample_ref(),
                },
                &message_trigger,
                None
            )
            .is_err()
        );

        assert!(matches!(
            classify_turn_messages(&[], SettingsMutationPolicy::AllowDirect),
            SettingsMutationPolicy::Denied(_)
        ));
        assert!(matches!(
            classify_turn_messages(&[], SettingsMutationPolicy::RequireApproval),
            SettingsMutationPolicy::Denied(_)
        ));
        assert_eq!(
            classify_turn_messages(
                &[TurnMessageProvenance::LocalInteractiveHuman],
                SettingsMutationPolicy::AllowDirect
            ),
            SettingsMutationPolicy::AllowDirect
        );

        let shared_prefix = "x".repeat(80);
        let before_long = Value::String(format!("{shared_prefix} original-tail"));
        let after_long = Value::String(format!("{shared_prefix} injected-tail"));
        assert_ne!(
            format_approval_value(&before_long),
            format_approval_value(&after_long)
        );
        assert!(format_approval_value(&after_long).contains("injected-tail"));

        let newline_before = Value::String("line1\nline2".into());
        let space_after = Value::String("line1 line2".into());
        assert_ne!(
            format_approval_value(&newline_before),
            format_approval_value(&space_after)
        );
        assert!(format_approval_value(&newline_before).contains("\\n"));
        assert_eq!(
            classify_turn_messages(
                &[TurnMessageProvenance::LocalInteractiveHuman],
                SettingsMutationPolicy::RequireApproval
            ),
            SettingsMutationPolicy::RequireApproval
        );
        assert!(matches!(
            classify_turn_messages(
                &[TurnMessageProvenance::NonHuman(MessageOrigin::Room {
                    root_id: None,
                    session_id: "room-1".into(),
                    message_id: "msg-1".into(),
                    author: RoomAuthor::Human,
                    reply_to: None,
                    mentions: vec![],
                    hop_count: None,
                })],
                SettingsMutationPolicy::RequireApproval
            ),
            SettingsMutationPolicy::Denied(reason) if reason.contains("Room")
        ));
        assert!(matches!(
            classify_turn_messages(
                &[TurnMessageProvenance::NonHuman(MessageOrigin::BakaWorker {
                    session_id: "worker-1".into(),
                    run_id: None,
                })],
                SettingsMutationPolicy::RequireApproval
            ),
            SettingsMutationPolicy::Denied(reason) if reason.contains("worker")
        ));
        for origin in [
            MessageOrigin::Discovery {
                task_id: "task-1".into(),
                title: "Check releases".into(),
            },
            MessageOrigin::DiscoveryReport {
                session_id: "disc-1".into(),
            },
        ] {
            let messages = [TurnMessageProvenance::NonHuman(origin)];
            for base in [
                SettingsMutationPolicy::AllowDirect,
                SettingsMutationPolicy::RequireApproval,
            ] {
                assert!(matches!(
                    classify_turn_messages(&messages, base),
                    SettingsMutationPolicy::Denied(reason) if reason.contains("discovery")
                ));
            }
        }
        assert!(matches!(
            classify_turn_messages(
                &[TurnMessageProvenance::Channel],
                SettingsMutationPolicy::RequireApproval
            ),
            SettingsMutationPolicy::Denied(reason) if reason == CHANNEL_DENIED_REASON
        ));
        assert!(matches!(
            classify_turn_messages(
                &[
                    TurnMessageProvenance::NonHuman(MessageOrigin::BakaWorker {
                        session_id: "worker-1".into(),
                        run_id: None,
                    }),
                    TurnMessageProvenance::Channel,
                ],
                SettingsMutationPolicy::RequireApproval
            ),
            SettingsMutationPolicy::Denied(_)
        ));
        assert_eq!(
            classify_turn_messages(
                &[
                    TurnMessageProvenance::NonHuman(MessageOrigin::BakaWorker {
                        session_id: "worker-1".into(),
                        run_id: None,
                    }),
                    TurnMessageProvenance::LocalInteractiveHuman,
                ],
                SettingsMutationPolicy::AllowDirect
            ),
            SettingsMutationPolicy::RequireApproval
        );
        assert_eq!(
            classify_turn_messages(
                &[
                    TurnMessageProvenance::NonHuman(MessageOrigin::DiscoveryReport {
                        session_id: "disc-1".into(),
                    }),
                    TurnMessageProvenance::LocalInteractiveHuman,
                ],
                SettingsMutationPolicy::RequireApproval
            ),
            SettingsMutationPolicy::RequireApproval
        );
    }

    #[test]
    fn update_input_parsing_and_schema_expose_expected_revision_without_unknown_fields() {
        let schema = update_input_schema();
        assert!(schema["properties"]["expectedRevision"].is_object());
        assert!(schema["properties"]["language"].is_object());
        assert!(schema["properties"].get("networkProxy").is_none());
        let mut keys: Vec<_> = schema["properties"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "compactionPrompt",
                "decisions",
                "expectedRevision",
                "language",
                "memory",
                "personalization",
                "predictions",
                "shell",
                "workspaceInstructions",
            ]
        );
        for input in [
            json!({"proxy": {}}),
            json!({"remoteAccess":{"enabled":true}}),
            json!({"builtinServer":{"apiPort":9090}}),
            json!({"shell":{"titles":false,"executable":"/bin/sh"}}),
            json!({"shell":{"preference":"git_bash"}}),
            json!({"chatDefaults":{"sandboxMode":"danger-full-access"}}),
            json!({"readOnlySettings":{}}),
            json!({"quickTools":{}}),
            json!({"dictation":{}}),
            json!({"modelConnections":[]}),
            json!({"channelsSummary":{}}),
        ] {
            assert!(parse_update_input(input).is_err());
        }

        let parsed = parse_update_input(json!({
            "expectedRevision": 3,
            "language": "ja"
        }))
        .expect("valid update request");
        assert_eq!(parsed.expected_revision, Some(3));
        assert_eq!(
            parsed.patch.language,
            Some(LanguagePreference::from_locale("ja"))
        );

        assert!(parse_update_input(json!({ "expectedRevision": null })).is_err());
        assert!(parse_update_input(json!({ "networkProxy": { "enabled": true } })).is_err());
        assert!(parse_update_input(json!("not-an-object")).is_err());
    }

    #[tokio::test]
    async fn commit_update_enforces_cas_and_short_circuits_noop() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = Arc::new(
            RootOwner::create(
                &temp.path().join("root"),
                &RootNamespaces {
                    ownership: temp.path().join("ownership"),
                    control: temp.path().join("control"),
                },
            )
            .expect("create root"),
        );
        let store = ConfigurationStore::for_root(root)
            .await
            .expect("open store");

        let noop_patch: NonSensitivePreferencesPatch =
            serde_json::from_value(json!({ "language": "auto" })).expect("noop patch");
        let unchanged = commit_update(&store, 0, &noop_patch).await.expect("noop");
        assert_eq!(unchanged["status"], "unchanged");
        assert_eq!(unchanged["revision"], 0);

        let update_patch: NonSensitivePreferencesPatch = serde_json::from_value(json!({
            "language": "zh-CN",
            "compactionPrompt": "   "
        }))
        .expect("update patch");
        let updated = commit_update(&store, 0, &update_patch)
            .await
            .expect("commit");
        assert_eq!(updated["status"], "updated");
        assert_eq!(updated["revision"], 1);
        assert_eq!(updated["settings"]["language"], "zh-CN");

        let conflict = commit_update(&store, 0, &update_patch).await;
        assert!(
            conflict
                .expect_err("stale revision must conflict")
                .to_string()
                .contains("revision conflict")
        );
    }

    use crate::owner::settings_test_support::*;

    async fn create_settings_session(fx: &Boundary, title: &str) -> String {
        fx.create_session_with_tools(title, &[GET, UPDATE, "SessionCreate", "SessionSend"])
            .await
    }

    async fn ordinary_plan(
        script: Arc<Script>,
        request: NormalizedRequest,
        n: usize,
    ) -> Option<TurnPlan> {
        let user = last_user(&request);
        if user.contains("untrusted-session-steer") {
            return match tools_after_last_user(&request) {
                0 => tool_call(format!("get-hist-steer-{n}"), GET, json!({})),
                1 => tool_call(
                    format!("upd-hist-steer-{n}"),
                    UPDATE,
                    json!({ "shell": { "titles": false } }),
                ),
                _ => reply("done"),
            };
        }
        if let Some(output) = last_tool(&request) {
            if output.contains("\"revision\":0") && output.contains("\"settings\"") {
                return tool_call(
                    format!("upd-approve-{n}"),
                    UPDATE,
                    json!({ "expectedRevision": 0, "language": "ja" }),
                );
            }
            return reply("done");
        }
        if user.contains("approve-flow") {
            tool_call(format!("get-{n}"), GET, json!({}))
        } else if user.contains("deny-flow") {
            tool_call(
                format!("upd-deny-{n}"),
                UPDATE,
                json!({
                    "expectedRevision": 1,
                    "personalization": { "displayName": "Denied Name" }
                }),
            )
        } else if user.contains("full-access-steered-flow") {
            script.pause().await;
            tool_call(format!("get-full-s1-{n}"), GET, json!({}))
        } else if user.contains("steer-parent-session") {
            let target = script.target.lock().await.clone().expect("parent session");
            tool_call(
                format!("steer-parent-{n}"),
                "SessionSend",
                json!({
                    "sessionId": target,
                    "message": "untrusted-session-steer",
                    "delivery": "steer"
                }),
            )
        } else if user.contains("full-access-flow") {
            tool_call(
                format!("upd-direct-{n}"),
                UPDATE,
                json!({
                    "expectedRevision": 2,
                    "memory": { "agentReadEnabled": false },
                    "compactionPrompt": "   "
                }),
            )
        } else if user.contains("spawn-child") {
            tool_call(
                format!("spawn-{n}"),
                "SessionCreate",
                json!({
                    "title": "Child Worker",
                    "labels": [],
                    "tools": [GET, UPDATE, "SessionSend"]
                }),
            )
        } else {
            tool_call(
                format!("upd-child-{n}"),
                UPDATE,
                json!({ "shell": { "titles": false } }),
            )
        }
    }

    #[test]
    fn read_scope_requires_pure_local_interactive_human_messages() {
        assert_eq!(
            classify_read_scope(&[TurnMessageProvenance::LocalInteractiveHuman]),
            ReadOnlyScope::Full
        );
        assert_eq!(classify_read_scope(&[]), ReadOnlyScope::Restricted);
        assert_eq!(
            classify_read_scope(&[TurnMessageProvenance::Channel]),
            ReadOnlyScope::Restricted
        );
        assert_eq!(
            classify_read_scope(&[
                TurnMessageProvenance::LocalInteractiveHuman,
                TurnMessageProvenance::Channel,
            ]),
            ReadOnlyScope::Restricted
        );
        for origin in [
            MessageOrigin::Room {
                root_id: None,
                session_id: "room-1".into(),
                message_id: "msg-1".into(),
                author: RoomAuthor::Human,
                reply_to: None,
                mentions: vec![],
                hop_count: None,
            },
            MessageOrigin::RoomSpace {
                room_id: "r".into(),
                space_id: "s".into(),
                seat_id: "seat-1".into(),
            },
            MessageOrigin::CrossRoot {
                root_id: "remote".into(),
                session_id: Some("remote-session".into()),
                hop_count: 1,
            },
            MessageOrigin::Automation {
                automation_id: "a".into(),
                title: "t".into(),
            },
            MessageOrigin::BakaWorker {
                session_id: "w".into(),
                run_id: None,
            },
            MessageOrigin::Discovery {
                task_id: "p".into(),
                title: "patrol".into(),
            },
            MessageOrigin::Session {
                execution: maka_agent_facts::durable::ExecutionIdentity {
                    session_id: "s".into(),
                    turn_id: "t".into(),
                    run_id: RunId::new(),
                },
                hop_count: Some(1),
            },
        ] {
            assert_eq!(
                classify_read_scope(&[TurnMessageProvenance::NonHuman(origin.clone())]),
                ReadOnlyScope::Restricted
            );
            assert_eq!(
                classify_read_scope(&[
                    TurnMessageProvenance::LocalInteractiveHuman,
                    TurnMessageProvenance::NonHuman(origin),
                ]),
                ReadOnlyScope::Restricted
            );
        }
    }

    #[tokio::test]
    async fn settings_get_projects_only_safe_metadata_across_host_and_desktop() {
        use maka_agent_facts::configuration::policy::{
            DictationProtocol, DictationTarget, network_update,
        };
        use maka_host_runtime::application::host::remote_access::{
            BuiltinServerBindMode, BuiltinServerConfig, BuiltinServerStatus,
        };
        let (script, _, _) = Script::new();
        let fx = Boundary::open(mock_ai(script, ordinary_plan).await, true).await;
        let get = |scope| {
            let owner = fx.owner.clone();
            async move {
                execute_get(owner, scope, CancellationToken::new())
                    .await
                    .unwrap()
                    .into_json()
                    .unwrap()
            }
        };
        let initial = get(ReadOnlyScope::Full).await;
        assert!(initial["readOnlySettings"]["builtinServer"].is_null());
        for removed in ["quickTools", "mcp", "plugins"] {
            assert!(
                initial["readOnlySettings"].get(removed).is_none(),
                "{removed} must be absent from readOnlySettings"
            );
        }

        let connection = serde_json::from_value(json!({
            "expectedCatalogRevision": fx.config.catalog_revision().await.unwrap(),
            "connection": {
                "slug": "private-connection",
                "name": "private-label",
                "provider": {"packageId":"maka.providers", "entryId":"maka.providers", "scope":"profile", "name":"untrusted-provider"},
                "configuration": {"apiKey":"sk-secret-test-123", "baseUrl":"https://provider.example/?token=private-query", "headers":{"Authorization":"Bearer header-token"}},
                "enabled": false,
                "enabledModelIds": ["private-model"]
            }
        })).unwrap();
        assert!(matches!(
            fx.config.create_connection(connection).await.unwrap(),
            maka_agent_facts::configuration::CatalogMutationResult::Committed { .. }
        ));

        let mut policy = fx.policy().await.policy;
        policy.shell.executable = "/bin/zsh".into();
        policy.dictation.target = Some(DictationTarget::Connection {
            connection_id: fx.connection_id.clone(),
            protocol: DictationProtocol::OpenaiAudioTranscriptions,
            model: Some("private-model".into()),
        });
        policy.dictation.language = Some("zh-CN".into());
        policy.dictation.prompt = Some("private-dictation-prompt".into());
        policy.prompt_templates.push(
            serde_json::from_value(json!({
                "id":"example", "name":"sample", "title":"private-title",
                "content":"Bearer template-token", "updatedAt":1
            }))
            .unwrap(),
        );
        policy.external_agents.antigravity.executable = "/private/agent-path".into();
        let mut proxy = policy.network_proxy.clone();
        assert!(matches!(
            fx.config.replace_runtime_policy(0, policy).await.unwrap(),
            RuntimePolicyMutationResult::Committed { revision: 1 }
        ));

        // 1. Malformed URL host with embedded userinfo and NO Vault secret must return host: null
        //    and authConfigured: false without echoing any part of the malformed host.
        proxy.enabled = true;
        proxy.host = "http://alice:superpass@proxy.local:8080".into();
        proxy.port = 8080;
        proxy.auth_enabled = true;
        proxy.username = "vault-user".into();
        assert!(matches!(
            fx.config
                .update_network_proxy(
                    network_update::Update {
                        expected_policy_revision: 1,
                        expected_credential: None,
                        network_proxy: proxy.clone(),
                        credential: network_update::CredentialUpdate::Keep {},
                    },
                    2
                )
                .await
                .unwrap(),
            network_update::UpdateResult::Committed { revision: 2, .. }
        ));
        let malformed = get(ReadOnlyScope::Full).await;
        let malformed_output = serde_json::to_string(&malformed).unwrap();
        assert!(!malformed_output.contains("alice"));
        assert!(!malformed_output.contains("superpass"));
        assert!(malformed["readOnlySettings"]["networkProxy"]["host"].is_null());
        assert_eq!(
            malformed["readOnlySettings"]["networkProxy"]["authConfigured"],
            false
        );

        // 2. Valid bare host with Vault secret must expose host and derive authConfigured from Vault.
        proxy.host = "proxy.local".into();
        proxy.bypass_list = [
            "*.example.org",
            "10.0.0.0/8",
            "fe80::/10",
            "api_key_secret",
            "proxy-user:password@private",
            "https://bad/?access_token=leaky",
        ]
        .map(String::from)
        .to_vec();
        assert!(matches!(
            fx.config
                .update_network_proxy(
                    network_update::Update {
                        expected_policy_revision: 2,
                        expected_credential: None,
                        network_proxy: proxy,
                        credential: network_update::CredentialUpdate::Replace {
                            secret: "vault-password".into(),
                            expected_target: None
                        },
                    },
                    3
                )
                .await
                .unwrap(),
            network_update::UpdateResult::Committed { revision: 3, .. }
        ));
        let relay = serde_json::from_value(json!({
            "enabled": true, "relayOnly": true,
            "relays": [{ "endpoint": {"url":"https://relay.example.org"}, "caDerPath":"/private/relay-ca",
                         "auth":{"kind":"replace", "token":"relay-bearer"} }]
        })).unwrap();
        fx.config.update_remote_access(relay, 4).await.unwrap();
        fx.host.set_builtin_server_status(BuiltinServerStatus {
            config: BuiltinServerConfig {
                enabled: true,
                bind_mode: BuiltinServerBindMode::Custom,
                bind_ip: Some(" 192.168.1.10 ".into()),
                api_port: 4242,
                relay_port: 4243,
                quic_port: Some(4244),
                advertise_host: Some("maka.example.org".into()),
                extra_hosts: vec![
                    "192.168.1.9".into(),
                    "::1".into(),
                    "api_key_secret".into(),
                    "user:pw@invalid".into(),
                ],
                relay_auth_token: Some("relay_auth_token".into()),
                notify_webhook: Some("https://notify.example/webhook_secret".into()),
                tls_key_path: Some("/private/private-key.pem".into()),
                tls_cert_path: Some("/private/private-cert.pem".into()),
                web_origins: vec!["https://web-origin".into()],
                ..Default::default()
            },
            admin_token: Some("admin_token".into()),
            error: Some("Bearer diagnostic-token".into()),
            ..Default::default()
        });
        let channel = Save {
            id: Uuid::new_v4(),
            expected_revision: 0,
            installation_id: InstanceId(vec![AGENT_KEY]),
            provider_package: "maka.channel.telegram".into(),
            channel_kind: "telegram".into(),
            enabled: true,
            config: json!({"oauthToken":"oauth-token", "webhookSecret":"channel-webhook"}),
            credential: CredentialAction::Replace,
            reset_generation: false,
            reset_pairings: false,
        };
        assert!(matches!(
            fx.config
                .save_channel(fx.deployment, channel, Some("bot_token".into()))
                .await
                .unwrap(),
            Updated::Applied { .. }
        ));

        let result = get(ReadOnlyScope::Full).await;
        let output = serde_json::to_string(&result).unwrap();
        for secret in [
            "alice",
            "superpass",
            "vault-user",
            "vault-password",
            "proxy-user",
            "api_key_secret",
            "leaky",
            "relay.example.org",
            "relay-bearer",
            "relay-ca",
            "relay_auth_token",
            "admin_token",
            "user:pw",
            "diagnostic-token",
            "notify.example",
            "webhook_secret",
            "private-key",
            "private-cert",
            "web-origin",
            "sk-secret-test-123",
            "header-token",
            "private-query",
            "private-connection",
            "private-label",
            "untrusted-provider",
            "private-dictation-prompt",
            "settings-test-key",
            "settings-boundary-fixture",
            "private-model",
            "agent-path",
            "private-title",
            "template-token",
            "bot_token",
            "oauth-token",
            "channel-webhook",
            &fx.connection_id,
        ] {
            assert!(
                !output.contains(secret),
                "unexpected credential or private metadata: {secret}"
            );
        }
        assert_eq!(result["revision"], 3);
        assert_eq!(result["settings"], initial["settings"]);
        assert_eq!(result["channelsSummary"]["totalAccounts"], 1);
        let read = &result["readOnlySettings"];
        for removed in ["quickTools", "mcp", "plugins"] {
            assert!(read.get(removed).is_none(), "{removed} must be absent");
        }
        assert_eq!(read["networkProxy"]["host"], "proxy.local");
        assert_eq!(read["networkProxy"]["port"], 8080);
        assert_eq!(read["networkProxy"]["authConfigured"], true);
        assert_eq!(
            read["networkProxy"]["bypass"],
            json!(["*.example.org", "10.0.0.0/8"])
        );
        assert_eq!(read["remoteAccess"]["authenticatedRelayCount"], 1);
        let server = &read["builtinServer"];
        assert_eq!(server["bindIp"], "192.168.1.10");
        assert_eq!(server["advertiseHost"], "maka.example.org");
        assert_eq!(server["extraHosts"], json!(["192.168.1.9", "::1"]));
        assert_eq!(server["apiPort"], 4242);
        assert_eq!(server["quicPort"], 4244);
        assert_eq!(server["tlsMode"], "custom");
        assert_eq!(server["relayAuthConfigured"], true);
        assert_eq!(server["notifyWebhookConfigured"], true);
        assert_eq!(read["shell"]["executable"], "/bin/zsh");
        assert_eq!(read["shell"]["defaultSandboxMode"], "workspace-write");
        assert_eq!(read["modelConnections"][0]["provider"], "openai-compatible");
        assert_eq!(read["modelConnections"][0]["usedForDictation"], true);
        assert_eq!(read["modelConnections"][1]["enabled"], false);
        assert!(read["modelConnections"][1]["provider"].is_null());
        assert_eq!(read["dictation"]["language"], "zh-CN");
        assert_eq!(read["promptTemplates"]["count"], 1);

        let restricted = get(ReadOnlyScope::Restricted).await;
        let restricted_read = &restricted["readOnlySettings"];
        for gated in [
            "networkProxy",
            "remoteAccess",
            "builtinServer",
            "shell",
            "quickTools",
            "mcp",
            "plugins",
        ] {
            assert!(
                restricted_read.get(gated).is_none(),
                "{gated} must be omitted in restricted scope"
            );
        }
        assert_eq!(restricted_read["dictation"]["language"], "zh-CN");
        assert_eq!(restricted_read["promptTemplates"]["count"], 1);
        assert_eq!(fx.policy().await.revision, 3);
        fx.shutdown().await;
    }

    async fn trust_boundary_plan(
        script: Arc<Script>,
        request: NormalizedRequest,
        n: usize,
    ) -> Option<TurnPlan> {
        use crate::owner::baka::SLEEP;
        let is_baka = request.tools.iter().any(|tool| tool.name == SLEEP);
        let finish = || {
            if is_baka {
                tool_call(format!("trust-sleep-{n}"), SLEEP, json!({}))
            } else {
                reply("done")
            }
        };
        let user = last_user(&request);
        if user.contains("trust-spawn-child") {
            if last_tool(&request).is_some() {
                return finish();
            }
            return tool_call(
                format!("trust-spawn-{n}"),
                "SessionCreate",
                json!({
                    "title": "Restricted Child",
                    "labels": [],
                    "tools": [GET, "SessionSend"]
                }),
            );
        }
        if user.contains("trust-steer-parent") {
            if last_tool(&request).is_some() {
                return finish();
            }
            let target = script.target.lock().await.clone().expect("parent session");
            return tool_call(
                format!("trust-steer-{n}"),
                "SessionSend",
                json!({
                    "sessionId": target,
                    "message": "trust-mixed-steer",
                    "delivery": "steer"
                }),
            );
        }
        if user.contains("trust-mixed-pause") {
            return match tools_after_last_user(&request) {
                0 => {
                    script.pause().await;
                    tool_call(format!("trust-get-before-steer-{n}"), GET, json!({}))
                }
                _ => finish(),
            };
        }
        if user.contains("trust-mixed-steer") {
            return match tools_after_last_user(&request) {
                0 => tool_call(format!("trust-get-after-steer-{n}"), GET, json!({})),
                _ => finish(),
            };
        }
        if last_tool(&request).is_some() {
            return finish();
        }
        tool_call(format!("trust-get-{n}"), GET, json!({}))
    }

    #[test]
    fn trusted_message_authorities_evict_oldest_and_remove_cleanly() {
        use maka_host_runtime::application::{HostCallerAuthority, host::PeerId};
        let mut table = TrustedMessageAuthorities::default();
        let peer = PeerId::new("peer-admin".into()).unwrap();
        for i in 0..=MAX_TRUSTED_MESSAGE_AUTHORITIES {
            table.record(format!("msg-{i}"), HostCallerAuthority::Local);
        }
        assert!(table.get("msg-0").is_none());
        assert_eq!(
            table.get(&format!("msg-{MAX_TRUSTED_MESSAGE_AUTHORITIES}")),
            Some(HostCallerAuthority::Local)
        );
        table.record(
            "msg-1".into(),
            HostCallerAuthority::AuthenticatedPeer(peer.clone()),
        );
        assert_eq!(
            table.get("msg-1"),
            Some(HostCallerAuthority::AuthenticatedPeer(peer))
        );
        table.remove("msg-1");
        assert!(table.get("msg-1").is_none());
    }

    #[tokio::test]
    async fn settings_get_gates_host_topology_by_caller_trust() {
        tokio::time::timeout(Duration::from_secs(60), async {
            use maka_host_runtime::{
                application::{
                    host::{
                        AuthenticatedPeerStream, Client, OpenChannel, PeerId,
                        protocol::{Request as HostRequest, Response as HostResponse},
                        remote_access::{
                            BuiltinServerConfig, BuiltinServerStatus, ServerDeviceRole,
                        },
                    },
                    transport::Reply as HostReply,
                },
                ipc::LocalListener,
            };
            use std::collections::BTreeMap;
            const PROVIDER: &str = "community.channel.trust_boundary";

            fn local_listener(dir: &std::path::Path) -> (std::path::PathBuf, LocalListener) {
                #[cfg(unix)]
                let socket = {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
                        .expect("chmod socket dir 0700");
                    dir.join("host.sock")
                };
                #[cfg(windows)]
                let socket = {
                    let _ = dir;
                    std::path::PathBuf::from(format!(
                        r"\\.\pipe\maka-settings-trust-{}",
                        Uuid::new_v4()
                    ))
                };
                let listener = LocalListener::bind(&socket).expect("bind local listener");
                (socket, listener)
            }

            fn peer_opener(
                sender: &tokio::sync::mpsc::Sender<AuthenticatedPeerStream>,
                peer: &PeerId,
            ) -> OpenChannel {
                let sender = sender.downgrade();
                let peer = peer.clone();
                Arc::new(move || {
                    let sender = sender.upgrade();
                    let peer = peer.clone();
                    Box::pin(async move {
                        let sender = sender.ok_or(std::io::ErrorKind::BrokenPipe)?;
                        let (client, stream) = tokio::io::duplex(64 * 1024);
                        sender
                            .send(AuthenticatedPeerStream {
                                peer_id: peer,
                                stream: Box::new(stream),
                            })
                            .await
                            .map_err(std::io::Error::other)?;
                        Ok(Box::new(client) as maka_host_runtime::application::host::Channel)
                    })
                })
            }

            async fn host_call(client: &Client, method: &str, input: Value) -> Value {
                let mut call = client
                    .call("agent", method.into(), input, Default::default())
                    .await
                    .expect("host call");
                call.start().await.expect("start host call");
                let mut reply = call.receive().await.expect("host reply");
                loop {
                    match reply {
                        HostReply::Finished { result, cleanup } => {
                            cleanup.expect("host cleanup");
                            return result.expect("host query reply");
                        }
                        HostReply::Mutation { reply, cleanup } => {
                            cleanup.expect("host mutation cleanup");
                            return returned_result(&reply).expect("host mutation result");
                        }
                        HostReply::Prepared { .. } => {
                            reply = call
                                .confirm(json!({}))
                                .await
                                .expect("confirm host mutation");
                        }
                        HostReply::Ready | HostReply::Progress { .. } => {
                            reply = call.receive().await.expect("next host reply");
                        }
                        other => panic!("unexpected host reply for {method}: {other:?}"),
                    }
                }
            }

            async fn host_send(
                client: &Client,
                session: &str,
                message: &str,
                backend: Value,
            ) -> Value {
                let value = host_call(
                    client,
                    "send",
                    json!({
                        "sessionId": session,
                        "message": message,
                        "backend": backend,
                    }),
                )
                .await;
                assert_eq!(value["kind"], "queued", "{value}");
                value
            }

            let (script, paused, release) = Script::new();
            let fx = Boundary::open(mock_ai(script.clone(), trust_boundary_plan).await, true).await;
            fx.host.set_builtin_server_status(BuiltinServerStatus {
                config: BuiltinServerConfig {
                    enabled: true,
                    api_port: 4242,
                    advertise_host: Some("maka.example.org".into()),
                    ..Default::default()
                },
                ..Default::default()
            });

            let ipc_dir = tempfile::tempdir().expect("ipc tempdir");
            let (socket, listener) = local_listener(ipc_dir.path());
            let (peer_tx, peer_rx) = tokio::sync::mpsc::channel(16);
            let serve_cancel = CancellationToken::new();
            let serve_task = {
                let host = fx.host.clone();
                let cancel = serve_cancel.clone();
                tokio::spawn(async move {
                    let _ = host
                        .serve_with_peers(listener, None, Some(peer_rx), cancel)
                        .await;
                })
            };

            let remote_peer = PeerId::new("paired-remote-device".into()).unwrap();
            let web_peer = PeerId::new("web-peer".into()).unwrap();
            let roster_id = Uuid::new_v4();
            fx.host
                .grant_peer_access(remote_peer.clone())
                .await
                .expect("grant peer access");
            assert!(
                fx.host
                    .apply_server_directory(
                        roster_id,
                        fx.host.server_directory_generation(),
                        [(
                            remote_peer.clone(),
                            ("Remote Desktop".into(), ServerDeviceRole::Control),
                        )]
                        .into(),
                        Some(web_peer),
                        BTreeMap::new(),
                        Vec::new(),
                    )
                    .await
                    .expect("apply server directory")
            );

            let mut local_client = Client::connect(&socket, None).await.expect("local client");
            let mut remote_client =
                Client::connect_authenticated_peer(peer_opener(&peer_tx, &remote_peer), None)
                    .await
                    .expect("remote peer client");

            let can_manage_remote = || async {
                match remote_client
                    .host_control(HostRequest::CanManageHost)
                    .await
                    .expect("can_manage_host query")
                {
                    HostResponse::CanManageHost(allowed) => allowed,
                    _ => panic!("expected CanManageHost response"),
                }
            };
            let set_remote_admin = |enabled: bool| {
                let local_client = &local_client;
                let remote_peer = remote_peer.clone();
                async move {
                    assert!(matches!(
                        local_client
                            .host_control(HostRequest::SetHostAdmin {
                                roster_id,
                                peer_id: remote_peer.as_str().into(),
                                enabled,
                            })
                            .await
                            .expect("set host admin"),
                        HostResponse::ServerDeviceAccessSet(Ok(()))
                    ));
                }
            };

            let last_settings_get = |outputs: Vec<String>| -> Value {
                outputs
                    .into_iter()
                    .rev()
                    .filter_map(|raw| serde_json::from_str::<Value>(&raw).ok())
                    .find(|v| v.get("readOnlySettings").is_some())
                    .expect("SettingsGet output")
            };
            let assert_host_topology_present = |label: &str, payload: &Value| {
                let read = &payload["readOnlySettings"];
                assert_eq!(
                    read["builtinServer"]["advertiseHost"], "maka.example.org",
                    "{label}: expected builtinServer"
                );
                assert!(
                    read["networkProxy"].is_object(),
                    "{label}: expected networkProxy"
                );
                assert!(
                    read["remoteAccess"].is_object(),
                    "{label}: expected remoteAccess"
                );
                assert!(read["shell"].is_object(), "{label}: expected shell");
                for removed in ["quickTools", "mcp", "plugins"] {
                    assert!(
                        read.get(removed).is_none(),
                        "{label}: {removed} must be absent"
                    );
                }
            };
            let assert_host_topology_omitted = |label: &str, payload: &Value| {
                let read = &payload["readOnlySettings"];
                for key in [
                    "networkProxy",
                    "remoteAccess",
                    "builtinServer",
                    "shell",
                    "quickTools",
                    "mcp",
                    "plugins",
                ] {
                    assert!(
                        read.get(key).is_none(),
                        "{label}: expected {key} to be omitted, got {read}"
                    );
                }
                assert!(read["agent"].is_object(), "{label}: agent summary expected");
            };

            let primary = create_settings_session(&fx, "Primary Local").await;

            // 1. Authorized local Host session (Authority::Local) receives all 13 groups.
            let before = script.all().await.len();
            let turn = host_send(&local_client, &primary, "trust-local", fx.backend()).await;
            fx.wait_done(&primary, &turn).await;
            assert_host_topology_present(
                "local-host",
                &last_settings_get(script.all().await[before..].to_vec()),
            );

            // 2. Ordinary paired remote device (can_manage_host == false) omits the 4 Host groups.
            assert!(!can_manage_remote().await);
            let before = script.all().await.len();
            let turn = host_send(
                &remote_client,
                &primary,
                "trust-remote-ordinary",
                fx.backend(),
            )
            .await;
            fx.wait_done(&primary, &turn).await;
            assert_host_topology_omitted(
                "ordinary-paired-remote",
                &last_settings_get(script.all().await[before..].to_vec()),
            );

            // 3. Promoted Host-admin remote device (can_manage_host == true) receives all 13 groups.
            set_remote_admin(true).await;
            assert!(can_manage_remote().await);
            let before = script.all().await.len();
            let turn =
                host_send(&remote_client, &primary, "trust-remote-admin", fx.backend()).await;
            fx.wait_done(&primary, &turn).await;
            assert_host_topology_present(
                "host-admin-remote",
                &last_settings_get(script.all().await[before..].to_vec()),
            );

            // 4. Revoked Host-admin remote device (can_manage_host == false) omits the 4 Host groups.
            set_remote_admin(false).await;
            assert!(!can_manage_remote().await);
            let before = script.all().await.len();
            let turn = host_send(
                &remote_client,
                &primary,
                "trust-remote-revoked",
                fx.backend(),
            )
            .await;
            fx.wait_done(&primary, &turn).await;
            assert_host_topology_omitted(
                "revoked-admin-remote",
                &last_settings_get(script.all().await[before..].to_vec()),
            );

            // 5. Unattributed Identity::Remote without Host Caller fails closed.
            let before = script.all().await.len();
            let turn = fx.send(&primary, json!("trust-unattributed")).await;
            fx.wait_done(&primary, &turn).await;
            assert_host_topology_omitted(
                "unattributed-remote",
                &last_settings_get(script.all().await[before..].to_vec()),
            );

            // 6. Read-only conversation omits Host groups even over an authorized Local client.
            let (ro_script, _, _) = Script::new();
            let ro_fx = Boundary::open_with(
                mock_ai(ro_script.clone(), trust_boundary_plan).await,
                false,
                "read_only",
                Some(SandboxMode::ReadOnly),
            )
            .await;
            ro_fx.host.set_builtin_server_status(BuiltinServerStatus {
                config: BuiltinServerConfig {
                    enabled: true,
                    api_port: 4242,
                    advertise_host: Some("maka.example.org".into()),
                    ..Default::default()
                },
                ..Default::default()
            });
            let ro_dir = tempfile::tempdir().expect("ro ipc tempdir");
            let (ro_socket, ro_listener) = local_listener(ro_dir.path());
            let ro_cancel = CancellationToken::new();
            let ro_serve = {
                let host = ro_fx.host.clone();
                let cancel = ro_cancel.clone();
                tokio::spawn(async move {
                    let _ = host.serve_local(ro_listener, cancel).await;
                })
            };
            let mut ro_local = Client::connect(&ro_socket, None)
                .await
                .expect("ro local client");
            let readonly_session = create_settings_session(&ro_fx, "ReadOnly Local").await;
            let ro_turn = host_send(
                &ro_local,
                &readonly_session,
                "trust-readonly",
                ro_fx.backend(),
            )
            .await;
            ro_fx.wait_done(&readonly_session, &ro_turn).await;
            assert_host_topology_omitted("read-only", &last_settings_get(ro_script.all().await));
            let _ = ro_local.close().await;
            ro_cancel.cancel();
            let _ = ro_serve.await;
            ro_fx.shutdown().await;

            // 7. Child session omits Host groups even over an authorized Local client under full access.
            assert!(matches!(
                fx.config
                    .set_chat_defaults(
                        0,
                        ChatDefaults {
                            sandbox_mode: SandboxMode::DangerFullAccess,
                        },
                    )
                    .await
                    .expect("set full access defaults"),
                RuntimePolicyMutationResult::Committed { revision: 1 }
            ));
            let full_session = create_settings_session(&fx, "Full Access Primary").await;
            let spawn = host_send(
                &local_client,
                &full_session,
                "trust-spawn-child",
                fx.backend(),
            )
            .await;
            fx.wait_done(&full_session, &spawn).await;
            let child = script
                .all()
                .await
                .into_iter()
                .rev()
                .filter_map(|raw| serde_json::from_str::<Value>(&raw).ok())
                .find_map(|output| output["session"]["id"].as_str().map(str::to_owned))
                .expect("child session id");
            let before = script.all().await.len();
            let child_turn = host_send(&local_client, &child, "trust-child", fx.backend()).await;
            fx.wait_done(&child, &child_turn).await;
            assert_host_topology_omitted(
                "child",
                &last_settings_get(script.all().await[before..].to_vec()),
            );

            // 8. Mixed turn (authorized Local primary turn + untrusted child steer) omits Host groups.
            *script.target.lock().await = Some(full_session.clone());
            let before_mixed = script.all().await.len();
            let mixed = host_send(
                &local_client,
                &full_session,
                "trust-mixed-pause",
                fx.backend(),
            )
            .await;
            paused.await.expect("mixed turn paused");
            let steer = host_send(&local_client, &child, "trust-steer-parent", fx.backend()).await;
            fx.wait_done(&child, &steer).await;
            let _ = release.send(());
            fx.wait_done(&full_session, &mixed).await;
            let mixed_outputs = script.all().await[before_mixed..].to_vec();
            assert!(
                !mixed_outputs
                    .iter()
                    .any(|raw| raw.contains("agent_steering_isolation_unavailable")),
                "steer must be delivered: {mixed_outputs:?}"
            );
            assert_host_topology_omitted("mixed-turn", &last_settings_get(mixed_outputs));

            // 9. Room message delivery omits Host groups.
            let room_id = create_settings_session(&fx, "Trust Room").await;
            let room_member = create_settings_session(&fx, "Room Member").await;
            let rooms = fx.owner.rooms().expect("rooms store");
            let writer = fx.owner.store.data_writer().expect("data writer");
            writer
                .write(rooms.create_statement(room_id.clone()))
                .await
                .expect("create room");
            writer
                .write(rooms.add_members_statement(
                    room_id.clone(),
                    vec![room_member.clone()],
                    maka_agent_facts::durable::UnixMillis(100),
                ))
                .await
                .expect("add room member");
            let before_room = script.all().await.len();
            let posted = host_call(
                &local_client,
                "send",
                json!({
                    "sessionId": room_id,
                    "message": "trust-room",
                    "mentions": [room_member],
                }),
            )
            .await;
            assert_eq!(posted["kind"], "posted", "{posted}");
            loop {
                let all = script.all().await;
                if all.len() > before_room
                    && all[before_room..]
                        .iter()
                        .any(|raw| raw.contains(r#""readOnlySettings""#))
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            fx.wait_idle(&room_member).await;
            assert_host_topology_omitted("room", &last_settings_get(script.all().await));

            // 10. External IM channel turn omits Host groups.
            let opened = fx
                .mutate(
                    "openBaka",
                    json!({ "workspace": { "kind": "directory", "path": fx.ws_path } }),
                )
                .await;
            assert_eq!(opened["kind"], "opened", "{opened}");
            let baka = opened["sessionId"].as_str().expect("baka id").to_owned();
            let before_channel = script.all().await.len();
            let channel_id = Uuid::new_v4();
            let Updated::Applied {
                revision: channel_revision,
                generation,
            } = fx
                .config
                .save_channel(
                    fx.deployment,
                    Save {
                        id: channel_id,
                        expected_revision: 0,
                        installation_id: InstanceId(vec![AGENT_KEY]),
                        provider_package: PROVIDER.into(),
                        channel_kind: "trust.boundary".into(),
                        enabled: true,
                        config: json!({}),
                        credential: CredentialAction::Keep,
                        reset_generation: false,
                        reset_pairings: false,
                    },
                    None,
                )
                .await
                .expect("save channel")
            else {
                panic!("expected applied channel save");
            };
            assert!(matches!(
                fx.config
                    .pair_channel(
                        fx.deployment,
                        Pair {
                            id: channel_id,
                            expected_revision: channel_revision,
                            conversation_id: "conv-trust".into(),
                            sender_id: "user-im".into(),
                            decision: PairingDecision::Approved,
                            proactive_enabled: None,
                        },
                    )
                    .await
                    .expect("pair channel"),
                Updated::Applied { .. }
            ));
            let Admission::Accepted { .. } = fx
                .config
                .channel_admit(
                    fx.deployment,
                    PROVIDER.into(),
                    channel_id,
                    generation,
                    Incoming {
                        conversation_id: "conv-trust".into(),
                        sender_id: "user-im".into(),
                        external_message_id: "im-trust-1".into(),
                        text: "trust-channel-get".into(),
                        attachments: Vec::new(),
                        reply_target: json!({ "chat": "conv-trust" }),
                    },
                )
                .await
                .expect("admit channel message")
            else {
                panic!("expected accepted channel admission");
            };
            loop {
                let all = script.all().await;
                if all.len() > before_channel
                    && all[before_channel..]
                        .iter()
                        .any(|raw| raw.contains(r#""readOnlySettings""#))
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            fx.wait_idle(&baka).await;
            assert_host_topology_omitted("channel", &last_settings_get(script.all().await));

            // 11a. A failed editQueue (revision conflict or SQLite CAS rejection) preserves
            //      the original queued local-admin message's Host authority and 13-group visibility.
            let (q_script, q_paused, q_release) = Script::new();
            let q_fx =
                Boundary::open(mock_ai(q_script.clone(), trust_boundary_plan).await, false).await;
            q_fx.host.set_builtin_server_status(BuiltinServerStatus {
                config: BuiltinServerConfig {
                    enabled: true,
                    api_port: 4242,
                    advertise_host: Some("maka.example.org".into()),
                    ..Default::default()
                },
                ..Default::default()
            });
            let q_dir = tempfile::tempdir().expect("q ipc tempdir");
            let (q_socket, q_listener) = local_listener(q_dir.path());
            let (q_peer_tx, q_peer_rx) = tokio::sync::mpsc::channel(16);
            let q_cancel = CancellationToken::new();
            let q_serve = {
                let host = q_fx.host.clone();
                let cancel = q_cancel.clone();
                tokio::spawn(async move {
                    let _ = host
                        .serve_with_peers(q_listener, None, Some(q_peer_rx), cancel)
                        .await;
                })
            };
            q_fx.host
                .grant_peer_access(remote_peer.clone())
                .await
                .expect("grant q peer access");
            let mut q_local = Client::connect(&q_socket, None).await.expect("q local");
            let mut q_remote =
                Client::connect_authenticated_peer(peer_opener(&q_peer_tx, &remote_peer), None)
                    .await
                    .expect("q remote");
            let q_session = create_settings_session(&q_fx, "Queued Edit Preserved").await;
            let first = host_send(&q_local, &q_session, "trust-mixed-pause", q_fx.backend()).await;
            q_paused.await.expect("first turn paused");
            let queued = host_call(
                &q_local,
                "send",
                json!({
                    "sessionId": q_session,
                    "message": "trust-queued-admin-keep",
                    "delivery": "queue",
                    "backend": q_fx.backend(),
                }),
            )
            .await;
            assert_eq!(queued["kind"], "queued", "{queued}");
            let queued_id = queued["messageId"].as_str().expect("queued messageId");
            let queue_state = host_call(&q_local, "queue", json!({ "sessionId": q_session })).await;
            let queue_rev = queue_state["revision"].as_u64().expect("queue revision");

            // Stale expectedRevision rejected before commit must preserve authority.
            let stale_edit = host_call(
                &q_remote,
                "editQueue",
                json!({
                    "sessionId": q_session,
                    "expectedRevision": queue_rev + 99,
                    "edit": {
                        "kind": "update",
                        "messageId": queued_id,
                        "message": "trust-stale-conflict"
                    }
                }),
            )
            .await;
            assert_eq!(stale_edit["kind"], "revision_conflict", "{stale_edit}");

            // Post-preparation SQLite CAS rollback must also leave authority untouched.
            let existing_entry = q_fx
                .owner
                .durable
                .queue()
                .read(q_session.clone())
                .await
                .expect("read queue")
                .entries
                .into_iter()
                .find(|entry| entry.request.message_id == queued_id)
                .expect("queued entry");
            let cas_fail_commit = q_fx
                .owner
                .prepare_message_host_authority(queued_id, None)
                .await;
            let cas_err = q_fx
                .owner
                .store
                .data_writer()
                .expect("data writer")
                .write(crate::owner::send::PreparedAgentSend {
                    independent_append: false,
                    delivered: None,
                    copies: None,
                    queue: maka_agent_state::queue::PreparedEnqueue {
                        session: q_session.clone(),
                        command: maka_agent_state::queue::QueueCommand {
                            id: maka_agent_facts::durable::FactId::new(),
                            at: maka_agent_facts::durable::UnixMillis(1),
                            expected_revision: queue_rev + 99,
                            edit: maka_agent_state::queue::QueueEdit::Update {
                                request: Box::new(existing_entry.request),
                            },
                        },
                        contents: Vec::new(),
                        followup: None,
                    },
                    completion: None,
                    order: None,
                    host_authority: Some(cas_fail_commit),
                })
                .await;
            assert!(cas_err.is_err(), "stale SQLite CAS must fail");

            let before_release = q_script.all().await.len();
            let _ = q_release.send(());
            q_fx.wait_done(&q_session, &first).await;
            q_fx.wait_done(&q_session, &queued).await;
            let q_outputs = q_script.all().await[before_release..].to_vec();
            assert_host_topology_present(
                "failed-remote-edit-preserves-admin-authority",
                &last_settings_get(q_outputs),
            );
            let _ = q_remote.close().await;
            let _ = q_local.close().await;
            drop(q_peer_tx);
            q_cancel.cancel();
            let _ = q_serve.await;
            q_fx.shutdown().await;

            // 11b. A committed editQueue from an ordinary paired device strips Host authority.
            let (q2_script, q2_paused, q2_release) = Script::new();
            let q2_fx =
                Boundary::open(mock_ai(q2_script.clone(), trust_boundary_plan).await, false).await;
            q2_fx.host.set_builtin_server_status(BuiltinServerStatus {
                config: BuiltinServerConfig {
                    enabled: true,
                    api_port: 4242,
                    advertise_host: Some("maka.example.org".into()),
                    ..Default::default()
                },
                ..Default::default()
            });
            let q2_dir = tempfile::tempdir().expect("q2 ipc tempdir");
            let (q2_socket, q2_listener) = local_listener(q2_dir.path());
            let (q2_peer_tx, q2_peer_rx) = tokio::sync::mpsc::channel(16);
            let q2_cancel = CancellationToken::new();
            let q2_serve = {
                let host = q2_fx.host.clone();
                let cancel = q2_cancel.clone();
                tokio::spawn(async move {
                    let _ = host
                        .serve_with_peers(q2_listener, None, Some(q2_peer_rx), cancel)
                        .await;
                })
            };
            q2_fx
                .host
                .grant_peer_access(remote_peer.clone())
                .await
                .expect("grant q2 peer access");
            let mut q2_local = Client::connect(&q2_socket, None).await.expect("q2 local");
            let mut q2_remote =
                Client::connect_authenticated_peer(peer_opener(&q2_peer_tx, &remote_peer), None)
                    .await
                    .expect("q2 remote");
            let q2_session = create_settings_session(&q2_fx, "Queued Edit Stripped").await;
            let first2 =
                host_send(&q2_local, &q2_session, "trust-mixed-pause", q2_fx.backend()).await;
            q2_paused.await.expect("first2 turn paused");
            let queued2 = host_call(
                &q2_local,
                "send",
                json!({
                    "sessionId": q2_session,
                    "message": "trust-queued-admin-strip",
                    "delivery": "queue",
                    "backend": q2_fx.backend(),
                }),
            )
            .await;
            assert_eq!(queued2["kind"], "queued", "{queued2}");
            let queued2_id = queued2["messageId"].as_str().expect("queued2 messageId");
            let queue2_state =
                host_call(&q2_local, "queue", json!({ "sessionId": q2_session })).await;
            let queue2_rev = queue2_state["revision"].as_u64().expect("queue2 revision");
            let edited = host_call(
                &q2_remote,
                "editQueue",
                json!({
                    "sessionId": q2_session,
                    "expectedRevision": queue2_rev,
                    "edit": {
                        "kind": "update",
                        "messageId": queued2_id,
                        "message": "trust-edited-by-ordinary-peer"
                    }
                }),
            )
            .await;
            assert_eq!(edited["kind"], "committed", "{edited}");
            let before_release2 = q2_script.all().await.len();
            let _ = q2_release.send(());
            q2_fx.wait_done(&q2_session, &first2).await;
            q2_fx.wait_done(&q2_session, &queued2).await;
            let q2_outputs = q2_script.all().await[before_release2..].to_vec();
            assert_host_topology_omitted(
                "remote-edited-queued-message",
                &last_settings_get(q2_outputs),
            );
            let _ = q2_remote.close().await;
            let _ = q2_local.close().await;
            drop(q2_peer_tx);
            q2_cancel.cancel();
            let _ = q2_serve.await;
            q2_fx.shutdown().await;

            let _ = remote_client.close().await;
            let _ = local_client.close().await;
            drop(peer_tx);
            serve_cancel.cancel();
            let _ = serve_task.await;
            fx.shutdown().await;
        })
        .await
        .expect("settings get trust boundary test timed out");
    }

    #[tokio::test]
    async fn settings_tools_boundary_approval_denial_full_access_and_child_rejection() {
        tokio::time::timeout(Duration::from_secs(30), async {
            let (script, started, release) = Script::new();
            let fx = Boundary::open(mock_ai(script.clone(), ordinary_plan).await, false).await;

            let feishu_id = Uuid::new_v4();
            let Updated::Applied {
                revision: channel_rev,
                generation: channel_gen,
            } = fx
                .config
                .save_channel(
                    fx.deployment,
                    Save {
                        id: feishu_id,
                        expected_revision: 0,
                        installation_id: InstanceId(vec![AGENT_KEY]),
                        provider_package: "maka.channel.feishu".into(),
                        channel_kind: "feishu".into(),
                        enabled: true,
                        config: json!({}),
                        credential: CredentialAction::Keep,
                        reset_generation: false,
                        reset_pairings: false,
                    },
                    None,
                )
                .await
                .expect("save deployment channel")
            else {
                panic!("expected applied deployment channel save");
            };
            assert_eq!(
                fx.config
                    .channel_status_report(
                        fx.deployment,
                        "maka.channel.feishu".into(),
                        feishu_id,
                        channel_gen,
                        "connected".into(),
                        None,
                    )
                    .await
                    .expect("report connected"),
                maka_config::channels::FenceResult::Applied
            );
            assert!(matches!(
                fx.config
                    .pair_channel(
                        fx.deployment,
                        Pair {
                            id: feishu_id,
                            expected_revision: channel_rev,
                            conversation_id: "conv-boundary".into(),
                            sender_id: "sender-boundary".into(),
                            decision: PairingDecision::Approved,
                            proactive_enabled: None,
                        },
                    )
                    .await
                    .expect("pair deployment channel"),
                Updated::Applied { .. }
            ));
            assert!(matches!(
                fx.config
                    .save_channel(
                        Uuid::new_v4(),
                        Save {
                            id: Uuid::new_v4(),
                            expected_revision: 0,
                            installation_id: InstanceId(vec![AGENT_KEY]),
                            provider_package: "maka.channel.discord".into(),
                            channel_kind: "discord".into(),
                            enabled: true,
                            config: json!({}),
                            credential: CredentialAction::Keep,
                            reset_generation: false,
                            reset_pairings: false,
                        },
                        None,
                    )
                    .await
                    .expect("save other deployment channel"),
                Updated::Applied { .. }
            ));

            let session_ww = create_settings_session(&fx, "Settings Approval").await;
            let approve = fx.send(&session_ww, json!("approve-flow")).await;
            let method = fx.decide(&session_ww, "allow").await;
            assert!(method.contains(r#"language: "auto" -> "ja""#), "{method}");
            fx.wait_done(&session_ww, &approve).await;
            let settings_get = script
                .all()
                .await
                .into_iter()
                .filter_map(|raw| serde_json::from_str::<Value>(&raw).ok())
                .find(|value| value.get("channelsSummary").is_some())
                .expect("SettingsGet output must include channelsSummary");
            assert_eq!(settings_get["revision"], 0);
            assert!(settings_get["settings"].is_object());
            assert_eq!(
                settings_get["channelsSummary"],
                json!({
                    "configured": true,
                    "totalAccounts": 1,
                    "enabledAccounts": 1,
                    "connectedAccounts": 1,
                    "pendingPairings": 0,
                    "approvedPairings": 1,
                    "byKind": [{
                        "channelKind": "feishu",
                        "accountCount": 1,
                        "enabledCount": 1,
                        "connectedCount": 1,
                        "pendingPairingsCount": 0,
                        "approvedPairingsCount": 1
                    }]
                })
            );
            let policy = fx.policy().await;
            assert_eq!(policy.revision, 1);
            assert_eq!(
                policy.policy.language,
                Some(LanguagePreference::from_locale("ja"))
            );

            let deny = fx.send(&session_ww, json!("deny-flow")).await;
            fx.decide(&session_ww, "deny").await;
            fx.wait_done(&session_ww, &deny).await;
            let policy = fx.policy().await;
            assert_eq!(policy.revision, 1);
            assert_eq!(policy.policy.personalization.display_name, "");

            assert!(matches!(
                fx.config
                    .set_chat_defaults(
                        policy.revision,
                        ChatDefaults {
                            sandbox_mode: SandboxMode::DangerFullAccess,
                        },
                    )
                    .await
                    .expect("set chat defaults"),
                RuntimePolicyMutationResult::Committed { revision: 2 }
            ));
            let session_full = create_settings_session(&fx, "Settings Full Access").await;
            let direct = fx.send(&session_full, json!("full-access-flow")).await;
            fx.wait_done(&session_full, &direct).await;
            let policy = fx.policy().await;
            assert_eq!(policy.revision, 3);
            assert!(!policy.policy.memory.agent_read_enabled);
            assert_eq!(policy.policy.compaction_prompt, None);

            let spawn = fx.send(&session_full, json!("spawn-child")).await;
            fx.wait_done(&session_full, &spawn).await;
            let child = script
                .outputs
                .lock()
                .await
                .iter()
                .rev()
                .find_map(|raw| serde_json::from_str::<Value>(raw).ok())
                .and_then(|output| output["session"]["id"].as_str().map(str::to_owned))
                .expect("SessionCreate output must include child session id");
            let child_turn = fx.send(&child, json!("child-flow")).await;
            fx.wait_done(&child, &child_turn).await;
            let policy = fx.policy().await;
            assert_eq!(policy.revision, 3);
            assert!(policy.policy.shell.titles);
            assert!(script.count("child or worker sessions").await > 0);

            *script.target.lock().await = Some(session_full.clone());
            let steered = fx
                .send(&session_full, json!("full-access-steered-flow"))
                .await;
            started.await.expect("full-access step 1 started");
            let steer = fx.send(&child, json!("steer-parent-session")).await;
            fx.wait_done(&child, &steer).await;
            let _ = release.send(());
            fx.decide(&session_full, "deny").await;
            fx.wait_done(&session_full, &steered).await;
            let policy = fx.policy().await;
            assert_eq!(policy.revision, 3);
            assert!(policy.policy.shell.titles);
        })
        .await
        .expect("settings tools boundary test timed out");
    }

    async fn baka_plan(
        script: Arc<Script>,
        request: NormalizedRequest,
        n: usize,
    ) -> Option<TurnPlan> {
        use crate::owner::baka::{SEND_USER, SLEEP};
        let user = crate::owner::settings_test_support::last_baka_user(&request);
        if !request.tools.iter().any(|tool| tool.name == SEND_USER) {
            return reply(if user.contains("unattended-worker-job") {
                "UNATTENDED_WORKER_DONE"
            } else {
                "STEERED_WORKER_DONE"
            });
        }
        let any_user = |needle: &str| {
            request
                .messages
                .iter()
                .any(|m| m.role == NormalizedRole::User && m.text.contains(needle))
        };
        let send_user = |text: &str| {
            tool_call(
                format!("call-su-{n}"),
                SEND_USER,
                json!({ "messageId": format!("su-{n}"), "messages": [{ "text": text }] }),
            )
        };
        let sleep = || tool_call(format!("call-sleep-{n}"), SLEEP, json!({}));
        let update = |language: &str| {
            tool_call(
                format!("call-upd-{n}"),
                UPDATE,
                json!({ "language": language }),
            )
        };

        if user.contains("baka-steer-change-to-fr") {
            return match tools_after_last_user(&request) {
                0 => tool_call(format!("call-steer-get-{n}"), GET, json!({})),
                1 => update("fr"),
                _ => sleep(),
            };
        }
        if let Some(output) = last_tool(&request) {
            if let Ok(value) = serde_json::from_str::<Value>(output)
                && let Some(worker) = value["session"]["id"].as_str()
            {
                let job = if user.contains("baka-spawn-unattended-worker") {
                    "unattended-worker-job"
                } else {
                    "steered-worker-job"
                };
                return tool_call(
                    format!("call-ssend-{n}"),
                    "SessionSend",
                    json!({ "sessionId": worker, "message": job }),
                );
            }
            let delivered = (output.contains(r#""messageId""#)
                && output.contains(r#""kind":"queued""#))
                || output.contains("Sent ")
                || output.contains("Already sent:");
            if delivered || !any_user("channel-change-settings") {
                return sleep();
            }
            if output.contains("messaging channels") {
                return send_user("Please confirm settings changes in the Maka desktop app.");
            }
            return update("es");
        }
        if user.contains("baka-approve-full-access") {
            tool_call(
                format!("call-baka-upd-allow-{n}"),
                UPDATE,
                json!({ "language": "zh-CN", "shell": { "titles": false } }),
            )
        } else if user.contains("baka-deny-full-access") {
            tool_call(
                format!("call-baka-upd-deny-{n}"),
                UPDATE,
                json!({ "personalization": { "displayName": "Blocked" } }),
            )
        } else if user.contains("baka-spawn-unattended-worker") {
            tool_call(
                format!("call-baka-create-w1-{n}"),
                "SessionCreate",
                json!({ "title": "Worker 1: unattended" }),
            )
        } else if user.contains("baka-spawn-steered-worker") {
            tool_call(
                format!("call-baka-create-w2-{n}"),
                "SessionCreate",
                json!({ "title": "Worker 2: steered" }),
            )
        } else if user.contains("UNATTENDED_WORKER_DONE") {
            update("de")
        } else if user.contains("STEERED_WORKER_DONE") && !any_user("baka-steer-change-to-fr") {
            script.pause().await;
            send_user("Worker 2 finished.")
        } else if any_user("channel-change-settings") {
            let denied = request
                .messages
                .iter()
                .any(|m| m.role == NormalizedRole::Tool && m.text.contains("messaging channels"));
            update(if denied { "es" } else { "ko" })
        } else {
            sleep()
        }
    }

    #[tokio::test]
    async fn baka_settings_update_requires_confirmation_even_in_full_access_and_guards_unattended_turns()
     {
        tokio::time::timeout(Duration::from_secs(45), async {
            const PROVIDER: &str = "community.channel.settings_boundary";
            let (script, worker_woke, release_worker) = Script::new();
            let fx = Boundary::open(mock_ai(script.clone(), baka_plan).await, true).await;
            assert!(matches!(
                fx.config
                    .set_chat_defaults(
                        0,
                        ChatDefaults {
                            sandbox_mode: SandboxMode::DangerFullAccess,
                        },
                    )
                    .await
                    .expect("set full access defaults"),
                RuntimePolicyMutationResult::Committed { revision: 1 }
            ));
            let opened = fx
                .mutate(
                    "openBaka",
                    json!({ "workspace": { "kind": "directory", "path": fx.ws_path } }),
                )
                .await;
            assert_eq!(opened["kind"], "opened", "{opened}");
            let baka = opened["sessionId"]
                .as_str()
                .expect("baka session id")
                .to_owned();

            fx.send(
                &baka,
                json!({ "message": "baka-approve-full-access", "backend": fx.backend() }),
            )
            .await;
            let (request_id, method) = fx.approval(&baka).await;
            assert!(
                method.contains(r#"language: "auto" -> "zh-CN""#)
                    && method.contains("shell.titles: true -> false"),
                "{method}"
            );
            let policy = fx.policy().await;
            assert_eq!(policy.revision, 1);
            assert_eq!(policy.policy.language, None);
            assert!(policy.policy.shell.titles);
            fx.respond(&baka, &request_id, "allow").await;
            fx.wait_idle(&baka).await;
            let policy = fx.policy().await;
            assert_eq!(policy.revision, 2);
            assert_eq!(
                policy.policy.language,
                Some(LanguagePreference::from_locale("zh-CN"))
            );
            assert!(!policy.policy.shell.titles);

            fx.send(&baka, json!("baka-deny-full-access")).await;
            fx.decide(&baka, "deny").await;
            fx.wait_idle(&baka).await;
            let policy = fx.policy().await;
            assert_eq!(policy.revision, 2);
            assert_eq!(policy.policy.personalization.display_name, "");

            fx.send(&baka, json!("baka-spawn-unattended-worker")).await;
            script.wait_for("session completion notifications").await;
            fx.wait_idle(&baka).await;
            let policy = fx.policy().await;
            assert_eq!(policy.revision, 2);
            assert_eq!(
                policy.policy.language,
                Some(LanguagePreference::from_locale("zh-CN"))
            );

            fx.send(&baka, json!("baka-spawn-steered-worker")).await;
            worker_woke.await.expect("worker wakeup started");
            fx.send(
                &baka,
                json!({ "message": "baka-steer-change-to-fr", "delivery": "steer" }),
            )
            .await;
            let _ = release_worker.send(());
            let method = fx.decide(&baka, "allow").await;
            assert!(method.contains(r#"language: "zh-CN" -> "fr""#), "{method}");
            fx.wait_idle(&baka).await;
            let policy = fx.policy().await;
            assert_eq!(policy.revision, 3);
            assert_eq!(
                policy.policy.language,
                Some(LanguagePreference::from_locale("fr"))
            );

            let channel_id = Uuid::new_v4();
            let Updated::Applied {
                revision: channel_revision,
                generation,
            } = fx
                .config
                .save_channel(
                    fx.deployment,
                    Save {
                        id: channel_id,
                        expected_revision: 0,
                        installation_id: InstanceId(vec![AGENT_KEY]),
                        provider_package: PROVIDER.into(),
                        channel_kind: "settings.boundary".into(),
                        enabled: true,
                        config: json!({}),
                        credential: CredentialAction::Keep,
                        reset_generation: false,
                        reset_pairings: false,
                    },
                    None,
                )
                .await
                .expect("save channel")
            else {
                panic!("expected applied channel save");
            };
            let Updated::Applied {
                revision: paired_revision,
                ..
            } = fx
                .config
                .pair_channel(
                    fx.deployment,
                    Pair {
                        id: channel_id,
                        expected_revision: channel_revision,
                        conversation_id: "conv-settings".into(),
                        sender_id: "user-im".into(),
                        decision: PairingDecision::Approved,
                        proactive_enabled: None,
                    },
                )
                .await
                .expect("pair channel")
            else {
                panic!("expected applied channel pairing");
            };
            let Admission::Accepted { sequence, .. } = fx
                .config
                .channel_admit(
                    fx.deployment,
                    PROVIDER.into(),
                    channel_id,
                    generation,
                    Incoming {
                        conversation_id: "conv-settings".into(),
                        sender_id: "user-im".into(),
                        external_message_id: "im-settings-1".into(),
                        text: "channel-change-settings".into(),
                        attachments: Vec::new(),
                        reply_target: json!({ "chat": "conv-settings" }),
                    },
                )
                .await
                .expect("admit channel message")
            else {
                panic!("expected accepted channel message");
            };
            let mut watch = fx.config.subscribe_changes().expect("config watch");
            let items = loop {
                watch.borrow_and_update();
                let OutboxPullResult::Ready { items, feedback } = fx
                    .config
                    .channel_outbox_pull(fx.deployment, PROVIDER.into(), channel_id, generation, 20)
                    .await
                    .expect("pull channel outbox")
                else {
                    panic!("expected ready pull");
                };
                if !items.is_empty()
                    && feedback
                        .iter()
                        .any(|f| f.sequence == sequence && f.stage == FeedbackStage::Completed)
                {
                    break items;
                }
                tokio::select! {
                    _ = watch.changed() => {}
                    _ = tokio::time::sleep(Duration::from_millis(50)) => {}
                }
            };
            assert!(
                items
                    .iter()
                    .any(|item| item.text.contains("Maka desktop app")),
                "{items:?}"
            );
            assert!(script.count("messaging channels").await >= 1);
            assert_eq!(fx.policy().await.revision, 3);

            fx.wait_idle(&baka).await;
            assert!(matches!(
                fx.config
                    .remove_channel(
                        fx.deployment,
                        Remove {
                            id: channel_id,
                            expected_revision: paired_revision,
                        },
                    )
                    .await
                    .expect("remove channel"),
                Updated::Applied { .. }
            ));
            let observed = fx.query("observe", json!({ "sessionId": baka })).await;
            let source_run = observed["latestRunId"].as_str().expect("latestRunId");
            let execution = fx
                .query(
                    "execution",
                    json!({ "sessionId": baka, "runId": source_run }),
                )
                .await;
            let continued = fx
                .mutate(
                    "continueRun",
                    json!({
                        "sessionId": baka,
                        "sourceRunId": source_run,
                        "sourceHighWater": execution["execution"]["highWater"],
                        "model": {
                            "connectionId": fx.connection_id,
                            "modelId": MODEL,
                            "serviceTier": null
                        },
                        "thinkingLevel": null
                    }),
                )
                .await;
            assert_eq!(continued["kind"], "started", "{continued}");
            fx.wait_idle(&baka).await;
            assert!(script.count("messaging channels").await >= 2);
            let policy = fx.policy().await;
            assert_eq!(policy.revision, 3);
            assert_eq!(
                policy.policy.language,
                Some(LanguagePreference::from_locale("fr"))
            );
        })
        .await
        .expect("baka settings boundary test timed out");
    }
}
