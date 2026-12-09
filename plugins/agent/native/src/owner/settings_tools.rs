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
//! `mcp/tools.rs`. MakaBot mutations and mixed-provenance turns always require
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
            "Read current non-sensitive Maka application settings (personalization, language, memory, workspace instructions, composer predictions, compaction prompt, shell titles, and recommendation toggles) along with the current revision for optimistic concurrency.",
            schema_for::<GetInput>(),
            ToolSemantics::Parallel,
        ),
        (
            UPDATE,
            "Update non-sensitive Maka application settings (personalization, language, memory, workspace instructions, composer predictions, compaction prompt, shell titles, or recommendation toggles). ONLY call this tool when the user explicitly asks to change Maka settings; never modify settings autonomously during background automations, scheduled tasks, patrols, worker runs, messaging channels, or external/Room messages (which are denied). Rejects security, proxy, shell executable, sandbox, and credential fields. Returns field-level before/after diffs; no-op updates return status 'unchanged' without prompting for approval or incrementing revision. MakaBot always requires explicit user confirmation via the confirmation card (even in Full Access), ordinary sessions require approval outside Full Access, and all mutations are prohibited in Read-Only mode.",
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
                    Ok(PreparedEffect::new(move |cancel| {
                        Box::pin(async move { execute_get(owner, cancel).await })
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

#[derive(Clone, Debug, PartialEq, Eq)]
enum SettingsMutationPolicy {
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
        MessageOrigin::DiscoveryReport { .. } => {
            "Application settings cannot be modified during discovery patrols or reports."
        }
        MessageOrigin::BotWorker { .. } => {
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
        MessageOrigin::Room { .. } => "Application settings cannot be modified from Room messages.",
        MessageOrigin::CrossRoot { .. } => {
            "Application settings cannot be modified from cross-root messages."
        }
    }
}

fn evaluate_workspace_policy(
    spec_sandbox: &maka_sandbox::Sandbox,
    access: WorkspaceAccess,
    is_bot: bool,
) -> SettingsMutationPolicy {
    if !crate::mcp::floor_allows_mcp(spec_sandbox) {
        SettingsMutationPolicy::Denied(
            "Application settings cannot be modified in a read-only run.".into(),
        )
    } else if access == WorkspaceAccess::ReadOnly {
        SettingsMutationPolicy::Denied(
            "Application settings cannot be modified in read-only mode.".into(),
        )
    } else if is_bot {
        // Security invariant: MakaBot must never silently mutate Host settings,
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
    is_bot: bool,
) -> Result<SettingsMutationPolicy, String> {
    let live = access
        .live_configuration()
        .await
        .map_err(|error| error.to_string())?;
    Ok(evaluate_workspace_policy(
        &access.spec().permission_ceiling.sandbox,
        live.permissions.access,
        is_bot,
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
    let is_bot = owner.is_bot_session(&spec.session_id).await?;
    let policy = evaluate_workspace_policy(
        &spec.permission_ceiling.sandbox,
        live.permissions.access,
        is_bot,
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
        } else if is_bot
            && owner
                .is_channel_message(&spec.session_id, &source.message.message_id)
                .await?
        {
            provenances.push(TurnMessageProvenance::Channel);
        } else {
            provenances.push(TurnMessageProvenance::LocalInteractiveHuman);
        }
    }
    Ok(classify_turn_messages(&provenances, policy))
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
    let is_bot = owner
        .is_bot_session(&access.spec().session_id)
        .await
        .map_err(ToolError::Failed)?;
    match workspace_mutation_policy(access, is_bot)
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

async fn request_write_approval(
    access: &Arc<RunAccess>,
    policy: &SettingsMutationPolicy,
    context: &ToolCallContext,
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
                UPDATE,
                method,
                binding,
                "settings",
                confirmation_input,
                cancellation,
            )
            .await
            .map(|(_, approval)| approval)
    } else {
        access
            .confirm_service(
                context,
                UPDATE,
                method,
                binding,
                "settings",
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

async fn read_non_sensitive_settings(store: &ConfigurationStore) -> Result<Value, ToolError> {
    let snapshot = store.runtime_policy().await.map_err(|error| {
        ToolError::Failed(format!("Failed to read application settings: {error}"))
    })?;
    Ok(json!({
        "revision": snapshot.revision,
        "settings": NonSensitivePreferences::from_policy(&snapshot.policy),
    }))
}

async fn execute_get(
    owner: Arc<Owner>,
    cancellation: CancellationToken,
) -> Result<ToolSuccess, ToolError> {
    if cancellation.is_cancelled() {
        return Err(ToolError::Failed("SettingsGet cancelled".into()));
    }
    Ok(ToolSuccess::from(
        read_non_sensitive_settings(&owner.configuration).await?,
    ))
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
    let approval = request_write_approval(
        &access,
        &policy,
        &context,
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
    use maka_agent_facts::{
        configuration::{CatalogMutationResult, policy::ChatDefaults},
        durable::{ContentRef, RunId},
        execution::SandboxMode,
        language::LanguagePreference,
        message::MessageOrigin,
        provider::Credential,
        room::RoomAuthor,
    };
    use maka_capabilities::call::Identity;
    use maka_config::channels::{
        Admission, CredentialAction, FeedbackStage, Incoming, OutboxPullResult, Pair,
        PairingDecision, Save, Updated,
    };
    use maka_config::oauth::enrollment::{LoginCompletion, LoginPreparation};
    use maka_event_log::{
        ROOT_MIGRATIONS, RootStore,
        root::{RootNamespaces, RootOwner},
    };
    use maka_host_runtime::application::{
        Attachments, NativeActivation, NativeRegistry, NativeRequest, NativeServices,
        host::{Configuration as HostConfiguration, Host, LifecycleMode, Options},
    };
    use maka_mock_ai::{
        ControlPlaneConfig, FinishReason, MockAiBuilder, ModelEntry, NormalizedRole, TurnPlan,
        Usage,
    };
    use maka_packages::Package;
    use maka_plugin_core::composition::InstanceId;
    use maka_plugin_core::{
        contract::{Availability, Cardinality, Export, Import},
        operation::{OperationOutcome, OperationResult, Receipt},
        package::{Declaration, EntryDeclaration, Implementation},
    };
    use maka_sandbox::Sandbox;
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    use tokio::sync::{Mutex as AsyncMutex, oneshot};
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

        // Ordinary sessions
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

        // MakaBot: ReadOnly is denied; DangerFullAccess STILL forces RequireApproval.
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
        // Continuation / CheckpointHandoff must be resolved to their root Run before entry approval.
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

        // Turn message provenance classification: empty provenances fail closed.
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

        // Lossless approval value formatting preserves long tails and newlines verbatim.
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
                &[TurnMessageProvenance::NonHuman(MessageOrigin::BotWorker {
                    session_id: "worker-1".into(),
                })],
                SettingsMutationPolicy::RequireApproval
            ),
            SettingsMutationPolicy::Denied(reason) if reason.contains("worker")
        ));
        assert!(matches!(
            classify_turn_messages(
                &[TurnMessageProvenance::NonHuman(
                    MessageOrigin::DiscoveryReport {
                        session_id: "disc-1".into(),
                    }
                )],
                SettingsMutationPolicy::RequireApproval
            ),
            SettingsMutationPolicy::Denied(reason) if reason.contains("discovery")
        ));
        assert!(matches!(
            classify_turn_messages(
                &[TurnMessageProvenance::Channel],
                SettingsMutationPolicy::RequireApproval
            ),
            SettingsMutationPolicy::Denied(reason) if reason == CHANNEL_DENIED_REASON
        ));
        // Mixed non-human + IM channel still lacks local desktop confirmation -> Denied.
        assert!(matches!(
            classify_turn_messages(
                &[
                    TurnMessageProvenance::NonHuman(MessageOrigin::BotWorker {
                        session_id: "worker-1".into(),
                    }),
                    TurnMessageProvenance::Channel,
                ],
                SettingsMutationPolicy::RequireApproval
            ),
            SettingsMutationPolicy::Denied(_)
        ));
        // Mixed worker/discovery notification + local interactive human -> forced RequireApproval
        // (never AllowDirect, never falsely denied).
        assert_eq!(
            classify_turn_messages(
                &[
                    TurnMessageProvenance::NonHuman(MessageOrigin::BotWorker {
                        session_id: "worker-1".into(),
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

    fn test_pkg(id: &str, declaration: Declaration) -> Package {
        let manifest = json!({
            "schemaVersion": 1,
            "id": id,
            "displayName": id,
            "description": "test",
            "application": declaration,
        });
        let files = BTreeMap::from([(
            "maka.extension.json".into(),
            serde_json::to_vec(&manifest).expect("manifest json"),
        )]);
        Package::new(files).expect("test package")
    }

    fn returned_result(
        reply: &maka_plugin_core::operation::OperationReply,
    ) -> Result<Value, String> {
        match &reply.receipt {
            Receipt::Recorded {
                outcome:
                    OperationOutcome::Returned {
                        result: OperationResult::Success { value },
                    },
                ..
            } => Ok(value.clone()),
            Receipt::Recorded {
                outcome:
                    OperationOutcome::Returned {
                        result: OperationResult::Failure { diagnostic },
                    },
                ..
            } => Err(diagnostic.clone()),
            other => panic!("unexpected operation receipt: {other:?}"),
        }
    }

    #[tokio::test]
    async fn settings_tools_boundary_approval_denial_full_access_and_child_rejection() {
        tokio::time::timeout(Duration::from_secs(30), async {
            let captured_tool_results: Arc<AsyncMutex<Vec<String>>> =
                Arc::new(AsyncMutex::new(Vec::new()));
            let calls = Arc::new(AtomicUsize::new(0));
            let (full_step1_tx, full_step1_rx) = oneshot::channel::<()>();
            let full_step1_tx = Arc::new(AsyncMutex::new(Some(full_step1_tx)));
            let (full_steered_tx, full_steered_rx) = oneshot::channel::<()>();
            let full_steered_rx = Arc::new(AsyncMutex::new(Some(full_steered_rx)));
            let full_session_slot: Arc<AsyncMutex<Option<String>>> = Arc::new(AsyncMutex::new(None));
            let mock = MockAiBuilder::new()
                .control(ControlPlaneConfig {
                    models: vec![ModelEntry::simple("settings-fixture")],
                    ..Default::default()
                })
                .handler_async({
                    let calls = calls.clone();
                    let captured = captured_tool_results.clone();
                    let full_step1_tx = full_step1_tx.clone();
                    let full_steered_rx = full_steered_rx.clone();
                    let full_session_slot = full_session_slot.clone();
                    move |request, _ctx| {
                        let calls = calls.clone();
                        let captured = captured.clone();
                        let full_step1_tx = full_step1_tx.clone();
                        let full_steered_rx = full_steered_rx.clone();
                        let full_session_slot = full_session_slot.clone();
                        async move {
                            let n = calls.fetch_add(1, Ordering::SeqCst);
                            let last_tool = request
                                .messages
                                .last()
                                .filter(|msg| msg.role == NormalizedRole::Tool)
                                .map(|msg| msg.text.clone());
                            let user_text = request
                                .messages
                                .iter()
                                .rev()
                                .find(|msg| msg.role == NormalizedRole::User)
                                .map(|msg| msg.text.as_str())
                                .unwrap_or("");
                            let tools_after_last_user = request
                                .messages
                                .iter()
                                .rposition(|msg| msg.role == NormalizedRole::User)
                                .map(|pos| {
                                    request.messages[pos + 1..]
                                        .iter()
                                        .filter(|msg| msg.role == NormalizedRole::Tool)
                                        .count()
                                })
                                .unwrap_or(0);
                            if let Some(result_text) = &last_tool {
                                captured.lock().await.push(result_text.clone());
                            }
                            if user_text.contains("untrusted-session-steer") {
                                // Step 2 (consumes MessageOrigin::Session steer, last msg is User):
                                // run SettingsGet so Step 2 completes and becomes a historical step
                                // omitted by sparse frontiers.
                                if tools_after_last_user == 0 {
                                    return Some(
                                        TurnPlan::new()
                                            .push_tool_call(
                                                format!("get-hist-steer-{n}"),
                                                GET,
                                                json!({}),
                                            )
                                            .with_usage(Usage::new(25, 8))
                                            .finish(FinishReason::ToolCalls),
                                    );
                                }
                                // Step 3 (no steering of its own): attempt SettingsUpdate -> must require approval!
                                if tools_after_last_user == 1 {
                                    return Some(
                                        TurnPlan::new()
                                            .push_tool_call(
                                                format!("upd-hist-steer-{n}"),
                                                UPDATE,
                                                json!({ "shell": { "titles": false } }),
                                            )
                                            .with_usage(Usage::new(25, 8))
                                            .finish(FinishReason::ToolCalls),
                                    );
                                }
                                return Some(
                                    TurnPlan::new()
                                        .push_text("done")
                                        .with_usage(Usage::new(20, 8))
                                        .finish(FinishReason::Stop),
                                );
                            }
                            if let Some(result_text) = last_tool {
                                if result_text.contains("\"revision\":0")
                                    && result_text.contains("\"settings\"")
                                {
                                    return Some(
                                        TurnPlan::new()
                                            .push_tool_call(
                                                format!("upd-approve-{n}"),
                                                UPDATE,
                                                json!({
                                                    "expectedRevision": 0,
                                                    "language": "ja"
                                                }),
                                            )
                                            .with_usage(Usage::new(30, 10))
                                            .finish(FinishReason::ToolCalls),
                                    );
                                }
                                return Some(
                                    TurnPlan::new()
                                        .push_text("done")
                                        .with_usage(Usage::new(20, 8))
                                        .finish(FinishReason::Stop),
                                );
                            }
                            let plan = if user_text.contains("approve-flow") {
                                TurnPlan::new()
                                    .push_tool_call(format!("get-{n}"), GET, json!({}))
                                    .with_usage(Usage::new(25, 8))
                                    .finish(FinishReason::ToolCalls)
                            } else if user_text.contains("deny-flow") {
                                TurnPlan::new()
                                    .push_tool_call(
                                        format!("upd-deny-{n}"),
                                        UPDATE,
                                        json!({
                                            "expectedRevision": 1,
                                            "personalization": { "displayName": "Denied Name" }
                                        }),
                                    )
                                    .with_usage(Usage::new(25, 8))
                                    .finish(FinishReason::ToolCalls)
                            } else if user_text.contains("full-access-steered-flow") {
                                if let Some(tx) = full_step1_tx.lock().await.take() {
                                    let _ = tx.send(());
                                }
                                if let Some(rx) = full_steered_rx.lock().await.take() {
                                    let _ = rx.await;
                                }
                                TurnPlan::new()
                                    .push_tool_call(format!("get-full-s1-{n}"), GET, json!({}))
                                    .with_usage(Usage::new(25, 8))
                                    .finish(FinishReason::ToolCalls)
                            } else if user_text.contains("steer-parent-session") {
                                let target = full_session_slot
                                    .lock()
                                    .await
                                    .clone()
                                    .expect("parent session id");
                                TurnPlan::new()
                                    .push_tool_call(
                                        format!("steer-parent-{n}"),
                                        "SessionSend",
                                        json!({
                                            "sessionId": target,
                                            "message": "untrusted-session-steer",
                                            "delivery": "steer"
                                        }),
                                    )
                                    .with_usage(Usage::new(25, 8))
                                    .finish(FinishReason::ToolCalls)
                            } else if user_text.contains("full-access-flow") {
                                TurnPlan::new()
                                    .push_tool_call(
                                        format!("upd-direct-{n}"),
                                        UPDATE,
                                        json!({
                                            "expectedRevision": 2,
                                            "memory": { "agentReadEnabled": true },
                                            "compactionPrompt": "   "
                                        }),
                                    )
                                    .with_usage(Usage::new(25, 8))
                                    .finish(FinishReason::ToolCalls)
                            } else if user_text.contains("spawn-child") {
                                TurnPlan::new()
                                    .push_tool_call(
                                        format!("spawn-{n}"),
                                        "SessionCreate",
                                        json!({
                                            "title": "Child Worker",
                                            "labels": [],
                                            "tools": [GET, UPDATE, "SessionSend"]
                                        }),
                                    )
                                    .with_usage(Usage::new(25, 8))
                                    .finish(FinishReason::ToolCalls)
                            } else {
                                TurnPlan::new()
                                    .push_tool_call(
                                        format!("upd-child-{n}"),
                                        UPDATE,
                                        json!({
                                            "shell": { "titles": false }
                                        }),
                                    )
                                    .with_usage(Usage::new(25, 8))
                                    .finish(FinishReason::ToolCalls)
                            };
                            Some(plan)
                        }
                    }
                })
                .start()
                .await
                .expect("start mock ai");

            let dir = tempfile::tempdir().expect("tempdir");
            let ws_dir = dir.path().join("ws");
            std::fs::create_dir_all(&ws_dir).expect("create workspace dir");
            let root = Arc::new(
                RootOwner::create(
                    &dir.path().join("root"),
                    &RootNamespaces {
                        ownership: dir.path().join("ownership"),
                        control: dir.path().join("control"),
                    },
                )
                .expect("create root"),
            );
            let config = Arc::new(
                ConfigurationStore::for_root(root.clone())
                    .await
                    .expect("open config"),
            );

            let provider = json!({
                "packageId": "maka.providers",
                "entryId": "maka.providers",
                "scope": "profile",
                "name": "openai-compatible"
            });
            let base = mock.base_url();
            let CatalogMutationResult::Committed {
                connection: Some(connection),
                ..
            } = config
                .create_connection(
                    serde_json::from_value(json!({
                        "expectedCatalogRevision": 0,
                        "connection": {
                            "slug": "settings-boundary-fixture",
                            "name": "Settings Boundary Fixture",
                            "provider": provider,
                            "configuration": { "baseUrl": base },
                            "enabled": true,
                            "enabledModelIds": ["settings-fixture"],
                            "modelOverrides": {
                                "settings-fixture": { "contextWindow": 128000, "codeMode": false }
                            }
                        }
                    }))
                    .expect("connection input"),
                )
                .await
                .expect("create connection")
            else {
                panic!("expected committed connection");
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
                                "slug": "settings-boundary-fixture",
                                "configuration": { "baseUrl": base }
                            },
                            "configuration": { "baseUrl": base }
                        },
                        "authentication": {
                            "method": "api-key",
                            "input": { "apiKey": "settings-test-key" }
                        }
                    }))
                    .expect("login input"),
                )
                .await
                .expect("prepare credential")
            else {
                panic!("expected ready login");
            };
            assert!(login.claim().await.expect("claim login"));
            assert!(matches!(
                login
                    .complete(
                        Credential {
                            secret: "settings-test-key".into(),
                            refresh_at: None,
                        },
                        1,
                    )
                    .await
                    .expect("complete login"),
                LoginCompletion::Committed(_)
            ));
            let catalog_rev = config.catalog().await.expect("catalog").revision;
            assert!(matches!(
                config
                    .set_default_target(
                        serde_json::from_value(json!({
                            "expectedCatalogRevision": catalog_rev,
                            "target": {
                                "connectionId": connection.connection_id,
                                "modelId": "settings-fixture"
                            }
                        }))
                        .expect("default target"),
                    )
                    .await
                    .expect("set default target"),
                CatalogMutationResult::Committed { .. }
            ));

            let mut migrations = ROOT_MIGRATIONS.to_vec();
            migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
            let store = Arc::new(
                RootStore::open(root.clone(), &migrations)
                    .await
                    .expect("open root store"),
            );
            let data = store.data_writer().expect("data writer");
            let state = maka_agent_state::Store::new(
                data.clone(),
                maka_agent_state::DriverDomain::new(data).expect("driver domain"),
            )
            .expect("agent state");

            let (tx, rx) = oneshot::channel::<NativeServices>();
            let tx = Arc::new(AsyncMutex::new(Some(tx)));
            let mut native = NativeRegistry::default();
            crate::provide(
                &mut native,
                Arc::new(maka_providers::catalog::Catalog::new(
                    maka_providers::catalog::Snapshot::bundled().expect("bundled catalog"),
                )),
                state,
                std::env::current_exe().expect("current exe"),
            )
            .expect("provide agent");
            native
                .insert(
                    "test.gateway".into(),
                    Arc::new(move |ctx, _| {
                        let tx = tx.clone();
                        Box::pin(async move {
                            if let Some(sender) = tx.lock().await.take() {
                                let _ = sender.send(ctx.services());
                            }
                            NativeActivation {
                                exports: Ok(BTreeMap::new()),
                                owner: Arc::new(()),
                            }
                        })
                    }),
                )
                .expect("insert gateway");

            let agent_pkg = test_pkg(
                "test.agent",
                Declaration {
                    host: Some(EntryDeclaration {
                        implementation: Implementation::Native {
                            implementation: crate::IMPLEMENTATION.into(),
                        },
                        configuration: crate::configuration_schema().into(),
                        imports: BTreeMap::new(),
                        exports: BTreeMap::from([(
                            crate::EXPORT.into(),
                            Export {
                                contract: crate::contract(),
                                availability: Availability::Required,
                            },
                        )]),
                    }),
                    hosts: BTreeMap::new(),
                    ui: None,
                    composition: None,
                },
            );
            let gateway_pkg = test_pkg(
                "test.gateway",
                Declaration {
                    host: Some(EntryDeclaration {
                        implementation: Implementation::Native {
                            implementation: "test.gateway".into(),
                        },
                        configuration: json!({"type": "object"}).into(),
                        imports: BTreeMap::from([(
                            "agent".into(),
                            Import {
                                contract: crate::contract(),
                                cardinality: Cardinality::One,
                            },
                        )]),
                        exports: BTreeMap::new(),
                    }),
                    hosts: BTreeMap::new(),
                    ui: None,
                    composition: None,
                },
            );

            let deployment = Uuid::new_v4();
            let gateway_key = Uuid::from_u128(1);
            let source = store
                .commit_application(
                    deployment,
                    0,
                    serde_json::from_value(json!({
                        "instances": {
                            "agent": {
                                "key": Uuid::from_u128(2),
                                "package": { "source": "pinned", "package": agent_pkg.application_ref() },
                                "usePackage": "host",
                                "configuration": {
                                    "values": {
                                        "permissions": {
                                            "access": "danger_full_access",
                                            "requestPermissions": true
                                        },
                                        "tools": [
                                            serde_json::to_value(maka_agent_api::contract::ServiceTool {
                                                nestable: false,
                                                input: Default::default(),
                                                presentation: None,
                                                title: None,
                                                result: maka_agent_api::contract::ToolResult::Json,
                                                confirmation: maka_agent_api::contract::ToolConfirmation::Preapproved,
                                                name: "SessionCreate".into(),
                                                description: "Create a child session.".into(),
                                                target: maka_plugin_core::contract::ServiceTarget::Export {
                                                    name: crate::EXPORT.into(),
                                                },
                                                method: "sessionCreate".into(),
                                            })
                                            .expect("SessionCreate tool"),
                                            serde_json::to_value(maka_agent_api::contract::ServiceTool {
                                                nestable: false,
                                                input: Default::default(),
                                                presentation: None,
                                                title: None,
                                                result: maka_agent_api::contract::ToolResult::Json,
                                                confirmation: maka_agent_api::contract::ToolConfirmation::Preapproved,
                                                name: "SessionSend".into(),
                                                description: "Send a message to another session.".into(),
                                                target: maka_plugin_core::contract::ServiceTarget::Export {
                                                    name: crate::EXPORT.into(),
                                                },
                                                method: "sessionSend".into(),
                                            })
                                            .expect("SessionSend tool")
                                        ]
                                    }
                                }
                            },
                            "gateway": {
                                "key": gateway_key,
                                "package": { "source": "pinned", "package": gateway_pkg.application_ref() },
                                "usePackage": "host",
                                "bindings": {
                                    "agent": [{"kind": "instance", "path": ["agent"], "export": crate::EXPORT}]
                                }
                            }
                        }
                    }))
                    .expect("application spec"),
                    vec![],
                    vec![agent_pkg, gateway_pkg],
                )
                .await
                .expect("commit application");

            let configuration = HostConfiguration::PublicHost {
                endpoints: serde_json::from_value(json!({
                    "agent": {
                        "consumer": [gateway_key],
                        "import": "agent",
                        "grant": {
                            "methods": [
                                "create",
                                "sessionCreate",
                                "send",
                                "work",
                                "workReadiness",
                                "pendingInteractions",
                                "interaction",
                                "respond"
                            ],
                            "recovery": false
                        }
                    }
                }))
                .expect("endpoints"),
                product_methods: Default::default(),
            };
            store
                .select_committed_application_launch(
                    source,
                    serde_json::to_value(&configuration).expect("host config json"),
                )
                .await
                .expect("select launch");

            let _host = Host::open_with_options(
                store,
                deployment,
                native,
                None,
                configuration,
                Options {
                    lifecycle_mode: LifecycleMode::Ephemeral,
                    ..Default::default()
                },
            )
            .await
            .expect("open host");
            let services = rx.await.expect("gateway services");

            async fn query_agent(req: &NativeRequest, method: &str, input: Value) -> Value {
                req.call("agent", 0, method.into(), input, Attachments::new())
                    .expect("call")
                    .await
                    .expect("query response")
            }
            async fn mutate_agent(req: &NativeRequest, method: &str, input: Value) -> Value {
                let reply = req
                    .mutate(
                        "agent",
                        0,
                        method.into(),
                        input,
                        Uuid::new_v4(),
                        json!({}),
                        Attachments::new(),
                    )
                    .expect("mutate")
                    .await
                    .expect("mutate response");
                returned_result(&reply).expect("mutate result")
            }
            let user_req = || {
                services
                    .request(
                        Identity::Remote {
                            request_id: Uuid::new_v4(),
                        },
                        CancellationToken::new(),
                    )
                    .expect("user request")
            };
            async fn wait_done(services: &NativeServices, session_id: &str, message_id: &str) {
                let req = services
                    .request(
                        Identity::Remote {
                            request_id: Uuid::new_v4(),
                        },
                        CancellationToken::new(),
                    )
                    .expect("user request");
                let target = json!({ "kind": "message", "messageId": message_id });
                loop {
                    let work = query_agent(
                        &req,
                        "work",
                        json!({ "sessionId": session_id, "target": target }),
                    )
                    .await;
                    if work["kind"] == "delivered" {
                        let state = work["execution"]["state"]["kind"].as_str().unwrap_or("");
                        if state == "completed" {
                            break;
                        }
                        assert!(
                            matches!(state, "admitted" | "running" | "waiting"),
                            "unexpected run state: {work}"
                        );
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }
            async fn wait_pending_service_approval(
                services: &NativeServices,
                session_id: &str,
            ) -> Value {
                let req = services
                    .request(
                        Identity::Remote {
                            request_id: Uuid::new_v4(),
                        },
                        CancellationToken::new(),
                    )
                    .expect("user request");
                loop {
                    let pending = query_agent(
                        &req,
                        "pendingInteractions",
                        json!({ "sessionId": session_id }),
                    )
                    .await;
                    if let Some(entry) = pending["entries"].as_array().and_then(|items| items.first())
                    {
                        return entry.clone();
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }
            async fn create_ordinary(
                services: &NativeServices,
                ws_path: &str,
                connection_id: &str,
                title: &str,
            ) -> String {
                let req = services
                    .request(
                        Identity::Remote {
                            request_id: Uuid::new_v4(),
                        },
                        CancellationToken::new(),
                    )
                    .expect("user request");
                let created = mutate_agent(
                    &req,
                    "create",
                    json!({
                        "title": title,
                        "automaticTitle": false,
                        "labels": [],
                        "tools": [GET, UPDATE, "SessionCreate", "SessionSend"],
                        "workspace": { "kind": "directory", "path": ws_path },
                        "backend": {
                            "kind": "model",
                            "connectionId": connection_id,
                            "modelId": "settings-fixture",
                            "thinkingLevel": null
                        }
                    }),
                )
                .await;
                assert_eq!(created["kind"], "created", "{created}");
                created["session"]["id"]
                    .as_str()
                    .expect("session id")
                    .to_owned()
            }

            let ws_path = ws_dir.to_string_lossy().into_owned();
            let connection_id = connection.connection_id.clone();

            // 1. WorkspaceWrite: SettingsGet -> SettingsUpdate triggers real ServiceApproval -> Allow commits.
            let session_ww =
                create_ordinary(&services, &ws_path, &connection_id, "Settings Approval").await;
            let msg1 = mutate_agent(
                &user_req(),
                "send",
                json!({ "sessionId": session_ww, "message": "approve-flow" }),
            )
            .await;
            assert_eq!(msg1["kind"], "queued", "{msg1}");
            let approval = wait_pending_service_approval(&services, &session_ww).await;
            assert_eq!(approval["kind"], "service_approval");
            let request_id = approval["requestId"].as_str().expect("request id").to_owned();
            let detail = query_agent(
                &user_req(),
                "interaction",
                json!({ "sessionId": session_ww, "requestId": request_id }),
            )
            .await;
            assert_eq!(detail["request"]["toolName"], UPDATE);
            assert_eq!(detail["request"]["service"], "settings");
            assert!(
                detail["request"]["method"]
                    .as_str()
                    .is_some_and(|m| m.contains("language: \"auto\" -> \"ja\"")),
                "expected diff summary in service approval method: {detail}"
            );
            let approved = mutate_agent(
                &user_req(),
                "respond",
                json!({
                    "sessionId": session_ww,
                    "requestId": request_id,
                    "answer": { "kind": "service_approval", "decision": "allow" }
                }),
            )
            .await;
            assert_eq!(approved["kind"], "recorded", "{approved}");
            wait_done(&services, &session_ww, msg1["messageId"].as_str().unwrap()).await;
            let snap1 = config.runtime_policy().await.expect("policy after allow");
            assert_eq!(snap1.revision, 1);
            assert_eq!(snap1.policy.language, Some(LanguagePreference::from_locale("ja")));

            // 2. WorkspaceWrite: SettingsUpdate -> user denies ServiceApproval -> policy unchanged.
            let msg2 = mutate_agent(
                &user_req(),
                "send",
                json!({ "sessionId": session_ww, "message": "deny-flow" }),
            )
            .await;
            let approval2 = wait_pending_service_approval(&services, &session_ww).await;
            let request_id2 = approval2["requestId"].as_str().expect("request id").to_owned();
            let denied = mutate_agent(
                &user_req(),
                "respond",
                json!({
                    "sessionId": session_ww,
                    "requestId": request_id2,
                    "answer": { "kind": "service_approval", "decision": "deny" }
                }),
            )
            .await;
            assert_eq!(denied["kind"], "recorded", "{denied}");
            wait_done(&services, &session_ww, msg2["messageId"].as_str().unwrap()).await;
            let snap2 = config.runtime_policy().await.expect("policy after deny");
            assert_eq!(snap2.revision, 1);
            assert_eq!(snap2.policy.personalization.display_name, "");

            // 3. DangerFullAccess: direct update succeeds without approval (including memory.*).
            assert!(matches!(
                config
                    .set_chat_defaults(
                        snap2.revision,
                        ChatDefaults {
                            sandbox_mode: SandboxMode::DangerFullAccess,
                        },
                    )
                    .await
                    .expect("set chat defaults"),
                RuntimePolicyMutationResult::Committed { revision: 2 }
            ));
            let session_full =
                create_ordinary(&services, &ws_path, &connection_id, "Settings Full Access").await;
            let msg3 = mutate_agent(
                &user_req(),
                "send",
                json!({ "sessionId": session_full, "message": "full-access-flow" }),
            )
            .await;
            wait_done(&services, &session_full, msg3["messageId"].as_str().unwrap()).await;
            let snap3 = config.runtime_policy().await.expect("policy after direct");
            assert_eq!(snap3.revision, 3);
            assert!(snap3.policy.memory.agent_read_enabled);
            assert_eq!(snap3.policy.compaction_prompt, None);

            // 4. Child session (parent_session_id.is_some()) is denied with PolicyDenied.
            let msg_spawn = mutate_agent(
                &user_req(),
                "send",
                json!({ "sessionId": session_full, "message": "spawn-child" }),
            )
            .await;
            wait_done(&services, &session_full, msg_spawn["messageId"].as_str().unwrap()).await;
            let child_id = {
                let outputs = captured_tool_results.lock().await;
                outputs
                    .iter()
                    .rev()
                    .find_map(|raw| serde_json::from_str::<Value>(raw).ok())
                    .and_then(|v| v["session"]["id"].as_str().map(str::to_owned))
                    .expect("SessionCreate tool output must include child session id")
            };
            let msg4 = mutate_agent(
                &user_req(),
                "send",
                json!({ "sessionId": child_id, "message": "child-flow" }),
            )
            .await;
            wait_done(&services, &child_id, msg4["messageId"].as_str().unwrap()).await;
            let snap4 = config.runtime_policy().await.expect("policy after child");
            assert_eq!(snap4.revision, 3);
            assert!(snap4.policy.shell.titles);
            let tool_outputs = captured_tool_results.lock().await;
            assert!(
                tool_outputs
                    .iter()
                    .any(|output| output.contains("child or worker sessions")),
                "expected child session PolicyDenied in tool outputs: {tool_outputs:?}"
            );
            drop(tool_outputs);

            // 5. P0 regression guard: Ordinary DangerFullAccess session receiving a non-human
            // MessageOrigin::Session steer in completed historical Step 2 must NOT AllowDirect in Step 3.
            *full_session_slot.lock().await = Some(session_full.clone());
            let msg5 = mutate_agent(
                &user_req(),
                "send",
                json!({ "sessionId": session_full, "message": "full-access-steered-flow" }),
            )
            .await;
            assert_eq!(msg5["kind"], "queued", "{msg5}");
            full_step1_rx.await.expect("full-access step 1 started");
            let child_steer = mutate_agent(
                &user_req(),
                "send",
                json!({ "sessionId": child_id, "message": "steer-parent-session" }),
            )
            .await;
            assert_eq!(child_steer["kind"], "queued", "{child_steer}");
            wait_done(&services, &child_id, child_steer["messageId"].as_str().unwrap()).await;
            let _ = full_steered_tx.send(());

            // Must pop ServiceApproval (never AllowDirect!) even though Step 2 is historical.
            let approval5 = wait_pending_service_approval(&services, &session_full).await;
            assert_eq!(approval5["kind"], "service_approval");
            let req5 = approval5["requestId"].as_str().expect("req5").to_owned();
            let denied5 = mutate_agent(
                &user_req(),
                "respond",
                json!({
                    "sessionId": session_full,
                    "requestId": req5,
                    "answer": { "kind": "service_approval", "decision": "deny" }
                }),
            )
            .await;
            assert_eq!(denied5["kind"], "recorded", "{denied5}");
            wait_done(&services, &session_full, msg5["messageId"].as_str().unwrap()).await;
            let snap5 = config
                .runtime_policy()
                .await
                .expect("policy after historical untrusted steer");
            assert_eq!(snap5.revision, 3);
            assert!(snap5.policy.shell.titles);
        })
        .await
        .expect("settings tools boundary test timed out");
    }

    #[tokio::test]
    async fn bot_settings_update_requires_confirmation_even_in_full_access_and_guards_unattended_turns()
     {
        tokio::time::timeout(Duration::from_secs(45), async {
            const TEST_CHANNEL_PROVIDER: &str = "community.channel.settings_boundary";

            let captured_tool_results: Arc<AsyncMutex<Vec<String>>> =
                Arc::new(AsyncMutex::new(Vec::new()));
            let calls = Arc::new(AtomicUsize::new(0));
            let (worker2_wakeup_tx, worker2_wakeup_rx) = oneshot::channel::<()>();
            let worker2_wakeup_tx = Arc::new(AsyncMutex::new(Some(worker2_wakeup_tx)));
            let (steer_sent_tx, steer_sent_rx) = oneshot::channel::<()>();
            let steer_sent_rx = Arc::new(AsyncMutex::new(Some(steer_sent_rx)));

            let mock = MockAiBuilder::new()
                .control(ControlPlaneConfig {
                    models: vec![ModelEntry::simple("settings-fixture")],
                    ..Default::default()
                })
                .handler_async({
                    let calls = calls.clone();
                    let captured = captured_tool_results.clone();
                    let worker2_wakeup_tx = worker2_wakeup_tx.clone();
                    let steer_sent_rx = steer_sent_rx.clone();
                    move |req, _ctx| {
                        let calls = calls.clone();
                        let captured = captured.clone();
                        let worker2_wakeup_tx = worker2_wakeup_tx.clone();
                        let steer_sent_rx = steer_sent_rx.clone();
                        async move {
                            let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
                            let last_user_text = req
                                .messages
                                .iter()
                                .rev()
                                .find(|m| m.role == NormalizedRole::User)
                                .map(|m| m.text.as_str())
                                .unwrap_or("");
                            let last_tool_text = req
                                .messages
                                .iter()
                                .rev()
                                .find(|m| m.role == NormalizedRole::Tool)
                                .map(|m| m.text.clone());
                            let last_is_tool = req
                                .messages
                                .last()
                                .is_some_and(|m| m.role == NormalizedRole::Tool);
                            if last_is_tool && let Some(text) = &last_tool_text {
                                captured.lock().await.push(text.clone());
                            }
                            let any_user_contains = |needle: &str| {
                                req.messages
                                    .iter()
                                    .any(|m| m.role == NormalizedRole::User && m.text.contains(needle))
                            };
                            let is_bot_request = req
                                .tools
                                .iter()
                                .any(|tool| tool.name == crate::owner::bot::SEND_USER);

                            if !is_bot_request {
                                let reply = if last_user_text.contains("unattended-worker-job") {
                                    "UNATTENDED_WORKER_DONE"
                                } else {
                                    "STEERED_WORKER_DONE"
                                };
                                return Some(
                                    TurnPlan::new()
                                        .push_text(reply)
                                        .with_usage(Usage::new(10, 5))
                                        .finish(FinishReason::Stop),
                                );
                            }

                            let send_user = |id: String, msg: &str| {
                                TurnPlan::new()
                                    .push_tool_call(
                                        format!("call-su-{n}"),
                                        crate::owner::bot::SEND_USER,
                                        json!({
                                            "messageId": id,
                                            "messages": [{ "text": msg }]
                                        }),
                                    )
                                    .with_usage(Usage::new(10, 5))
                                    .finish(FinishReason::ToolCalls)
                            };
                            let sleep_turn = || {
                                TurnPlan::new()
                                    .push_tool_call(
                                        format!("call-sleep-{n}"),
                                        crate::owner::bot::SLEEP,
                                        json!({}),
                                    )
                                    .with_usage(Usage::new(10, 5))
                                    .finish(FinishReason::ToolCalls)
                            };

                            let tools_after_last_user = req
                                .messages
                                .iter()
                                .rposition(|m| m.role == NormalizedRole::User)
                                .map(|pos| {
                                    req.messages[pos + 1..]
                                        .iter()
                                        .filter(|m| m.role == NormalizedRole::Tool)
                                        .count()
                                })
                                .unwrap_or(0);

                            if last_user_text.contains("bot-steer-change-to-fr") {
                                if tools_after_last_user == 0 {
                                    // Step 2 (consumes steering): call SettingsGet first so Step 2
                                    // completes and becomes a historical step omitted by sparse frontiers.
                                    return Some(
                                        TurnPlan::new()
                                            .push_tool_call(
                                                format!("call-steer-get-{n}"),
                                                GET,
                                                json!({}),
                                            )
                                            .with_usage(Usage::new(10, 5))
                                            .finish(FinishReason::ToolCalls),
                                    );
                                }
                                if tools_after_last_user == 1 {
                                    // Step 3 (after historical Step 2 consumed steering): call SettingsUpdate.
                                    return Some(
                                        TurnPlan::new()
                                            .push_tool_call(
                                                format!("call-steer-upd-{n}"),
                                                UPDATE,
                                                json!({ "language": "fr" }),
                                            )
                                            .with_usage(Usage::new(10, 5))
                                            .finish(FinishReason::ToolCalls),
                                    );
                                }
                                return Some(sleep_turn());
                            }

                            if last_is_tool {
                                let tool_text = last_tool_text.as_deref().unwrap_or("");
                                if let Ok(val) = serde_json::from_str::<Value>(tool_text)
                                    && let Some(worker_id) = val["session"]["id"].as_str()
                                {
                                    let job = if last_user_text.contains("bot-spawn-unattended-worker") {
                                        "unattended-worker-job"
                                    } else {
                                        "steered-worker-job"
                                    };
                                    return Some(
                                        TurnPlan::new()
                                            .push_tool_call(
                                                format!("call-ssend-{n}"),
                                                "SessionSend",
                                                json!({ "sessionId": worker_id, "message": job }),
                                            )
                                            .with_usage(Usage::new(10, 5))
                                            .finish(FinishReason::ToolCalls),
                                    );
                                }
                                if tool_text.contains(r#""messageId""#) && tool_text.contains(r#""kind":"queued""#) {
                                    return Some(sleep_turn());
                                }
                                if tool_text.contains("Sent ") || tool_text.contains("Already sent:") {
                                    return Some(sleep_turn());
                                }
                                if any_user_contains("channel-change-settings") {
                                    if tool_text.contains("messaging channels") {
                                        return Some(send_user(
                                            format!("chan-reply-{n}"),
                                            "Please confirm settings changes in the Maka desktop app.",
                                        ));
                                    }
                                    // Continuation after the previous IM channel run slept: attempt
                                    // SettingsUpdate again so lineage enforcement is exercised.
                                    return Some(
                                        TurnPlan::new()
                                            .push_tool_call(
                                                format!("call-bot-chan-cont-upd-{n}"),
                                                UPDATE,
                                                json!({ "language": "es" }),
                                            )
                                            .with_usage(Usage::new(10, 5))
                                            .finish(FinishReason::ToolCalls),
                                    );
                                }
                                return Some(sleep_turn());
                            }

                            let plan = if last_user_text.contains("bot-approve-full-access") {
                                TurnPlan::new()
                                    .push_tool_call(
                                        format!("call-bot-upd-allow-{n}"),
                                        UPDATE,
                                        json!({
                                            "language": "zh-CN",
                                            "shell": { "titles": false }
                                        }),
                                    )
                                    .with_usage(Usage::new(10, 5))
                                    .finish(FinishReason::ToolCalls)
                            } else if last_user_text.contains("bot-deny-full-access") {
                                TurnPlan::new()
                                    .push_tool_call(
                                        format!("call-bot-upd-deny-{n}"),
                                        UPDATE,
                                        json!({
                                            "personalization": { "displayName": "Blocked" }
                                        }),
                                    )
                                    .with_usage(Usage::new(10, 5))
                                    .finish(FinishReason::ToolCalls)
                            } else if last_user_text.contains("bot-spawn-unattended-worker") {
                                TurnPlan::new()
                                    .push_tool_call(
                                        format!("call-bot-create-w1-{n}"),
                                        "SessionCreate",
                                        json!({ "title": "Worker 1: unattended" }),
                                    )
                                    .with_usage(Usage::new(10, 5))
                                    .finish(FinishReason::ToolCalls)
                            } else if last_user_text.contains("bot-spawn-steered-worker") {
                                TurnPlan::new()
                                    .push_tool_call(
                                        format!("call-bot-create-w2-{n}"),
                                        "SessionCreate",
                                        json!({ "title": "Worker 2: steered" }),
                                    )
                                    .with_usage(Usage::new(10, 5))
                                    .finish(FinishReason::ToolCalls)
                            } else if last_user_text.contains("UNATTENDED_WORKER_DONE") {
                                TurnPlan::new()
                                    .push_tool_call(
                                        format!("call-bot-unattended-upd-{n}"),
                                        UPDATE,
                                        json!({ "language": "de" }),
                                    )
                                    .with_usage(Usage::new(10, 5))
                                    .finish(FinishReason::ToolCalls)
                            } else if last_user_text.contains("STEERED_WORKER_DONE")
                                && !any_user_contains("bot-steer-change-to-fr")
                            {
                                if let Some(tx) = worker2_wakeup_tx.lock().await.take() {
                                    let _ = tx.send(());
                                }
                                if let Some(rx) = steer_sent_rx.lock().await.take() {
                                    let _ = rx.await;
                                }
                                send_user(format!("worker2-done-{n}"), "Worker 2 finished.")
                            } else if any_user_contains("channel-change-settings") {
                                // Both the initial IM channel turn and a subsequent Continuation turn
                                // attempt SettingsUpdate; both must be denied without hanging.
                                let lang = if req.messages.iter().any(|m| {
                                    m.role == NormalizedRole::Tool
                                        && m.text.contains("messaging channels")
                                }) {
                                    "es"
                                } else {
                                    "ko"
                                };
                                TurnPlan::new()
                                    .push_tool_call(
                                        format!("call-bot-chan-upd-{n}"),
                                        UPDATE,
                                        json!({ "language": lang }),
                                    )
                                    .with_usage(Usage::new(10, 5))
                                    .finish(FinishReason::ToolCalls)
                            } else {
                                sleep_turn()
                            };
                            Some(plan)
                        }
                    }
                })
                .start()
                .await
                .expect("start mock ai");

            let temp = tempfile::tempdir().expect("tempdir");
            let ws_dir = temp.path().join("workspace");
            std::fs::create_dir_all(&ws_dir).expect("workspace dir");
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
            let config = Arc::new(
                ConfigurationStore::for_root(root.clone())
                    .await
                    .expect("open config"),
            );
            // Configure DangerFullAccess BEFORE opening Bot so Bot runs under DangerFullAccess.
            assert!(matches!(
                config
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

            let provider = json!({
                "packageId": "maka.providers",
                "entryId": "maka.providers",
                "scope": "profile",
                "name": "openai-compatible"
            });
            let base = mock.base_url();
            let CatalogMutationResult::Committed {
                connection: Some(connection),
                ..
            } = config
                .create_connection(
                    serde_json::from_value(json!({
                        "expectedCatalogRevision": 0,
                        "connection": {
                            "slug": "bot-settings-boundary-fixture",
                            "name": "Bot Settings Boundary Fixture",
                            "provider": provider,
                            "configuration": { "baseUrl": base },
                            "enabled": true,
                            "enabledModelIds": ["settings-fixture"],
                            "modelOverrides": {
                                "settings-fixture": { "contextWindow": 128000, "codeMode": false }
                            }
                        }
                    }))
                    .expect("connection input"),
                )
                .await
                .expect("create connection")
            else {
                panic!("expected committed connection");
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
                                "slug": "bot-settings-boundary-fixture",
                                "configuration": { "baseUrl": base }
                            },
                            "configuration": { "baseUrl": base }
                        },
                        "authentication": {
                            "method": "api-key",
                            "input": { "apiKey": "settings-test-key" }
                        }
                    }))
                    .expect("login input"),
                )
                .await
                .expect("prepare credential")
            else {
                panic!("expected ready login");
            };
            assert!(login.claim().await.expect("claim login"));
            assert!(matches!(
                login
                    .complete(
                        Credential {
                            secret: "settings-test-key".into(),
                            refresh_at: None,
                        },
                        1,
                    )
                    .await
                    .expect("complete credential"),
                LoginCompletion::Committed { .. }
            ));
            let catalog_rev = config.catalog().await.expect("catalog").revision;
            assert!(matches!(
                config
                    .set_default_target(
                        serde_json::from_value(json!({
                            "expectedCatalogRevision": catalog_rev,
                            "target": {
                                "connectionId": connection.connection_id,
                                "modelId": "settings-fixture"
                            }
                        }))
                        .expect("default target"),
                    )
                    .await
                    .expect("set default target"),
                CatalogMutationResult::Committed { .. }
            ));

            let mut migrations = ROOT_MIGRATIONS.to_vec();
            migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
            let store = Arc::new(
                RootStore::open(root.clone(), &migrations)
                    .await
                    .expect("open root store"),
            );
            let data = store.data_writer().expect("data writer");
            let state = maka_agent_state::Store::new(
                data.clone(),
                maka_agent_state::DriverDomain::new(data).expect("driver domain"),
            )
            .expect("agent state");

            let (tx, rx) = oneshot::channel::<NativeServices>();
            let tx = Arc::new(AsyncMutex::new(Some(tx)));
            let mut native = NativeRegistry::default();
            crate::provide(
                &mut native,
                Arc::new(maka_providers::catalog::Catalog::new(
                    maka_providers::catalog::Snapshot::bundled().expect("bundled catalog"),
                )),
                state,
                std::env::current_exe().expect("current exe"),
            )
            .expect("provide agent");
            native
                .insert(
                    "test.bot.gateway".into(),
                    Arc::new(move |ctx, _| {
                        let tx = tx.clone();
                        Box::pin(async move {
                            if let Some(sender) = tx.lock().await.take() {
                                let _ = sender.send(ctx.services());
                            }
                            NativeActivation {
                                exports: Ok(BTreeMap::new()),
                                owner: Arc::new(()),
                            }
                        })
                    }),
                )
                .expect("insert gateway");

            let agent_pkg = test_pkg(
                "test.bot.agent",
                Declaration {
                    host: Some(EntryDeclaration {
                        implementation: Implementation::Native {
                            implementation: crate::IMPLEMENTATION.into(),
                        },
                        configuration: crate::configuration_schema().into(),
                        imports: BTreeMap::new(),
                        exports: BTreeMap::from([(
                            crate::EXPORT.into(),
                            Export {
                                contract: crate::contract(),
                                availability: Availability::Required,
                            },
                        )]),
                    }),
                    hosts: BTreeMap::new(),
                    ui: None,
                    composition: None,
                },
            );
            let gateway_pkg = test_pkg(
                "test.bot.gateway",
                Declaration {
                    host: Some(EntryDeclaration {
                        implementation: Implementation::Native {
                            implementation: "test.bot.gateway".into(),
                        },
                        configuration: json!({"type": "object"}).into(),
                        imports: BTreeMap::from([(
                            "agent".into(),
                            Import {
                                contract: crate::contract(),
                                cardinality: Cardinality::One,
                            },
                        )]),
                        exports: BTreeMap::new(),
                    }),
                    hosts: BTreeMap::new(),
                    ui: None,
                    composition: None,
                },
            );

            let deployment = Uuid::new_v4();
            let agent_key = Uuid::from_u128(0xB071);
            let gateway_key = Uuid::from_u128(0x6A71);
            let source = store
                .commit_application(
                    deployment,
                    0,
                    serde_json::from_value(json!({
                        "instances": {
                            "bot": {
                                "key": agent_key,
                                "package": { "source": "pinned", "package": agent_pkg.application_ref() },
                                "usePackage": "host",
                                "configuration": {
                                    "values": {
                                        "bot": true,
                                        "permissions": {
                                            "access": "danger_full_access",
                                            "requestPermissions": true
                                        },
                                        "tools": [
                                            serde_json::to_value(maka_agent_api::contract::ServiceTool {
                                                nestable: false,
                                                input: Default::default(),
                                                presentation: None,
                                                title: None,
                                                result: maka_agent_api::contract::ToolResult::Json,
                                                confirmation: maka_agent_api::contract::ToolConfirmation::Preapproved,
                                                name: "SessionCreate".into(),
                                                description: "Create a worker session.".into(),
                                                target: maka_plugin_core::contract::ServiceTarget::Export {
                                                    name: crate::EXPORT.into(),
                                                },
                                                method: "sessionCreate".into(),
                                            })
                                            .expect("SessionCreate tool"),
                                            serde_json::to_value(maka_agent_api::contract::ServiceTool {
                                                nestable: false,
                                                input: Default::default(),
                                                presentation: None,
                                                title: None,
                                                result: maka_agent_api::contract::ToolResult::Json,
                                                confirmation: maka_agent_api::contract::ToolConfirmation::Preapproved,
                                                name: "SessionSend".into(),
                                                description: "Send a task to a worker session.".into(),
                                                target: maka_plugin_core::contract::ServiceTarget::Export {
                                                    name: crate::EXPORT.into(),
                                                },
                                                method: "sessionSend".into(),
                                            })
                                            .expect("SessionSend tool")
                                        ]
                                    }
                                }
                            },
                            "gateway": {
                                "key": gateway_key,
                                "package": { "source": "pinned", "package": gateway_pkg.application_ref() },
                                "usePackage": "host",
                                "bindings": {
                                    "agent": [{ "kind": "instance", "path": ["bot"], "export": crate::EXPORT }]
                                }
                            }
                        }
                    }))
                    .expect("application spec"),
                    vec![],
                    vec![agent_pkg, gateway_pkg],
                )
                .await
                .expect("commit application");

            let host_config = HostConfiguration::PublicHost {
                endpoints: serde_json::from_value(json!({
                    "agent": {
                        "consumer": [gateway_key],
                        "import": "agent",
                        "grant": {
                            "methods": [
                                "openBot",
                                "send",
                                "observe",
                                "queue",
                                "pendingInteractions",
                                "interaction",
                                "respond",
                                "sessionCreate",
                                "botOutbox",
                                "execution",
                                "continueRun"
                            ],
                            "recovery": false
                        }
                    }
                }))
                .expect("endpoints"),
                product_methods: Default::default(),
            };
            store
                .select_committed_application_launch(
                    source,
                    serde_json::to_value(&host_config).expect("host config json"),
                )
                .await
                .expect("select launch");

            let _host = Host::open_with_options(
                store.clone(),
                deployment,
                native,
                None,
                host_config,
                Options {
                    lifecycle_mode: LifecycleMode::Ephemeral,
                    ..Default::default()
                },
            )
            .await
            .expect("open host");

            let services = rx.await.expect("gateway services");
            let user_req = || -> NativeRequest {
                services
                    .request(
                        Identity::Remote {
                            request_id: Uuid::new_v4(),
                        },
                        CancellationToken::new(),
                    )
                    .expect("user request")
            };
            async fn mutate_agent(req: &NativeRequest, method: &str, input: Value) -> Value {
                let reply = req
                    .mutate(
                        "agent",
                        0,
                        method.into(),
                        input,
                        Uuid::new_v4(),
                        json!({}),
                        Attachments::new(),
                    )
                    .expect("mutate")
                    .await
                    .expect("mutate response");
                returned_result(&reply).expect("mutate result")
            }
            async fn query_agent(req: &NativeRequest, method: &str, input: Value) -> Value {
                req.call("agent", 0, method.into(), input, Attachments::new())
                    .expect("query")
                    .await
                    .expect("query result")
            }
            async fn wait_idle(services: &NativeServices, session_id: &str) {
                loop {
                    let req = services
                        .request(
                            Identity::Remote {
                                request_id: Uuid::new_v4(),
                            },
                            CancellationToken::new(),
                        )
                        .expect("req");
                    let obs = query_agent(&req, "observe", json!({ "sessionId": session_id })).await;
                    let queue = query_agent(&req, "queue", json!({ "sessionId": session_id })).await;
                    let running = !obs["run"].is_null();
                    let queued = queue["entries"]
                        .as_array()
                        .is_some_and(|entries| !entries.is_empty());
                    if !running && !queued {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            }
            async fn wait_pending_service_approval(
                services: &NativeServices,
                session_id: &str,
            ) -> Value {
                loop {
                    let req = services
                        .request(
                            Identity::Remote {
                                request_id: Uuid::new_v4(),
                            },
                            CancellationToken::new(),
                        )
                        .expect("req");
                    let pending = query_agent(
                        &req,
                        "pendingInteractions",
                        json!({ "sessionId": session_id }),
                    )
                    .await;
                    if let Some(entry) = pending["entries"]
                        .as_array()
                        .and_then(|entries| entries.first())
                        .cloned()
                    {
                        return entry;
                    }
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            }

            let ws_path = ws_dir.to_string_lossy().into_owned();
            let opened = mutate_agent(
                &user_req(),
                "openBot",
                json!({
                    "workspace": { "kind": "directory", "path": ws_path }
                }),
            )
            .await;
            assert_eq!(opened["kind"], "opened", "{opened}");
            let bot_id = opened["sessionId"]
                .as_str()
                .expect("bot session id")
                .to_owned();

            // A. MakaBot under DangerFullAccess: SettingsUpdate MUST still pop ServiceApproval card!
            let msg_a = mutate_agent(
                &user_req(),
                "send",
                json!({
                    "sessionId": bot_id,
                    "message": "bot-approve-full-access",
                    "backend": {
                        "kind": "model",
                        "connectionId": connection.connection_id,
                        "modelId": "settings-fixture",
                        "thinkingLevel": null
                    }
                }),
            )
            .await;
            assert_eq!(msg_a["kind"], "queued", "{msg_a}");
            let approval_a = wait_pending_service_approval(&services, &bot_id).await;
            assert_eq!(approval_a["kind"], "service_approval");
            let req_a = approval_a["requestId"].as_str().expect("req id").to_owned();
            let detail_a = query_agent(
                &user_req(),
                "interaction",
                json!({ "sessionId": bot_id, "requestId": req_a }),
            )
            .await;
            assert_eq!(detail_a["request"]["toolName"], UPDATE);
            assert_eq!(detail_a["request"]["service"], "settings");
            let method_a = detail_a["request"]["method"].as_str().unwrap_or("");
            assert!(
                method_a.contains(r#"language: "auto" -> "zh-CN""#)
                    && method_a.contains("shell.titles: true -> false"),
                "expected multi-field diff in Bot approval card: {detail_a}"
            );
            let before_allow = config.runtime_policy().await.expect("policy before allow");
            assert_eq!(before_allow.revision, 1);
            assert_eq!(before_allow.policy.language, None);
            assert!(before_allow.policy.shell.titles);

            let res_a = mutate_agent(
                &user_req(),
                "respond",
                json!({
                    "sessionId": bot_id,
                    "requestId": req_a,
                    "answer": { "kind": "service_approval", "decision": "allow" }
                }),
            )
            .await;
            assert_eq!(res_a["kind"], "recorded", "{res_a}");
            wait_idle(&services, &bot_id).await;
            let after_a = config.runtime_policy().await.expect("policy after allow");
            assert_eq!(after_a.revision, 2);
            assert_eq!(
                after_a.policy.language,
                Some(LanguagePreference::from_locale("zh-CN"))
            );
            assert!(!after_a.policy.shell.titles);

            // B. MakaBot under DangerFullAccess: Deny leaves settings untouched.
            let msg_b = mutate_agent(
                &user_req(),
                "send",
                json!({ "sessionId": bot_id, "message": "bot-deny-full-access" }),
            )
            .await;
            assert_eq!(msg_b["kind"], "queued", "{msg_b}");
            let approval_b = wait_pending_service_approval(&services, &bot_id).await;
            let req_b = approval_b["requestId"].as_str().expect("req id").to_owned();
            let res_b = mutate_agent(
                &user_req(),
                "respond",
                json!({
                    "sessionId": bot_id,
                    "requestId": req_b,
                    "answer": { "kind": "service_approval", "decision": "deny" }
                }),
            )
            .await;
            assert_eq!(res_b["kind"], "recorded", "{res_b}");
            wait_idle(&services, &bot_id).await;
            let after_b = config.runtime_policy().await.expect("policy after deny");
            assert_eq!(after_b.revision, 2);
            assert_eq!(after_b.policy.personalization.display_name, "");

            // C1. Pure unattended worker completion wakeup: SettingsUpdate is immediately PolicyDenied (never hangs).
            let msg_c1 = mutate_agent(
                &user_req(),
                "send",
                json!({ "sessionId": bot_id, "message": "bot-spawn-unattended-worker" }),
            )
            .await;
            assert_eq!(msg_c1["kind"], "queued", "{msg_c1}");
            loop {
                let denied_seen = captured_tool_results
                    .lock()
                    .await
                    .iter()
                    .any(|output| output.contains("session completion notifications"));
                if denied_seen {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            wait_idle(&services, &bot_id).await;
            let after_c1 = config.runtime_policy().await.expect("policy after c1");
            assert_eq!(after_c1.revision, 2);
            assert_eq!(
                after_c1.policy.language,
                Some(LanguagePreference::from_locale("zh-CN"))
            );

            // C2. Worker wakeup + local user steering message in same Bot turn:
            // NOT falsely rejected; pops confirmation card and commits upon user approval.
            let msg_c2 = mutate_agent(
                &user_req(),
                "send",
                json!({ "sessionId": bot_id, "message": "bot-spawn-steered-worker" }),
            )
            .await;
            assert_eq!(msg_c2["kind"], "queued", "{msg_c2}");
            worker2_wakeup_rx.await.expect("worker2 wakeup started");
            let steer = mutate_agent(
                &user_req(),
                "send",
                json!({
                    "sessionId": bot_id,
                    "message": "bot-steer-change-to-fr",
                    "delivery": "steer"
                }),
            )
            .await;
            assert_eq!(steer["kind"], "queued", "{steer}");
            let _ = steer_sent_tx.send(());

            let approval_c2 = wait_pending_service_approval(&services, &bot_id).await;
            let req_c2 = approval_c2["requestId"].as_str().expect("req id").to_owned();
            let detail_c2 = query_agent(
                &user_req(),
                "interaction",
                json!({ "sessionId": bot_id, "requestId": req_c2 }),
            )
            .await;
            assert!(
                detail_c2["request"]["method"]
                    .as_str()
                    .is_some_and(|m| m.contains(r#"language: "zh-CN" -> "fr""#)),
                "expected steered diff in Bot approval card: {detail_c2}"
            );
            let res_c2 = mutate_agent(
                &user_req(),
                "respond",
                json!({
                    "sessionId": bot_id,
                    "requestId": req_c2,
                    "answer": { "kind": "service_approval", "decision": "allow" }
                }),
            )
            .await;
            assert_eq!(res_c2["kind"], "recorded", "{res_c2}");
            wait_idle(&services, &bot_id).await;
            let after_c2 = config.runtime_policy().await.expect("policy after c2");
            assert_eq!(after_c2.revision, 3);
            assert_eq!(
                after_c2.policy.language,
                Some(LanguagePreference::from_locale("fr"))
            );

            // D. Real IM channel message -> SettingsUpdate is immediately PolicyDenied (never hangs channel).
            let channel_id = Uuid::new_v4();
            let Updated::Applied {
                revision: chan_rev,
                generation,
            } = config
                .save_channel(
                    deployment,
                    Save {
                        id: channel_id,
                        expected_revision: 0,
                        installation_id: InstanceId(vec![agent_key]),
                        provider_package: TEST_CHANNEL_PROVIDER.into(),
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
            assert!(matches!(
                config
                    .pair_channel(
                        deployment,
                        Pair {
                            id: channel_id,
                            expected_revision: chan_rev,
                            conversation_id: "conv-settings".into(),
                            sender_id: "user-im".into(),
                            decision: PairingDecision::Approved,
                            proactive_enabled: None,
                        },
                    )
                    .await
                    .expect("pair channel"),
                Updated::Applied { .. }
            ));
            let Admission::Accepted {
                sequence: chan_seq, ..
            } = config
                .channel_admit(
                    deployment,
                    TEST_CHANNEL_PROVIDER.into(),
                    channel_id,
                    generation,
                    Incoming {
                        conversation_id: "conv-settings".into(),
                        sender_id: "user-im".into(),
                        external_message_id: "im-settings-1".into(),
                        text: "channel-change-settings".into(),
                        reply_target: json!({ "chat": "conv-settings" }),
                    },
                )
                .await
                .expect("admit channel msg")
            else {
                panic!("expected accepted channel msg");
            };

            let mut watch = config.subscribe_changes().expect("config watch");
            let (outbox_items, feedback) = loop {
                watch.borrow_and_update();
                let OutboxPullResult::Ready { items, feedback } = config
                    .channel_outbox_pull(
                        deployment,
                        TEST_CHANNEL_PROVIDER.into(),
                        channel_id,
                        generation,
                        20,
                    )
                    .await
                    .expect("pull channel outbox")
                else {
                    panic!("expected ready pull");
                };
                if !items.is_empty()
                    && feedback
                        .iter()
                        .any(|f| f.sequence == chan_seq && f.stage == FeedbackStage::Completed)
                {
                    break (items, feedback);
                }
                tokio::select! {
                    _ = watch.changed() => {}
                    _ = tokio::time::sleep(Duration::from_millis(50)) => {}
                }
            };
            assert!(
                outbox_items
                    .iter()
                    .any(|item| item.text.contains("Maka desktop app")),
                "expected IM reply guiding user to desktop app: {outbox_items:?}, feedback={feedback:?}"
            );
            let tool_outputs = captured_tool_results.lock().await;
            assert!(
                tool_outputs
                    .iter()
                    .any(|output| output.contains("messaging channels")),
                "expected messaging-channel PolicyDenied in tool outputs: {tool_outputs:?}"
            );
            let after_d = config.runtime_policy().await.expect("policy after im");
            assert_eq!(after_d.revision, 3);
            assert_eq!(
                after_d.policy.language,
                Some(LanguagePreference::from_locale("fr"))
            );
            drop(tool_outputs);

            // E. P0 regression guard: Continuing the finished IM channel Run (Trigger::Continuation)
            // must trace lineage back to the IM root Run (even after the transient KV marker was pruned)
            // and still return PolicyDenied without hanging or mutating settings.
            wait_idle(&services, &bot_id).await;
            let obs_d = query_agent(&user_req(), "observe", json!({ "sessionId": bot_id })).await;
            let source_run_id = obs_d["latestRunId"]
                .as_str()
                .expect("latestRunId after IM channel turn")
                .to_owned();
            let exec_d = query_agent(
                &user_req(),
                "execution",
                json!({ "sessionId": bot_id, "runId": source_run_id }),
            )
            .await;
            let source_high_water = exec_d["execution"]["highWater"]
                .as_u64()
                .expect("execution highWater");
            let continued = mutate_agent(
                &user_req(),
                "continueRun",
                json!({
                    "sessionId": bot_id,
                    "sourceRunId": source_run_id,
                    "sourceHighWater": source_high_water,
                    "model": {
                        "connectionId": connection.connection_id,
                        "modelId": "settings-fixture",
                        "serviceTier": null
                    },
                    "thinkingLevel": null
                }),
            )
            .await;
            assert_eq!(continued["kind"], "started", "{continued}");
            wait_idle(&services, &bot_id).await;
            let channel_denials = captured_tool_results
                .lock()
                .await
                .iter()
                .filter(|output| output.contains("messaging channels"))
                .count();
            assert!(
                channel_denials >= 2,
                "expected Continuation from IM channel run to also return PolicyDenied (saw {channel_denials} denials)"
            );
            let after_e = config
                .runtime_policy()
                .await
                .expect("policy after im continuation");
            assert_eq!(after_e.revision, 3);
            assert_eq!(
                after_e.policy.language,
                Some(LanguagePreference::from_locale("fr"))
            );
        })
        .await
        .expect("bot settings boundary test timed out");
    }
}
