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
        PairingDecision, Remove, Save, Updated,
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
        ControlPlaneConfig, FinishReason, MockAiBuilder, MockAiServer, ModelEntry,
        NormalizedRequest, NormalizedRole, TurnPlan, Usage,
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
    use std::future::Future;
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

    type Policy = maka_agent_facts::configuration::policy::RuntimePolicySnapshot;

    const MODEL: &str = "settings-fixture";
    const AGENT_KEY: Uuid = Uuid::from_u128(0xB071);
    const GATEWAY_KEY: Uuid = Uuid::from_u128(0x6A71);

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

    fn tool_call(id: String, name: &str, input: Value) -> Option<TurnPlan> {
        Some(
            TurnPlan::new()
                .push_tool_call(id, name, input)
                .with_usage(Usage::new(25, 8))
                .finish(FinishReason::ToolCalls),
        )
    }

    fn reply(text: &str) -> Option<TurnPlan> {
        Some(
            TurnPlan::new()
                .push_text(text)
                .with_usage(Usage::new(20, 8))
                .finish(FinishReason::Stop),
        )
    }

    fn last_user(request: &NormalizedRequest) -> &str {
        request
            .messages
            .iter()
            .rev()
            .find(|message| message.role == NormalizedRole::User)
            .map_or("", |message| message.text.as_str())
    }

    fn last_tool(request: &NormalizedRequest) -> Option<&str> {
        request
            .messages
            .last()
            .filter(|message| message.role == NormalizedRole::Tool)
            .map(|message| message.text.as_str())
    }

    fn tools_after_last_user(request: &NormalizedRequest) -> usize {
        request
            .messages
            .iter()
            .rev()
            .take_while(|message| message.role != NormalizedRole::User)
            .filter(|message| message.role == NormalizedRole::Tool)
            .count()
    }

    #[derive(Default)]
    struct Script {
        calls: AtomicUsize,
        outputs: AsyncMutex<Vec<String>>,
        started: AsyncMutex<Option<oneshot::Sender<()>>>,
        release: AsyncMutex<Option<oneshot::Receiver<()>>>,
        target: AsyncMutex<Option<String>>,
    }

    impl Script {
        fn new() -> (Arc<Self>, oneshot::Receiver<()>, oneshot::Sender<()>) {
            let (started_tx, started_rx) = oneshot::channel();
            let (release_tx, release_rx) = oneshot::channel();
            let script = Self {
                started: AsyncMutex::new(Some(started_tx)),
                release: AsyncMutex::new(Some(release_rx)),
                ..Default::default()
            };
            (Arc::new(script), started_rx, release_tx)
        }

        async fn pause(&self) {
            if let Some(started) = self.started.lock().await.take() {
                let _ = started.send(());
            }
            if let Some(release) = self.release.lock().await.take() {
                let _ = release.await;
            }
        }

        async fn count(&self, needle: &str) -> usize {
            self.outputs
                .lock()
                .await
                .iter()
                .filter(|output| output.contains(needle))
                .count()
        }

        async fn wait_for(&self, needle: &str) {
            while self.count(needle).await == 0 {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        }
    }

    async fn mock_ai<F, Fut>(script: Arc<Script>, plan: F) -> MockAiServer
    where
        F: Fn(Arc<Script>, NormalizedRequest, usize) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Option<TurnPlan>> + Send + 'static,
    {
        MockAiBuilder::new()
            .control(ControlPlaneConfig {
                models: vec![ModelEntry::simple(MODEL)],
                ..Default::default()
            })
            .handler_async(move |request, _| {
                let n = script.calls.fetch_add(1, Ordering::SeqCst);
                let output = last_tool(&request).map(str::to_owned);
                let script = script.clone();
                let planned = plan(script.clone(), request, n);
                async move {
                    if let Some(output) = output {
                        script.outputs.lock().await.push(output);
                    }
                    planned.await
                }
            })
            .start()
            .await
            .expect("start mock ai")
    }

    fn package(id: &str, entry: EntryDeclaration) -> Package {
        let manifest = json!({
            "schemaVersion": 1,
            "id": id,
            "displayName": id,
            "description": "test",
            "application": Declaration {
                host: Some(entry),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        });
        Package::new(BTreeMap::from([(
            "maka.extension.json".into(),
            serde_json::to_vec(&manifest).expect("manifest json"),
        )]))
        .expect("test package")
    }

    fn service_tool(name: &str, method: &str) -> Value {
        serde_json::to_value(maka_agent_api::contract::ServiceTool {
            nestable: false,
            input: Default::default(),
            presentation: None,
            title: None,
            result: maka_agent_api::contract::ToolResult::Json,
            confirmation: maka_agent_api::contract::ToolConfirmation::Preapproved,
            name: name.into(),
            description: name.into(),
            target: maka_plugin_core::contract::ServiceTarget::Export {
                name: crate::EXPORT.into(),
            },
            method: method.into(),
        })
        .expect("service tool")
    }

    struct Boundary {
        services: NativeServices,
        _host: Arc<Host>,
        config: Arc<ConfigurationStore>,
        connection_id: String,
        deployment: Uuid,
        ws_path: String,
        _mock: MockAiServer,
        _temp: tempfile::TempDir,
    }

    impl Boundary {
        async fn open(mock: MockAiServer, bot: bool) -> Self {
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
                            "enabledModelIds": [MODEL],
                            "modelOverrides": {
                                MODEL: { "contextWindow": 128000, "codeMode": false }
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
            let catalog_revision = config.catalog().await.expect("catalog").revision;
            assert!(matches!(
                config
                    .set_default_target(
                        serde_json::from_value(json!({
                            "expectedCatalogRevision": catalog_revision,
                            "target": {
                                "connectionId": connection.connection_id,
                                "modelId": MODEL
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
                RootStore::open(root, &migrations)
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

            let agent_pkg = package(
                "test.agent",
                EntryDeclaration {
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
                },
            );
            let gateway_pkg = package(
                "test.gateway",
                EntryDeclaration {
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
                },
            );
            let mut values = json!({
                "permissions": {
                    "access": "danger_full_access",
                    "requestPermissions": true
                },
                "tools": [
                    service_tool("SessionCreate", "sessionCreate"),
                    service_tool("SessionSend", "sessionSend")
                ]
            });
            if bot {
                values["bot"] = json!(true);
            }
            let deployment = Uuid::new_v4();
            let source = store
                .commit_application(
                    deployment,
                    0,
                    serde_json::from_value(json!({
                        "instances": {
                            "agent": {
                                "key": AGENT_KEY,
                                "package": { "source": "pinned", "package": agent_pkg.application_ref() },
                                "usePackage": "host",
                                "configuration": { "values": values }
                            },
                            "gateway": {
                                "key": GATEWAY_KEY,
                                "package": { "source": "pinned", "package": gateway_pkg.application_ref() },
                                "usePackage": "host",
                                "bindings": {
                                    "agent": [{ "kind": "instance", "path": ["agent"], "export": crate::EXPORT }]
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
                        "consumer": [GATEWAY_KEY],
                        "import": "agent",
                        "grant": {
                            "methods": [
                                "create", "sessionCreate", "openBot", "send", "work", "observe",
                                "queue", "pendingInteractions", "interaction", "respond",
                                "execution", "continueRun"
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
            let host = Host::open_with_options(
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
            Self {
                services: rx.await.expect("gateway services"),
                _host: host,
                config,
                connection_id: connection.connection_id,
                deployment,
                ws_path: ws_dir.to_string_lossy().into_owned(),
                _mock: mock,
                _temp: temp,
            }
        }

        fn request(&self) -> NativeRequest {
            self.services
                .request(
                    Identity::Remote {
                        request_id: Uuid::new_v4(),
                    },
                    CancellationToken::new(),
                )
                .expect("user request")
        }

        async fn query(&self, method: &str, input: Value) -> Value {
            self.request()
                .call("agent", 0, method.into(), input, Attachments::new())
                .expect("call")
                .await
                .expect("query response")
        }

        async fn mutate(&self, method: &str, input: Value) -> Value {
            let reply = self
                .request()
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

        async fn policy(&self) -> Policy {
            self.config.runtime_policy().await.expect("runtime policy")
        }

        async fn create_session(&self, title: &str) -> String {
            let created = self
                .mutate(
                    "create",
                    json!({
                        "title": title,
                        "automaticTitle": false,
                        "labels": [],
                        "tools": [GET, UPDATE, "SessionCreate", "SessionSend"],
                        "workspace": { "kind": "directory", "path": self.ws_path },
                        "backend": self.backend()
                    }),
                )
                .await;
            assert_eq!(created["kind"], "created", "{created}");
            created["session"]["id"]
                .as_str()
                .expect("session id")
                .to_owned()
        }

        fn backend(&self) -> Value {
            json!({
                "kind": "model",
                "connectionId": self.connection_id,
                "modelId": MODEL,
                "thinkingLevel": null
            })
        }

        async fn send(&self, session: &str, message: Value) -> Value {
            let mut input = json!({ "sessionId": session });
            match message {
                Value::String(_) => input["message"] = message,
                Value::Object(fields) => input.as_object_mut().expect("send input").extend(fields),
                other => panic!("unsupported send message: {other}"),
            }
            let sent = self.mutate("send", input).await;
            assert_eq!(sent["kind"], "queued", "{sent}");
            sent
        }

        async fn approval(&self, session: &str) -> (String, String) {
            loop {
                let pending = self
                    .query("pendingInteractions", json!({ "sessionId": session }))
                    .await;
                if let Some(entry) = pending["entries"].as_array().and_then(|e| e.first()) {
                    assert_eq!(entry["kind"], "service_approval", "{entry}");
                    let request_id = entry["requestId"].as_str().expect("request id").to_owned();
                    let detail = self
                        .query(
                            "interaction",
                            json!({ "sessionId": session, "requestId": request_id }),
                        )
                        .await;
                    assert_eq!(detail["request"]["toolName"], UPDATE, "{detail}");
                    assert_eq!(detail["request"]["service"], "settings", "{detail}");
                    let method = detail["request"]["method"].as_str().expect("method");
                    return (request_id, method.to_owned());
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }

        async fn respond(&self, session: &str, request_id: &str, decision: &str) {
            let recorded = self
                .mutate(
                    "respond",
                    json!({
                        "sessionId": session,
                        "requestId": request_id,
                        "answer": { "kind": "service_approval", "decision": decision }
                    }),
                )
                .await;
            assert_eq!(recorded["kind"], "recorded", "{recorded}");
        }

        async fn decide(&self, session: &str, decision: &str) -> String {
            let (request_id, method) = self.approval(session).await;
            self.respond(session, &request_id, decision).await;
            method
        }

        async fn wait_done(&self, session: &str, sent: &Value) {
            let target = json!({ "kind": "message", "messageId": sent["messageId"] });
            loop {
                let work = self
                    .query("work", json!({ "sessionId": session, "target": target }))
                    .await;
                if work["kind"] == "delivered" {
                    let state = work["execution"]["state"]["kind"].as_str().unwrap_or("");
                    if state == "completed" {
                        return;
                    }
                    assert!(
                        matches!(state, "admitted" | "running" | "waiting"),
                        "unexpected run state: {work}"
                    );
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }

        async fn wait_idle(&self, session: &str) {
            loop {
                let observed = self.query("observe", json!({ "sessionId": session })).await;
                let queue = self.query("queue", json!({ "sessionId": session })).await;
                let queued = queue["entries"]
                    .as_array()
                    .is_some_and(|entries| !entries.is_empty());
                if observed["run"].is_null() && !queued {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        }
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
                    "memory": { "agentReadEnabled": true },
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

    #[tokio::test]
    async fn settings_tools_boundary_approval_denial_full_access_and_child_rejection() {
        tokio::time::timeout(Duration::from_secs(30), async {
            let (script, started, release) = Script::new();
            let fx = Boundary::open(mock_ai(script.clone(), ordinary_plan).await, false).await;

            let session_ww = fx.create_session("Settings Approval").await;
            let approve = fx.send(&session_ww, json!("approve-flow")).await;
            let method = fx.decide(&session_ww, "allow").await;
            assert!(method.contains(r#"language: "auto" -> "ja""#), "{method}");
            fx.wait_done(&session_ww, &approve).await;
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
            let session_full = fx.create_session("Settings Full Access").await;
            let direct = fx.send(&session_full, json!("full-access-flow")).await;
            fx.wait_done(&session_full, &direct).await;
            let policy = fx.policy().await;
            assert_eq!(policy.revision, 3);
            assert!(policy.policy.memory.agent_read_enabled);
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

    async fn bot_plan(
        script: Arc<Script>,
        request: NormalizedRequest,
        n: usize,
    ) -> Option<TurnPlan> {
        use crate::owner::bot::{SEND_USER, SLEEP};
        let user = last_user(&request);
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

        if user.contains("bot-steer-change-to-fr") {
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
                let job = if user.contains("bot-spawn-unattended-worker") {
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
        if user.contains("bot-approve-full-access") {
            tool_call(
                format!("call-bot-upd-allow-{n}"),
                UPDATE,
                json!({ "language": "zh-CN", "shell": { "titles": false } }),
            )
        } else if user.contains("bot-deny-full-access") {
            tool_call(
                format!("call-bot-upd-deny-{n}"),
                UPDATE,
                json!({ "personalization": { "displayName": "Blocked" } }),
            )
        } else if user.contains("bot-spawn-unattended-worker") {
            tool_call(
                format!("call-bot-create-w1-{n}"),
                "SessionCreate",
                json!({ "title": "Worker 1: unattended" }),
            )
        } else if user.contains("bot-spawn-steered-worker") {
            tool_call(
                format!("call-bot-create-w2-{n}"),
                "SessionCreate",
                json!({ "title": "Worker 2: steered" }),
            )
        } else if user.contains("UNATTENDED_WORKER_DONE") {
            update("de")
        } else if user.contains("STEERED_WORKER_DONE") && !any_user("bot-steer-change-to-fr") {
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
    async fn bot_settings_update_requires_confirmation_even_in_full_access_and_guards_unattended_turns()
     {
        tokio::time::timeout(Duration::from_secs(45), async {
            const PROVIDER: &str = "community.channel.settings_boundary";
            let (script, worker_woke, release_worker) = Script::new();
            let fx = Boundary::open(mock_ai(script.clone(), bot_plan).await, true).await;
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
                    "openBot",
                    json!({ "workspace": { "kind": "directory", "path": fx.ws_path } }),
                )
                .await;
            assert_eq!(opened["kind"], "opened", "{opened}");
            let bot = opened["sessionId"]
                .as_str()
                .expect("bot session id")
                .to_owned();

            fx.send(
                &bot,
                json!({ "message": "bot-approve-full-access", "backend": fx.backend() }),
            )
            .await;
            let (request_id, method) = fx.approval(&bot).await;
            assert!(
                method.contains(r#"language: "auto" -> "zh-CN""#)
                    && method.contains("shell.titles: true -> false"),
                "{method}"
            );
            let policy = fx.policy().await;
            assert_eq!(policy.revision, 1);
            assert_eq!(policy.policy.language, None);
            assert!(policy.policy.shell.titles);
            fx.respond(&bot, &request_id, "allow").await;
            fx.wait_idle(&bot).await;
            let policy = fx.policy().await;
            assert_eq!(policy.revision, 2);
            assert_eq!(
                policy.policy.language,
                Some(LanguagePreference::from_locale("zh-CN"))
            );
            assert!(!policy.policy.shell.titles);

            fx.send(&bot, json!("bot-deny-full-access")).await;
            fx.decide(&bot, "deny").await;
            fx.wait_idle(&bot).await;
            let policy = fx.policy().await;
            assert_eq!(policy.revision, 2);
            assert_eq!(policy.policy.personalization.display_name, "");

            fx.send(&bot, json!("bot-spawn-unattended-worker")).await;
            script.wait_for("session completion notifications").await;
            fx.wait_idle(&bot).await;
            let policy = fx.policy().await;
            assert_eq!(policy.revision, 2);
            assert_eq!(
                policy.policy.language,
                Some(LanguagePreference::from_locale("zh-CN"))
            );

            fx.send(&bot, json!("bot-spawn-steered-worker")).await;
            worker_woke.await.expect("worker wakeup started");
            fx.send(
                &bot,
                json!({ "message": "bot-steer-change-to-fr", "delivery": "steer" }),
            )
            .await;
            let _ = release_worker.send(());
            let method = fx.decide(&bot, "allow").await;
            assert!(method.contains(r#"language: "zh-CN" -> "fr""#), "{method}");
            fx.wait_idle(&bot).await;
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

            fx.wait_idle(&bot).await;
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
            let observed = fx.query("observe", json!({ "sessionId": bot })).await;
            let source_run = observed["latestRunId"].as_str().expect("latestRunId");
            let execution = fx
                .query(
                    "execution",
                    json!({ "sessionId": bot, "runId": source_run }),
                )
                .await;
            let continued = fx
                .mutate(
                    "continueRun",
                    json!({
                        "sessionId": bot,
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
            fx.wait_idle(&bot).await;
            assert!(script.count("messaging channels").await >= 2);
            let policy = fx.policy().await;
            assert_eq!(policy.revision, 3);
            assert_eq!(
                policy.policy.language,
                Some(LanguagePreference::from_locale("fr"))
            );
        })
        .await
        .expect("bot settings boundary test timed out");
    }
}
