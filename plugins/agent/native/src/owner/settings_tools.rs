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
//! the prompt prefix cache. Only a compile-time whitelist of non-security,
//! non-credential `RuntimePolicy` fields is exposed or writable.
//! Mutations deny Read-Only runs/sessions, child sessions, and any non-human,
//! background, or external message provenance; require explicit human approval
//! for `memory.*` privacy toggles, incognito sessions, and outside Full Access;
//! short-circuit no-ops without approval or revision bumps; and commit through
//! `expectedRevision` CAS.

use crate::owner::{Owner, ResolvedConfiguration, access::RunAccess};
use maka_agent_api::contract::WorkspaceAccess;
use maka_agent_authority::permissions::Access;
use maka_agent_facts::{
    configuration::{
        policy::{
            DecisionPolicy, MemoryPolicy, MessagePredictionSettings, ProfileAvatar, RuntimePolicy,
            RuntimePolicyMutationResult, RuntimePolicySnapshot,
        },
        validation,
    },
    durable::{ApprovalId, AuthorizationObligation, Fact, RunOrigin, RunSpec, Trigger},
    external_steering::ExternalSteeringEvent,
    input::RunInput,
    language::LanguagePreference,
    message::{MessageOrigin, RootSourceMessage},
    tool_call::ToolRejection,
    tool_output::ToolSuccess,
    tools::{
        PreparationFuture, PreparedEffect, ToolCallContext, ToolDefinition, ToolError, ToolHandler,
        ToolNesting, ToolPreparer, ToolRegistration, ToolSemantics,
    },
};
use maka_agent_state::external_steering::ExternalSteeringSpec;
use maka_config::ConfigurationStore;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

pub(crate) const GET: &str = "SettingsGet";
pub(crate) const UPDATE: &str = "SettingsUpdate";
pub(crate) const NAMES: &[&str] = &[GET, UPDATE];

const APPROVAL_VALUE_PREVIEW_CHARS: usize = 60;
const MAX_DISPLAY_NAME_CHARS: usize = 128;
const MAX_COMPACTION_PROMPT_CHARS: usize = 16_384;
const MAX_PREDICTIONS_PROMPT_CHARS: usize = 8_192;
const HISTORY_SCAN_PAGE: u32 = 512;

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GetInput {}

#[derive(Clone, Debug, Default, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UpdateInput {
    /// Optional optimistic-concurrency revision from SettingsGet or a previous SettingsUpdate.
    /// When omitted, the revision captured during preparation is used for CAS.
    #[serde(default, deserialize_with = "deserialize_present")]
    #[schemars(with = "u64", range(max = 9_007_199_254_740_991u64))]
    expected_revision: Option<u64>,
    /// User personalization preferences (displayName and avatar color).
    #[serde(default, deserialize_with = "deserialize_present")]
    #[schemars(with = "PersonalizationUpdate")]
    personalization: Option<PersonalizationUpdate>,
    /// Interface and assistant language preference: "auto" or a canonical BCP-47 tag (e.g. "en", "zh-CN", "ja").
    #[serde(default, deserialize_with = "deserialize_present")]
    #[schemars(with = "LanguagePreference")]
    language: Option<LanguagePreference>,
    /// Memory collection and agent read toggles (always require explicit human approval).
    #[serde(default, deserialize_with = "deserialize_present")]
    #[schemars(with = "MemoryUpdate")]
    memory: Option<MemoryUpdate>,
    /// Workspace instructions (AGENTS.md / CLAUDE.md) loading toggle.
    #[serde(default, deserialize_with = "deserialize_present")]
    #[schemars(with = "WorkspaceInstructionsUpdate")]
    workspace_instructions: Option<WorkspaceInstructionsUpdate>,
    /// Composer message prediction preferences.
    #[serde(default, deserialize_with = "deserialize_present")]
    #[schemars(with = "PredictionsUpdate")]
    predictions: Option<PredictionsUpdate>,
    /// Custom context compaction prompt (max 16384 chars), or null to restore the built-in default.
    #[serde(default, deserialize_with = "deserialize_nullable_field")]
    #[schemars(with = "Option<String>")]
    compaction_prompt: Option<Option<String>>,
    /// Non-security shell presentation preferences (titles only).
    #[serde(default, deserialize_with = "deserialize_present")]
    #[schemars(with = "ShellUpdate")]
    shell: Option<ShellUpdate>,
    /// Tool and skill recommendation preferences.
    #[serde(default, deserialize_with = "deserialize_present")]
    #[schemars(with = "DecisionsUpdate")]
    decisions: Option<DecisionsUpdate>,
}

#[derive(Clone, Debug, Default, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PersonalizationUpdate {
    /// Display name shown in the UI and prompt context (max 128 chars).
    #[serde(default, deserialize_with = "deserialize_present")]
    #[schemars(with = "String", length(max = 128))]
    display_name: Option<String>,
    /// Profile avatar color ("blue", "green", "rose", "amber"), or null to clear.
    #[serde(default, deserialize_with = "deserialize_nullable_field")]
    #[schemars(with = "Option<ProfileAvatar>")]
    avatar: Option<Option<ProfileAvatar>>,
}

#[derive(Clone, Debug, Default, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MemoryUpdate {
    /// Whether automatic memory is enabled.
    #[serde(default, deserialize_with = "deserialize_present")]
    #[schemars(with = "bool")]
    enabled: Option<bool>,
    /// Whether agents may read stored memories.
    #[serde(default, deserialize_with = "deserialize_present")]
    #[schemars(with = "bool")]
    agent_read_enabled: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WorkspaceInstructionsUpdate {
    /// Whether workspace instruction files are included in prompts.
    #[serde(default, deserialize_with = "deserialize_present")]
    #[schemars(with = "bool")]
    enabled: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PredictionsUpdate {
    /// Whether composer message predictions are enabled.
    #[serde(default, deserialize_with = "deserialize_present")]
    #[schemars(with = "bool")]
    enabled: Option<bool>,
    /// Whether predictions run only in ordinary sessions (skipping Bot sessions).
    #[serde(default, deserialize_with = "deserialize_present")]
    #[schemars(with = "bool")]
    ordinary_sessions_only: Option<bool>,
    /// Sampling rate (0 to 100) for live message predictions.
    #[serde(default, deserialize_with = "deserialize_present")]
    #[schemars(with = "f64", range(min = 0, max = 100))]
    live_sample_percent: Option<f64>,
    /// Sampling rate (0 to 100) for catch-up message predictions.
    #[serde(default, deserialize_with = "deserialize_present")]
    #[schemars(with = "f64", range(min = 0, max = 100))]
    catch_up_sample_percent: Option<f64>,
    /// Custom prediction prompt (max 8192 chars), or null (or blank) to restore the built-in default.
    #[serde(default, deserialize_with = "deserialize_nullable_field")]
    #[schemars(with = "Option<String>")]
    prompt: Option<Option<String>>,
}

#[derive(Clone, Debug, Default, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ShellUpdate {
    /// Whether shell tool executions show generated titles.
    #[serde(default, deserialize_with = "deserialize_present")]
    #[schemars(with = "bool")]
    titles: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DecisionsUpdate {
    /// Whether to recommend deferred tools automatically.
    #[serde(default, deserialize_with = "deserialize_present")]
    #[schemars(with = "bool")]
    recommend_tools: Option<bool>,
    /// Whether to recommend skills automatically.
    #[serde(default, deserialize_with = "deserialize_present")]
    #[schemars(with = "bool")]
    recommend_skills: Option<bool>,
}

/// Strictly whitelisted non-sensitive application settings projected from `RuntimePolicy`.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct WhitelistedSettings {
    personalization: WhitelistedPersonalization,
    language: LanguagePreference,
    memory: MemoryPolicy,
    workspace_instructions: WhitelistedWorkspaceInstructions,
    predictions: MessagePredictionSettings,
    compaction_prompt: Option<String>,
    shell: WhitelistedShellSettings,
    decisions: DecisionPolicy,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct WhitelistedPersonalization {
    display_name: String,
    avatar: Option<ProfileAvatar>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct WhitelistedWorkspaceInstructions {
    enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct WhitelistedShellSettings {
    titles: bool,
}

impl WhitelistedSettings {
    fn from_policy(policy: &RuntimePolicy) -> Self {
        Self {
            personalization: WhitelistedPersonalization {
                display_name: policy.personalization.display_name.clone(),
                avatar: policy.personalization.avatar,
            },
            language: policy.language.clone().unwrap_or(LanguagePreference::Auto),
            memory: policy.memory.clone(),
            workspace_instructions: WhitelistedWorkspaceInstructions {
                enabled: policy.workspace_instructions.enabled,
            },
            predictions: policy.predictions.clone(),
            compaction_prompt: policy.compaction_prompt.clone(),
            shell: WhitelistedShellSettings {
                titles: policy.shell.titles,
            },
            decisions: policy.decisions,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct SettingChange {
    field: &'static str,
    before: Value,
    after: Value,
}

fn deserialize_present<'de, T, D>(deserializer: D) -> Result<Option<T>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    T::deserialize(deserializer).map(Some)
}

fn deserialize_nullable_field<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

fn schema_for<T: schemars::JsonSchema>() -> Value {
    maka_tool_catalog::input::inline_refs(
        serde_json::to_value(schemars::schema_for!(T)).expect("settings tool schema"),
    )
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
            "Update non-sensitive Maka application settings (personalization, language, memory, workspace instructions, composer predictions, compaction prompt, shell titles, or recommendation toggles). ONLY call this tool when the user explicitly asks to change Maka settings; never modify settings autonomously during background automations, scheduled tasks, patrols, worker runs, or external/Room messages (which are denied). Rejects security, proxy, shell executable, sandbox, and credential fields. Returns field-level before/after diffs; no-op updates return status 'unchanged' without prompting for approval or incrementing revision. Memory privacy toggles (memory.*) and incognito sessions always require explicit human approval even in Full Access; other fields require approval outside Full Access, and all mutations are prohibited in Read-Only mode.",
            schema_for::<UpdateInput>(),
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
                    let parsed: UpdateInput = serde_json::from_value(input).map_err(|error| {
                        ToolRejection::InvalidInput {
                            message: format!("Invalid SettingsUpdate arguments: {error}"),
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
enum MutationProvenance {
    DirectHuman { incognito: bool },
    NonDirect(String),
}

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

fn classify_spec_provenance(spec: &RunSpec, parent_session_id: Option<&str>) -> Result<(), String> {
    if !matches!(spec.origin, RunOrigin::Local) {
        return Err("Application settings cannot be modified from imported or forked runs.".into());
    }
    match &spec.trigger {
        Trigger::Message { .. } => {}
        Trigger::Schedule { .. } => {
            return Err("Application settings cannot be modified during scheduled tasks.".into());
        }
        Trigger::Goal { .. } => {
            return Err(
                "Application settings cannot be modified during autonomous goal runs.".into(),
            );
        }
        Trigger::Continuation { .. }
        | Trigger::CheckpointHandoff { .. }
        | Trigger::ContextCompact
        | Trigger::HistorySource => {
            return Err(
                "Application settings can only be modified in response to a direct user message."
                    .into(),
            );
        }
    }
    if parent_session_id.is_some() {
        return Err(
            "Application settings cannot be modified from child or worker sessions.".into(),
        );
    }
    Ok(())
}

fn classify_message_sources(sources: &[RootSourceMessage]) -> Result<(), String> {
    for source in sources {
        if let Some(origin) = &source.message.origin {
            return Err(denied_reason_for_origin(origin).into());
        }
    }
    Ok(())
}

fn classify_run_input(run_input: &RunInput) -> Result<(), String> {
    let RunInput::Message {
        source_messages, ..
    } = run_input
    else {
        return Err(
            "Application settings can only be modified in response to a direct user message."
                .into(),
        );
    };
    if source_messages.is_empty() {
        return Err(
            "Application settings can only be modified in response to a direct user message."
                .into(),
        );
    }
    classify_message_sources(source_messages)
}

fn classify_run_provenance(
    spec: &RunSpec,
    parent_session_id: Option<&str>,
    incognito: bool,
    run_input: &RunInput,
    steering_sources: &[RootSourceMessage],
) -> MutationProvenance {
    if let Err(reason) = classify_spec_provenance(spec, parent_session_id)
        .and_then(|()| classify_run_input(run_input))
        .and_then(|()| classify_message_sources(steering_sources))
    {
        return MutationProvenance::NonDirect(reason);
    }
    MutationProvenance::DirectHuman { incognito }
}

fn changes_require_explicit_approval(changes: &[SettingChange]) -> bool {
    changes
        .iter()
        .any(|change| change.field == "memory.enabled" || change.field == "memory.agentReadEnabled")
}

fn policy_for_changes(
    base: SettingsMutationPolicy,
    requires_explicit_approval: bool,
) -> SettingsMutationPolicy {
    match base {
        SettingsMutationPolicy::AllowDirect if requires_explicit_approval => {
            SettingsMutationPolicy::RequireApproval
        }
        other => other,
    }
}

fn evaluate_mutation_policy(
    spec_sandbox: &maka_sandbox::Sandbox,
    access: WorkspaceAccess,
    provenance: &MutationProvenance,
    requires_explicit_approval: bool,
) -> SettingsMutationPolicy {
    if !crate::mcp::floor_allows_mcp(spec_sandbox) {
        return SettingsMutationPolicy::Denied(
            "Application settings cannot be modified in a read-only run.".into(),
        );
    }
    if access == WorkspaceAccess::ReadOnly {
        return SettingsMutationPolicy::Denied(
            "Application settings cannot be modified in read-only mode.".into(),
        );
    }
    let incognito = match provenance {
        MutationProvenance::DirectHuman { incognito } => *incognito,
        MutationProvenance::NonDirect(reason) => {
            return SettingsMutationPolicy::Denied(reason.clone());
        }
    };
    if !requires_explicit_approval
        && !incognito
        && matches!(spec_sandbox, maka_sandbox::Sandbox::Disabled)
        && access == WorkspaceAccess::DangerFullAccess
    {
        SettingsMutationPolicy::AllowDirect
    } else {
        SettingsMutationPolicy::RequireApproval
    }
}

async fn load_run_provenance(
    access: &RunAccess,
    live: &ResolvedConfiguration,
) -> Result<MutationProvenance, String> {
    let spec = access.spec();
    if let Err(reason) = classify_spec_provenance(spec, live.parent_session_id.as_deref()) {
        return Ok(MutationProvenance::NonDirect(reason));
    }

    let input_bytes = access
        .content(spec.input.clone())
        .await
        .map_err(|error| error.to_string())?;
    let run_input: RunInput = serde_json::from_slice(&input_bytes)
        .map_err(|error| format!("Failed to decode run input: {error}"))?;
    if let Err(reason) = classify_run_input(&run_input) {
        return Ok(MutationProvenance::NonDirect(reason));
    }

    let owner = access.owner()?;
    let run_id = access.execution().run_id;
    let view = access.fresh().await?;
    let mut steering_sources = Vec::new();

    for &step_id in view.steps.keys() {
        let request = owner
            .durable
            .request(run_id, step_id)
            .await
            .map_err(|error| error.to_string())?;
        for steering_ref in request.steering {
            let bytes = owner
                .durable
                .content(run_id, steering_ref)
                .await
                .map_err(|error| error.to_string())?;
            let source: RootSourceMessage = serde_json::from_slice(&bytes)
                .map_err(|error| format!("Failed to decode steering message source: {error}"))?;
            steering_sources.push(source);
        }
    }

    if view.external.is_some() {
        let mut after = 0u64;
        loop {
            let facts = owner
                .durable
                .history(run_id, after, HISTORY_SCAN_PAGE)
                .await
                .map_err(|error| error.to_string())?;
            let page_len = facts.len();
            for recorded in facts {
                after = recorded.revision;
                if let Fact::ExternalSteering {
                    event: ExternalSteeringEvent::Prepared { descriptor, .. },
                } = recorded.fact
                {
                    let desc_bytes = owner
                        .durable
                        .content(run_id, descriptor)
                        .await
                        .map_err(|error| error.to_string())?;
                    let ext_spec: ExternalSteeringSpec = serde_json::from_slice(&desc_bytes)
                        .map_err(|error| {
                            format!("Failed to decode external steering spec: {error}")
                        })?;
                    for src in ext_spec.sources {
                        let bytes = owner
                            .durable
                            .content(run_id, src.source)
                            .await
                            .map_err(|error| error.to_string())?;
                        let source: RootSourceMessage =
                            serde_json::from_slice(&bytes).map_err(|error| {
                                format!("Failed to decode external steering source: {error}")
                            })?;
                        steering_sources.push(source);
                    }
                }
            }
            if page_len < HISTORY_SCAN_PAGE as usize {
                break;
            }
        }
    }

    Ok(classify_run_provenance(
        spec,
        live.parent_session_id.as_deref(),
        live.incognito,
        &run_input,
        &steering_sources,
    ))
}

async fn settings_mutation_policy(
    access: &RunAccess,
    requires_explicit_approval: bool,
) -> Result<(SettingsMutationPolicy, ResolvedConfiguration), String> {
    let live = access
        .live_configuration()
        .await
        .map_err(|error| error.to_string())?;
    let spec = access.spec();
    if !crate::mcp::floor_allows_mcp(&spec.permission_ceiling.sandbox) {
        return Ok((
            SettingsMutationPolicy::Denied(
                "Application settings cannot be modified in a read-only run.".into(),
            ),
            live,
        ));
    }
    if live.permissions.access == WorkspaceAccess::ReadOnly {
        return Ok((
            SettingsMutationPolicy::Denied(
                "Application settings cannot be modified in read-only mode.".into(),
            ),
            live,
        ));
    }
    let provenance = load_run_provenance(access, &live).await?;
    let policy = evaluate_mutation_policy(
        &spec.permission_ceiling.sandbox,
        live.permissions.access,
        &provenance,
        requires_explicit_approval,
    );
    Ok((policy, live))
}

type GateFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

trait SettingsMutationGate: Send + Sync {
    fn policy(
        &self,
        requires_explicit_approval: bool,
    ) -> GateFuture<'_, Result<SettingsMutationPolicy, String>>;
    fn require_execution(&self) -> GateFuture<'_, Result<(), ToolError>>;
    fn request_approval<'a>(
        &'a self,
        policy: &'a SettingsMutationPolicy,
        context: &'a ToolCallContext,
        method: &'a str,
        binding: &'a str,
        confirmation_input: &'a Value,
        cancellation: &'a CancellationToken,
    ) -> GateFuture<'a, Result<Option<ApprovalId>, ToolRejection>>;
}

impl SettingsMutationGate for Arc<RunAccess> {
    fn policy(
        &self,
        requires_explicit_approval: bool,
    ) -> GateFuture<'_, Result<SettingsMutationPolicy, String>> {
        Box::pin(async move {
            settings_mutation_policy(self, requires_explicit_approval)
                .await
                .map(|(policy, _)| policy)
        })
    }

    fn require_execution(&self) -> GateFuture<'_, Result<(), ToolError>> {
        Box::pin(async move { RunAccess::require_execution(self).await })
    }

    fn request_approval<'a>(
        &'a self,
        policy: &'a SettingsMutationPolicy,
        context: &'a ToolCallContext,
        method: &'a str,
        binding: &'a str,
        confirmation_input: &'a Value,
        cancellation: &'a CancellationToken,
    ) -> GateFuture<'a, Result<Option<ApprovalId>, ToolRejection>> {
        Box::pin(async move {
            request_write_approval(
                self,
                policy,
                context,
                method,
                binding,
                confirmation_input,
                cancellation,
            )
            .await
        })
    }
}

async fn verify_execution_policy_with(
    gate: &dyn SettingsMutationGate,
    requires_explicit_approval: bool,
    approved: bool,
) -> Result<(), ToolError> {
    if approved {
        gate.require_execution().await?;
    }
    let policy = gate
        .policy(requires_explicit_approval)
        .await
        .map_err(ToolError::Failed)?;
    match policy {
        SettingsMutationPolicy::Denied(message) => Err(ToolError::Failed(message)),
        SettingsMutationPolicy::RequireApproval if !approved => Err(ToolError::Failed(
            "Application settings modification requires explicit approval.".into(),
        )),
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

fn contains_controls(value: &str) -> bool {
    value
        .chars()
        .any(|c| c <= '\u{1f}' || ('\u{7f}'..='\u{9f}').contains(&c))
}

fn contains_disallowed_multiline_controls(value: &str) -> bool {
    value.chars().any(|c| {
        (c <= '\u{1f}' && !matches!(c, '\n' | '\r' | '\t')) || ('\u{7f}'..='\u{9f}').contains(&c)
    })
}

fn normalize_percent(value: f64) -> f64 {
    if value == 0.0 { 0.0 } else { value }
}

fn apply_patch(
    current: &RuntimePolicy,
    input: &UpdateInput,
) -> Result<(RuntimePolicy, Vec<SettingChange>), String> {
    if let Some(expected_revision) = input.expected_revision {
        validation::revision(expected_revision, false)?;
    }
    let mut next = current.clone();
    let mut changes = Vec::new();

    if let Some(personalization) = &input.personalization {
        if let Some(display_name) = &personalization.display_name {
            if contains_controls(display_name) {
                return Err("personalization.displayName cannot contain control characters".into());
            }
            if display_name.chars().count() > MAX_DISPLAY_NAME_CHARS {
                return Err(format!(
                    "personalization.displayName cannot exceed {MAX_DISPLAY_NAME_CHARS} characters"
                ));
            }
            if *display_name != next.personalization.display_name {
                changes.push(SettingChange {
                    field: "personalization.displayName",
                    before: json!(next.personalization.display_name),
                    after: json!(display_name),
                });
                next.personalization.display_name = display_name.clone();
            }
        }
        if let Some(avatar) = personalization.avatar
            && avatar != next.personalization.avatar
        {
            changes.push(SettingChange {
                field: "personalization.avatar",
                before: json!(next.personalization.avatar),
                after: json!(avatar),
            });
            next.personalization.avatar = avatar;
        }
    }

    if let Some(language) = &input.language {
        let before = next.language.clone().unwrap_or(LanguagePreference::Auto);
        if *language != before {
            changes.push(SettingChange {
                field: "language",
                before: json!(before),
                after: json!(language),
            });
            next.language = Some(language.clone());
        }
    }

    if let Some(memory) = &input.memory {
        if let Some(enabled) = memory.enabled
            && enabled != next.memory.enabled
        {
            changes.push(SettingChange {
                field: "memory.enabled",
                before: json!(next.memory.enabled),
                after: json!(enabled),
            });
            next.memory.enabled = enabled;
        }
        if let Some(agent_read_enabled) = memory.agent_read_enabled
            && agent_read_enabled != next.memory.agent_read_enabled
        {
            changes.push(SettingChange {
                field: "memory.agentReadEnabled",
                before: json!(next.memory.agent_read_enabled),
                after: json!(agent_read_enabled),
            });
            next.memory.agent_read_enabled = agent_read_enabled;
        }
    }

    if let Some(workspace_instructions) = &input.workspace_instructions
        && let Some(enabled) = workspace_instructions.enabled
        && enabled != next.workspace_instructions.enabled
    {
        changes.push(SettingChange {
            field: "workspaceInstructions.enabled",
            before: json!(next.workspace_instructions.enabled),
            after: json!(enabled),
        });
        next.workspace_instructions.enabled = enabled;
    }

    if let Some(predictions) = &input.predictions {
        let mut candidate = next.predictions.clone();
        if let Some(enabled) = predictions.enabled {
            candidate.enabled = enabled;
        }
        if let Some(ordinary_sessions_only) = predictions.ordinary_sessions_only {
            candidate.ordinary_sessions_only = ordinary_sessions_only;
        }
        if let Some(live_sample_percent) = predictions.live_sample_percent {
            candidate.live_sample_percent = normalize_percent(live_sample_percent);
        }
        if let Some(catch_up_sample_percent) = predictions.catch_up_sample_percent {
            candidate.catch_up_sample_percent = normalize_percent(catch_up_sample_percent);
        }
        if let Some(prompt) = &predictions.prompt {
            if let Some(value) = prompt {
                if contains_disallowed_multiline_controls(value) {
                    return Err(
                        "predictions.prompt cannot contain control characters other than newline, carriage return, or tab."
                            .into(),
                    );
                }
                if value.chars().count() > MAX_PREDICTIONS_PROMPT_CHARS {
                    return Err(format!(
                        "predictions.prompt cannot exceed {MAX_PREDICTIONS_PROMPT_CHARS} characters."
                    ));
                }
            }
            candidate.prompt = prompt
                .as_ref()
                .filter(|value| !value.trim().is_empty())
                .cloned();
        }
        candidate.validate()?;

        if candidate.enabled != next.predictions.enabled {
            changes.push(SettingChange {
                field: "predictions.enabled",
                before: json!(next.predictions.enabled),
                after: json!(candidate.enabled),
            });
        }
        if candidate.ordinary_sessions_only != next.predictions.ordinary_sessions_only {
            changes.push(SettingChange {
                field: "predictions.ordinarySessionsOnly",
                before: json!(next.predictions.ordinary_sessions_only),
                after: json!(candidate.ordinary_sessions_only),
            });
        }
        if candidate.live_sample_percent != next.predictions.live_sample_percent {
            changes.push(SettingChange {
                field: "predictions.liveSamplePercent",
                before: json!(next.predictions.live_sample_percent),
                after: json!(candidate.live_sample_percent),
            });
        }
        if candidate.catch_up_sample_percent != next.predictions.catch_up_sample_percent {
            changes.push(SettingChange {
                field: "predictions.catchUpSamplePercent",
                before: json!(next.predictions.catch_up_sample_percent),
                after: json!(candidate.catch_up_sample_percent),
            });
        }
        if candidate.prompt != next.predictions.prompt {
            changes.push(SettingChange {
                field: "predictions.prompt",
                before: json!(next.predictions.prompt),
                after: json!(candidate.prompt),
            });
        }
        next.predictions = candidate;
    }

    if let Some(compaction_prompt) = &input.compaction_prompt {
        if let Some(text) = compaction_prompt {
            if contains_disallowed_multiline_controls(text) {
                return Err(
                    "compactionPrompt cannot contain control characters other than newline, carriage return, or tab."
                        .into(),
                );
            }
            if text.chars().count() > MAX_COMPACTION_PROMPT_CHARS {
                return Err(format!(
                    "compactionPrompt cannot exceed {MAX_COMPACTION_PROMPT_CHARS} characters."
                ));
            }
            if text.trim().is_empty() {
                return Err(
                    "compactionPrompt cannot be blank; pass null to restore the built-in default."
                        .into(),
                );
            }
        }
        if *compaction_prompt != next.compaction_prompt {
            changes.push(SettingChange {
                field: "compactionPrompt",
                before: json!(next.compaction_prompt),
                after: json!(compaction_prompt),
            });
            next.compaction_prompt = compaction_prompt.clone();
        }
    }

    if let Some(shell) = &input.shell
        && let Some(titles) = shell.titles
        && titles != next.shell.titles
    {
        changes.push(SettingChange {
            field: "shell.titles",
            before: json!(next.shell.titles),
            after: json!(titles),
        });
        next.shell.titles = titles;
    }

    if let Some(decisions) = &input.decisions {
        if let Some(recommend_tools) = decisions.recommend_tools
            && recommend_tools != next.decisions.recommend_tools
        {
            changes.push(SettingChange {
                field: "decisions.recommendTools",
                before: json!(next.decisions.recommend_tools),
                after: json!(recommend_tools),
            });
            next.decisions.recommend_tools = recommend_tools;
        }
        if let Some(recommend_skills) = decisions.recommend_skills
            && recommend_skills != next.decisions.recommend_skills
        {
            changes.push(SettingChange {
                field: "decisions.recommendSkills",
                before: json!(next.decisions.recommend_skills),
                after: json!(recommend_skills),
            });
            next.decisions.recommend_skills = recommend_skills;
        }
    }

    RuntimePolicySnapshot {
        revision: 1,
        policy: next.clone(),
    }
    .validate()?;

    Ok((next, changes))
}

fn format_approval_value(value: &Value) -> String {
    match value {
        Value::String(text) => {
            let single_line = text.replace(['\r', '\n'], " ");
            let mut chars = single_line.chars();
            let preview: String = chars.by_ref().take(APPROVAL_VALUE_PREVIEW_CHARS).collect();
            if chars.next().is_some() {
                format!("{:?}...", preview)
            } else {
                format!("{:?}", single_line)
            }
        }
        other => other.to_string(),
    }
}

fn approval_method(changes: &[SettingChange]) -> String {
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

async fn read_whitelisted_settings(store: &ConfigurationStore) -> Result<Value, ToolError> {
    let snapshot = store.runtime_policy().await.map_err(|error| {
        ToolError::Failed(format!("Failed to read application settings: {error}"))
    })?;
    Ok(json!({
        "revision": snapshot.revision,
        "settings": WhitelistedSettings::from_policy(&snapshot.policy),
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
        read_whitelisted_settings(&owner.configuration).await?,
    ))
}

async fn commit_update(
    store: &ConfigurationStore,
    cas_revision: u64,
    input: &UpdateInput,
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
    let (next_policy, changes) = apply_patch(&snapshot.policy, input).map_err(ToolError::Failed)?;
    if changes.is_empty() {
        return Ok(json!({
            "status": "unchanged",
            "revision": snapshot.revision,
            "settings": WhitelistedSettings::from_policy(&snapshot.policy),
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
            "settings": WhitelistedSettings::from_policy(&next_policy),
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

async fn prepare_update_with(
    store: Arc<ConfigurationStore>,
    gate: Arc<dyn SettingsMutationGate>,
    input: UpdateInput,
    confirmation_input: Value,
    context: ToolCallContext,
    cancellation: CancellationToken,
) -> Result<PreparedEffect, ToolRejection> {
    let base_policy = gate
        .policy(false)
        .await
        .map_err(|message| ToolRejection::PreparationFailed { message })?;
    if let SettingsMutationPolicy::Denied(message) = base_policy {
        return Err(ToolRejection::PolicyDenied { message });
    }

    let snapshot =
        store
            .runtime_policy()
            .await
            .map_err(|error| ToolRejection::PreparationFailed {
                message: format!("Failed to read application settings: {error}"),
            })?;

    if let Some(expected_revision) = input.expected_revision {
        validation::revision(expected_revision, false).map_err(|message| {
            ToolRejection::InvalidInput {
                message: format!("Invalid expectedRevision: {message}"),
            }
        })?;
        if expected_revision != snapshot.revision {
            let actual = snapshot.revision;
            return Ok(PreparedEffect::new(move |_| {
                Box::pin(async move {
                    Err(ToolError::Failed(format!(
                        "Settings revision conflict: expected {expected_revision}, actual {actual}. Call SettingsGet to read the latest revision and retry."
                    )))
                })
            }));
        }
    }

    let (_, changes) =
        apply_patch(&snapshot.policy, &input).map_err(|message| ToolRejection::InvalidInput {
            message: format!("Invalid SettingsUpdate arguments: {message}"),
        })?;

    if changes.is_empty() {
        let payload = json!({
            "status": "unchanged",
            "revision": snapshot.revision,
            "settings": WhitelistedSettings::from_policy(&snapshot.policy),
            "changes": [],
        });
        return Ok(PreparedEffect::new(move |_| {
            Box::pin(async move { Ok(ToolSuccess::from(payload)) })
        }));
    }

    let requires_explicit_approval = changes_require_explicit_approval(&changes);
    let policy = policy_for_changes(base_policy, requires_explicit_approval);
    let cas_revision = input.expected_revision.unwrap_or(snapshot.revision);
    let method = approval_method(&changes);
    let binding = format!("settings:update:{cas_revision}");
    let approval = gate
        .request_approval(
            &policy,
            &context,
            &method,
            &binding,
            &confirmation_input,
            &cancellation,
        )
        .await?;
    let approved = approval.is_some();
    let prepared = PreparedEffect::new(move |cancel| {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(ToolError::Failed("SettingsUpdate cancelled".into()));
            }
            verify_execution_policy_with(gate.as_ref(), requires_explicit_approval, approved)
                .await?;
            let payload = commit_update(&store, cas_revision, &input).await?;
            Ok(ToolSuccess::from(payload))
        })
    });
    Ok(match approval {
        Some(id) => prepared.requiring_approval(id),
        None => prepared,
    })
}

async fn prepare_update(
    owner: Arc<Owner>,
    access: Arc<RunAccess>,
    input: UpdateInput,
    confirmation_input: Value,
    context: ToolCallContext,
    cancellation: CancellationToken,
) -> Result<PreparedEffect, ToolRejection> {
    let gate: Arc<dyn SettingsMutationGate> = Arc::new(access);
    prepare_update_with(
        owner.configuration.clone(),
        gate,
        input,
        confirmation_input,
        context,
        cancellation,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::{
        configuration::policy::{PromptTemplate, ProxyProtocol, ShellPreference},
        durable::{
            AgentStepLink, BackendSpec, Budget, ContentRef, ExecutionIdentity, ModelAttemptId,
            RunId, RunOwner, StepId,
        },
        execution::{CollaborationMode, SandboxMode},
        input::{DeliveredMessage, MessageInput},
        language::Language,
        message::{MessageDisposition, Placement},
        room::RoomAuthor,
        tool_call::{ToolCallIdentity, ToolOrigin},
    };
    use maka_event_log::root::{RootNamespaces, RootOwner};
    use maka_plugin_core::composition::InstanceId;
    use maka_sandbox::{
        Approval, Network, Sandbox, filesystem,
        workspace::{BindingStamp, PermissionBasis},
    };
    use std::sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    };
    use uuid::Uuid;

    async fn test_store() -> (tempfile::TempDir, Arc<ConfigurationStore>) {
        let temp = tempfile::tempdir().unwrap();
        let owner = Arc::new(
            RootOwner::create(
                &temp.path().join("root"),
                &RootNamespaces {
                    ownership: temp.path().join("owners"),
                    control: temp.path().join("control"),
                },
            )
            .unwrap(),
        );
        let store = Arc::new(ConfigurationStore::for_root(owner).await.unwrap());
        (temp, store)
    }

    fn dummy_content_ref() -> ContentRef {
        ContentRef {
            digest: "0".repeat(64),
            bytes: 0,
        }
    }

    fn test_run_spec(origin: RunOrigin, trigger: Trigger, sandbox: Sandbox) -> RunSpec {
        RunSpec {
            schema_version: 1,
            session_id: "sess-1".into(),
            owner: RunOwner {
                deployment: Uuid::new_v4(),
                namespace: InstanceId(vec![Uuid::new_v4()]),
            },
            turn_id: "turn-1".into(),
            origin,
            trigger,
            workspace: "/tmp/ws".into(),
            permission_basis: PermissionBasis {
                boundary_revision: 0,
                binding: BindingStamp {
                    id: Uuid::new_v4(),
                    permission_epoch: 0,
                },
            },
            permission_ceiling: maka_sandbox::Permissions {
                sandbox,
                approval: Approval::OnRequest,
            },
            network_approval_ceiling: None,
            filesystem_approval_ceiling: None,
            backend: BackendSpec::Historical {},
            collaboration: CollaborationMode::Agent,
            language: Language::default(),
            tool_discovery: true,
            allowed_tools: None,
            mcp_revision: None,
            compaction_prompt: None,
            memory_projection: None,
            memory_admission: Default::default(),
            automatic_memory_epoch: None,
            system_prompt: dummy_content_ref(),
            tool_selection: dummy_content_ref(),
            input: dummy_content_ref(),
            budget: Budget {
                tokens: None,
                retries: 0,
                deadline: None,
            },
            budget_basis: None,
        }
    }

    fn test_message_input(text: &str) -> MessageInput {
        MessageInput::from(text.to_owned())
    }

    fn test_source_message(origin: Option<MessageOrigin>) -> RootSourceMessage {
        let content = test_message_input("change language to zh-CN");
        RootSourceMessage {
            message: DeliveredMessage {
                message_id: "msg-1".into(),
                content: content.clone(),
                submitted_content_digest: "0".repeat(64),
                origin,
            },
            unprepared_content: content,
            submitted_placement: Placement::CurrentTurn,
            disposition: MessageDisposition::TurnStarted,
            submitted_intent: None,
        }
    }

    fn test_tool_context() -> ToolCallContext {
        let run_id = RunId::new();
        ToolCallContext {
            execution: ExecutionIdentity {
                session_id: "sess-1".into(),
                turn_id: "turn-1".into(),
                run_id,
            },
            operation_id: "op-1".into(),
            call: ToolCallIdentity {
                tool_call_id: "call-1".into(),
                origin: ToolOrigin::Provider {
                    link: AgentStepLink {
                        run: run_id,
                        step: StepId::new(),
                        attempt: ModelAttemptId::new(),
                    },
                },
            },
            custody: None,
        }
    }

    struct TestGateState {
        sandbox: Sandbox,
        access: WorkspaceAccess,
        provenance: MutationProvenance,
    }

    struct TestGate {
        state: Mutex<TestGateState>,
        approval_requests: AtomicUsize,
        last_approval_method: Mutex<Option<String>>,
    }

    impl TestGate {
        fn new(
            sandbox: Sandbox,
            access: WorkspaceAccess,
            provenance: MutationProvenance,
        ) -> Arc<Self> {
            Arc::new(Self {
                state: Mutex::new(TestGateState {
                    sandbox,
                    access,
                    provenance,
                }),
                approval_requests: AtomicUsize::new(0),
                last_approval_method: Mutex::new(None),
            })
        }

        fn set_access(&self, access: WorkspaceAccess) {
            self.state.lock().unwrap().access = access;
        }

        fn set_provenance(&self, provenance: MutationProvenance) {
            self.state.lock().unwrap().provenance = provenance;
        }

        fn approval_count(&self) -> usize {
            self.approval_requests.load(Ordering::SeqCst)
        }
    }

    impl SettingsMutationGate for TestGate {
        fn policy(
            &self,
            requires_explicit_approval: bool,
        ) -> GateFuture<'_, Result<SettingsMutationPolicy, String>> {
            let policy = {
                let state = self.state.lock().unwrap();
                evaluate_mutation_policy(
                    &state.sandbox,
                    state.access,
                    &state.provenance,
                    requires_explicit_approval,
                )
            };
            Box::pin(async move { Ok(policy) })
        }

        fn require_execution(&self) -> GateFuture<'_, Result<(), ToolError>> {
            Box::pin(async { Ok(()) })
        }

        fn request_approval<'a>(
            &'a self,
            policy: &'a SettingsMutationPolicy,
            _context: &'a ToolCallContext,
            method: &'a str,
            _binding: &'a str,
            _confirmation_input: &'a Value,
            _cancellation: &'a CancellationToken,
        ) -> GateFuture<'a, Result<Option<ApprovalId>, ToolRejection>> {
            let result = match policy {
                SettingsMutationPolicy::Denied(message) => Err(ToolRejection::PolicyDenied {
                    message: message.clone(),
                }),
                SettingsMutationPolicy::AllowDirect => Ok(None),
                SettingsMutationPolicy::RequireApproval => {
                    self.approval_requests.fetch_add(1, Ordering::SeqCst);
                    *self.last_approval_method.lock().unwrap() = Some(method.to_owned());
                    Ok(Some(ApprovalId::new()))
                }
            };
            Box::pin(async move { result })
        }
    }

    async fn run_prepared(effect: PreparedEffect) -> Result<ToolSuccess, ToolError> {
        let (_custody, future) = effect.begin(1, CancellationToken::new())?.execute();
        future.await
    }

    fn schema_allows_null(schema: &Value) -> bool {
        if let Some(ty) = schema.get("type") {
            if ty == "null" {
                return true;
            }
            if let Some(arr) = ty.as_array()
                && arr.iter().any(|item| item == "null")
            {
                return true;
            }
        }
        for key in ["anyOf", "oneOf"] {
            if let Some(variants) = schema.get(key).and_then(Value::as_array)
                && variants.iter().any(schema_allows_null)
            {
                return true;
            }
        }
        false
    }

    #[tokio::test]
    async fn settings_get_exposes_only_whitelisted_fields() {
        let (_temp, store) = test_store().await;
        let payload = read_whitelisted_settings(&store).await.unwrap();
        assert_eq!(payload["revision"], 0);
        let settings = payload["settings"].as_object().unwrap();

        let keys: std::collections::BTreeSet<&str> = settings.keys().map(String::as_str).collect();
        let expected: std::collections::BTreeSet<&str> = [
            "personalization",
            "language",
            "memory",
            "workspaceInstructions",
            "predictions",
            "compactionPrompt",
            "shell",
            "decisions",
        ]
        .into_iter()
        .collect();
        assert_eq!(keys, expected);

        for forbidden in [
            "chatDefaults",
            "sandboxMode",
            "defaultSandboxMode",
            "externalAgents",
            "networkProxy",
            "incognito",
            "dictation",
            "connections",
            "credentials",
            "remoteAccess",
            "workspaceLocations",
        ] {
            assert!(
                !settings.contains_key(forbidden),
                "forbidden field {forbidden} leaked into SettingsGet output"
            );
        }

        let shell = settings["shell"].as_object().unwrap();
        assert_eq!(shell.len(), 1);
        assert_eq!(shell.get("titles"), Some(&json!(true)));
        assert!(!shell.contains_key("preference"));
        assert!(!shell.contains_key("executable"));

        store.shutdown().await.unwrap();
    }

    #[test]
    fn deny_unknown_fields_and_explicit_nulls_on_non_nullable_fields_are_rejected() {
        let forbidden_payloads = [
            json!({ "incognito": true }),
            json!({ "dictation": { "enabled": true } }),
            json!({ "chatDefaults": { "sandboxMode": "danger_full_access" } }),
            json!({ "defaultSandboxMode": "danger_full_access" }),
            json!({ "sandboxMode": "danger_full_access" }),
            json!({ "shell": { "preference": "git_bash" } }),
            json!({ "shell": { "executable": "/bin/sh" } }),
            json!({ "shell": { "titles": false, "executable": "/bin/sh" } }),
            json!({ "externalAgents": { "antigravity": { "executable": "/bin/true" } } }),
            json!({ "networkProxy": { "enabled": true } }),
            json!({ "connections": [] }),
            json!({ "credentials": {} }),
            json!({ "remoteAccess": { "enabled": true } }),
            json!({ "workspaceLocations": [] }),
            json!({ "bot": { "enabled": false } }),
            json!({ "promptTemplates": [] }),
            json!({ "unknownField": 123 }),
            json!({ "personalization": { "displayName": "Ada", "secret": "x" } }),
            json!({ "memory": { "enabled": true, "extra": 1 } }),
            json!({ "workspaceInstructions": { "enabled": true, "path": "/etc/passwd" } }),
            json!({ "predictions": { "enabled": true, "model": "gpt" } }),
            json!({ "decisions": { "recommendTools": true, "autoApprove": true } }),
        ];

        for payload in forbidden_payloads {
            let parsed = serde_json::from_value::<UpdateInput>(payload.clone());
            assert!(
                parsed.is_err(),
                "expected UpdateInput to reject sensitive/unknown payload: {payload}"
            );
        }

        // Explicit null on any non-nullable optional field must error instead of silently becoming a no-op.
        let invalid_null_payloads = [
            json!({ "expectedRevision": null }),
            json!({ "expectedRevision": null, "language": "en" }),
            json!({ "personalization": null }),
            json!({ "personalization": { "displayName": null } }),
            json!({ "language": null }),
            json!({ "memory": null }),
            json!({ "memory": { "enabled": null } }),
            json!({ "memory": { "agentReadEnabled": null } }),
            json!({ "workspaceInstructions": null }),
            json!({ "workspaceInstructions": { "enabled": null } }),
            json!({ "predictions": null }),
            json!({ "predictions": { "enabled": null } }),
            json!({ "predictions": { "ordinarySessionsOnly": null } }),
            json!({ "predictions": { "liveSamplePercent": null } }),
            json!({ "predictions": { "catchUpSamplePercent": null } }),
            json!({ "shell": null }),
            json!({ "shell": { "titles": null } }),
            json!({ "decisions": null }),
            json!({ "decisions": { "recommendTools": null } }),
            json!({ "decisions": { "recommendSkills": null } }),
        ];

        for payload in invalid_null_payloads {
            let parsed = serde_json::from_value::<UpdateInput>(payload.clone());
            assert!(
                parsed.is_err(),
                "expected UpdateInput to reject explicit null on non-nullable field: {payload}"
            );
        }

        assert!(
            serde_json::from_value::<UpdateInput>(json!({ "language": "not a locale!" })).is_err()
        );
        assert!(serde_json::from_value::<GetInput>(json!({ "includeSecrets": true })).is_err());
    }

    #[test]
    fn validation_enforces_length_bounds_and_control_characters() {
        let current = RuntimePolicy::default();

        // displayName length & control bounds.
        let max_name = "a".repeat(MAX_DISPLAY_NAME_CHARS);
        let ok_name: UpdateInput =
            serde_json::from_value(json!({ "personalization": { "displayName": max_name } }))
                .unwrap();
        assert!(apply_patch(&current, &ok_name).is_ok());

        let too_long_name = "a".repeat(MAX_DISPLAY_NAME_CHARS + 1);
        let bad_name: UpdateInput =
            serde_json::from_value(json!({ "personalization": { "displayName": too_long_name } }))
                .unwrap();
        assert!(apply_patch(&current, &bad_name).is_err());

        let ctrl_name: UpdateInput = serde_json::from_value(
            json!({ "personalization": { "displayName": "Ada\nLovelace" } }),
        )
        .unwrap();
        assert!(apply_patch(&current, &ctrl_name).is_err());

        // compactionPrompt multiline allowed, NUL/ESC disallowed, length capped.
        let ok_compaction: UpdateInput = serde_json::from_value(json!({
            "compactionPrompt": "Line 1\n\tLine 2\r\nLine 3"
        }))
        .unwrap();
        assert!(apply_patch(&current, &ok_compaction).is_ok());

        let exact_compaction = "c".repeat(MAX_COMPACTION_PROMPT_CHARS);
        let ok_exact_compaction: UpdateInput =
            serde_json::from_value(json!({ "compactionPrompt": exact_compaction })).unwrap();
        assert!(apply_patch(&current, &ok_exact_compaction).is_ok());

        let too_long_compaction = "c".repeat(MAX_COMPACTION_PROMPT_CHARS + 1);
        let bad_long_compaction: UpdateInput =
            serde_json::from_value(json!({ "compactionPrompt": too_long_compaction })).unwrap();
        assert!(apply_patch(&current, &bad_long_compaction).is_err());

        let nul_compaction: UpdateInput =
            serde_json::from_value(json!({ "compactionPrompt": "keep\u{0000}secret" })).unwrap();
        assert!(apply_patch(&current, &nul_compaction).is_err());

        let esc_compaction: UpdateInput =
            serde_json::from_value(json!({ "compactionPrompt": "keep\u{001b}[31mred" })).unwrap();
        assert!(apply_patch(&current, &esc_compaction).is_err());

        // predictions.prompt multiline allowed, NUL/ESC disallowed, length capped (including whitespace-only oversize).
        let ok_prediction: UpdateInput = serde_json::from_value(json!({
            "predictions": { "prompt": "Rule 1\n\tRule 2" }
        }))
        .unwrap();
        assert!(apply_patch(&current, &ok_prediction).is_ok());

        let exact_prediction = "p".repeat(MAX_PREDICTIONS_PROMPT_CHARS);
        let ok_exact_prediction: UpdateInput = serde_json::from_value(json!({
            "predictions": { "prompt": exact_prediction }
        }))
        .unwrap();
        assert!(apply_patch(&current, &ok_exact_prediction).is_ok());

        let too_long_prediction = "p".repeat(MAX_PREDICTIONS_PROMPT_CHARS + 1);
        let bad_long_prediction: UpdateInput = serde_json::from_value(json!({
            "predictions": { "prompt": too_long_prediction }
        }))
        .unwrap();
        assert!(apply_patch(&current, &bad_long_prediction).is_err());

        let too_long_blank_prediction = " ".repeat(MAX_PREDICTIONS_PROMPT_CHARS + 1);
        let bad_blank_prediction: UpdateInput = serde_json::from_value(json!({
            "predictions": { "prompt": too_long_blank_prediction }
        }))
        .unwrap();
        assert!(apply_patch(&current, &bad_blank_prediction).is_err());

        let nul_prediction: UpdateInput = serde_json::from_value(json!({
            "predictions": { "prompt": " \u{0000} " }
        }))
        .unwrap();
        assert!(apply_patch(&current, &nul_prediction).is_err());
    }

    #[tokio::test]
    async fn settings_update_applies_diff_clears_null_preserves_non_whitelisted_and_handles_conflicts()
     {
        let (_temp, store) = test_store().await;

        // Seed genuine non-default values for all non-whitelisted fields to prove they are preserved verbatim.
        let mut seeded = store.runtime_policy().await.unwrap().policy;
        seeded.shell.preference = ShellPreference::GitBash;
        seeded.shell.executable = "/custom/git-bash".into();
        seeded.chat_defaults.sandbox_mode = SandboxMode::DangerFullAccess;
        seeded.network_proxy.enabled = true;
        seeded.network_proxy.protocol = ProxyProtocol::Socks5;
        seeded.network_proxy.host = "10.0.0.2".into();
        seeded.network_proxy.port = 8888;
        seeded.network_proxy.auth_enabled = true;
        seeded.network_proxy.username = "proxy-user".into();
        seeded.external_agents.antigravity.executable = "/custom/bin/agy".into();
        seeded.prompt_templates = vec![PromptTemplate {
            id: "tpl-1".into(),
            name: "review".into(),
            title: "Code review".into(),
            content: "Review the diff carefully.".into(),
            updated_at: 42,
            pin_action: None,
        }];
        let expected_shell_pref = seeded.shell.preference;
        let expected_shell_exec = seeded.shell.executable.clone();
        let expected_chat_defaults = seeded.chat_defaults.clone();
        let expected_network_proxy = seeded.network_proxy.clone();
        let expected_external_agents = seeded.external_agents.clone();
        let expected_prompt_templates = seeded.prompt_templates.clone();
        store.replace_runtime_policy(0, seeded).await.unwrap();
        assert_eq!(store.runtime_policy().await.unwrap().revision, 1);

        // 1. Multi-field update returns exact changes and bumps revision to 2.
        let update: UpdateInput = serde_json::from_value(json!({
            "expectedRevision": 1,
            "personalization": { "displayName": "Ada", "avatar": "rose" },
            "language": "zh-CN",
            "memory": { "enabled": false, "agentReadEnabled": true },
            "workspaceInstructions": { "enabled": false },
            "predictions": {
                "enabled": false,
                "ordinarySessionsOnly": true,
                "liveSamplePercent": 25.0,
                "catchUpSamplePercent": 10.0,
                "prompt": "Predict briefly."
            },
            "compactionPrompt": "Keep decisions concise.",
            "shell": { "titles": false },
            "decisions": { "recommendTools": false, "recommendSkills": false }
        }))
        .unwrap();
        let res = commit_update(&store, 1, &update).await.unwrap();
        assert_eq!(res["status"], "updated");
        assert_eq!(res["revision"], 2);
        assert_eq!(res["settings"]["language"], "zh-CN");
        assert_eq!(res["settings"]["personalization"]["displayName"], "Ada");
        assert_eq!(res["settings"]["personalization"]["avatar"], "rose");
        assert_eq!(
            res["settings"]["compactionPrompt"],
            "Keep decisions concise."
        );
        assert_eq!(res["settings"]["shell"]["titles"], false);
        let changes = res["changes"].as_array().unwrap();
        assert_eq!(changes.len(), 15);
        assert!(changes.iter().any(|c| {
            c["field"] == "language" && c["before"] == "auto" && c["after"] == "zh-CN"
        }));

        // Verify all non-whitelisted fields remained untouched in persisted storage.
        let persisted = store.runtime_policy().await.unwrap().policy;
        assert_eq!(persisted.shell.preference, expected_shell_pref);
        assert_eq!(persisted.shell.executable, expected_shell_exec);
        assert_eq!(persisted.chat_defaults, expected_chat_defaults);
        assert_eq!(persisted.network_proxy, expected_network_proxy);
        assert_eq!(persisted.external_agents, expected_external_agents);
        assert_eq!(persisted.prompt_templates, expected_prompt_templates);

        // 2. No-op update does NOT increment revision and returns status "unchanged".
        let noop: UpdateInput = serde_json::from_value(json!({
            "language": "zh-CN",
            "shell": { "titles": false }
        }))
        .unwrap();
        let res = commit_update(&store, 2, &noop).await.unwrap();
        assert_eq!(res["status"], "unchanged");
        assert_eq!(res["revision"], 2);
        assert_eq!(res["changes"], json!([]));
        assert_eq!(store.runtime_policy().await.unwrap().revision, 2);

        // 3. Clearing compactionPrompt, predictions.prompt, and personalization.avatar with null.
        let clear: UpdateInput = serde_json::from_value(json!({
            "expectedRevision": 2,
            "compactionPrompt": null,
            "predictions": { "prompt": null },
            "personalization": { "avatar": null }
        }))
        .unwrap();
        let res = commit_update(&store, 2, &clear).await.unwrap();
        assert_eq!(res["status"], "updated");
        assert_eq!(res["revision"], 3);
        assert!(res["settings"]["compactionPrompt"].is_null());
        assert!(res["settings"]["predictions"]["prompt"].is_null());
        assert!(res["settings"]["personalization"]["avatar"].is_null());
        let clear_changes = res["changes"].as_array().unwrap();
        assert_eq!(clear_changes.len(), 3);
        assert!(clear_changes.iter().any(|c| {
            c["field"] == "compactionPrompt"
                && c["before"] == "Keep decisions concise."
                && c["after"].is_null()
        }));

        // 4. Stale expectedRevision returns a clear revision conflict error without mutating.
        let stale: UpdateInput = serde_json::from_value(json!({
            "expectedRevision": 1,
            "language": "en"
        }))
        .unwrap();
        let err = commit_update(&store, 1, &stale).await.unwrap_err();
        assert!(err.to_string().contains("revision conflict"));
        assert_eq!(store.runtime_policy().await.unwrap().revision, 3);

        // 5. Validation rejects out-of-range prediction sampling and blank compactionPrompt.
        let current = store.runtime_policy().await.unwrap().policy;
        let bad_rate: UpdateInput =
            serde_json::from_value(json!({ "predictions": { "liveSamplePercent": 120.0 } }))
                .unwrap();
        assert!(apply_patch(&current, &bad_rate).is_err());

        let blank_compaction: UpdateInput =
            serde_json::from_value(json!({ "compactionPrompt": "   " })).unwrap();
        assert!(apply_patch(&current, &blank_compaction).is_err());

        store.shutdown().await.unwrap();
    }

    #[test]
    fn provenance_allowlist_denies_all_non_human_background_child_and_external_runs() {
        let direct_source = test_source_message(None);
        let direct_input = RunInput::Message {
            content: direct_source.message.content.clone(),
            request_fingerprint: None,
            source_messages: vec![direct_source.clone()],
        };
        let message_trigger = Trigger::Message {
            message_id: "msg-1".into(),
        };
        let base_spec = test_run_spec(RunOrigin::Local, message_trigger.clone(), Sandbox::Disabled);

        // 1. Direct local human message in non-child, non-incognito session is DirectHuman.
        assert_eq!(
            classify_run_provenance(&base_spec, None, false, &direct_input, &[]),
            MutationProvenance::DirectHuman { incognito: false }
        );
        // Incognito is tracked explicitly.
        assert_eq!(
            classify_run_provenance(&base_spec, None, true, &direct_input, &[]),
            MutationProvenance::DirectHuman { incognito: true }
        );
        // Direct human steering preserves DirectHuman.
        assert_eq!(
            classify_run_provenance(
                &base_spec,
                None,
                false,
                &direct_input,
                std::slice::from_ref(&direct_source),
            ),
            MutationProvenance::DirectHuman { incognito: false }
        );

        // 2. Non-local RunOrigin is NonDirect.
        for origin in [
            RunOrigin::Imported {
                source: dummy_content_ref(),
            },
            RunOrigin::Forked {
                source_run: RunId::new(),
                source: dummy_content_ref(),
            },
        ] {
            let spec = test_run_spec(origin, message_trigger.clone(), Sandbox::Disabled);
            assert!(matches!(
                classify_run_provenance(&spec, None, false, &direct_input, &[]),
                MutationProvenance::NonDirect(_)
            ));
        }

        // 3. Every non-Message Trigger is NonDirect.
        for trigger in [
            Trigger::Schedule {
                schedule_id: "sched-1".into(),
            },
            Trigger::Goal {
                goal_id: Uuid::new_v4(),
            },
            Trigger::Continuation {
                source: RunId::new(),
            },
            Trigger::CheckpointHandoff {
                source: RunId::new(),
            },
            Trigger::ContextCompact,
            Trigger::HistorySource,
        ] {
            let spec = test_run_spec(RunOrigin::Local, trigger, Sandbox::Disabled);
            assert!(matches!(
                classify_run_provenance(&spec, None, false, &direct_input, &[]),
                MutationProvenance::NonDirect(_)
            ));
        }

        // 4. Child/worker sessions (parent_session_id = Some) are NonDirect.
        assert!(matches!(
            classify_run_provenance(&base_spec, Some("bot-parent"), false, &direct_input, &[]),
            MutationProvenance::NonDirect(_)
        ));

        // 5. Empty source_messages or non-Message RunInput are NonDirect.
        let empty_input = RunInput::Message {
            content: test_message_input("hi"),
            request_fingerprint: None,
            source_messages: vec![],
        };
        assert!(matches!(
            classify_run_provenance(&base_spec, None, false, &empty_input, &[]),
            MutationProvenance::NonDirect(_)
        ));
        let code_input = RunInput::Code {
            source: "1 + 1".into(),
        };
        assert!(matches!(
            classify_run_provenance(&base_spec, None, false, &code_input, &[]),
            MutationProvenance::NonDirect(_)
        ));

        // 6. Every non-human MessageOrigin is NonDirect both as initial source AND as merged steering.
        let non_human_origins = [
            MessageOrigin::DiscoveryReport {
                session_id: "disc-1".into(),
            },
            MessageOrigin::BotWorker {
                session_id: "worker-1".into(),
            },
            MessageOrigin::Automation {
                automation_id: "auto-1".into(),
                title: "Daily".into(),
            },
            MessageOrigin::Goal {
                goal_id: "goal-1".into(),
                objective: "Keep running".into(),
            },
            MessageOrigin::SessionCompletion {
                session_id: "child-1".into(),
                message_id: "m-2".into(),
            },
            MessageOrigin::Session {
                execution: ExecutionIdentity {
                    session_id: "peer-1".into(),
                    turn_id: "t-1".into(),
                    run_id: RunId::new(),
                },
                hop_count: Some(1),
            },
            MessageOrigin::Room {
                root_id: None,
                session_id: "room-1".into(),
                message_id: "rm-1".into(),
                author: RoomAuthor::Human,
                reply_to: None,
                mentions: vec![],
                hop_count: None,
            },
            MessageOrigin::CrossRoot {
                root_id: "remote-root".into(),
                session_id: Some("remote-sess".into()),
                hop_count: 1,
            },
        ];

        for origin in non_human_origins {
            let attributed = test_source_message(Some(origin));
            let initial_input = RunInput::Message {
                content: attributed.message.content.clone(),
                request_fingerprint: None,
                source_messages: vec![attributed.clone()],
            };
            assert!(matches!(
                classify_run_provenance(&base_spec, None, false, &initial_input, &[]),
                MutationProvenance::NonDirect(_)
            ));
            // Also denied if injected as steering into an initially direct-human Run!
            assert!(matches!(
                classify_run_provenance(
                    &base_spec,
                    None,
                    false,
                    &direct_input,
                    std::slice::from_ref(&attributed),
                ),
                MutationProvenance::NonDirect(_)
            ));
        }
    }

    #[test]
    fn mutation_policy_enforces_readonly_provenance_incognito_and_privacy_boundaries() {
        let writable_floor = Sandbox::Managed {
            filesystem: filesystem::Policy {
                default: filesystem::Access::Read,
                rules: vec![filesystem::Rule {
                    path: std::path::PathBuf::from("/tmp/ws"),
                    scope: filesystem::Scope::Subtree,
                    access: filesystem::Access::Write,
                }],
                deny_globs: vec![],
            },
            network: Network::Denied,
        };
        let readonly_floor = Sandbox::Managed {
            filesystem: filesystem::Policy {
                default: filesystem::Access::Read,
                rules: vec![],
                deny_globs: vec![],
            },
            network: Network::Denied,
        };
        let direct = MutationProvenance::DirectHuman { incognito: false };
        let incognito = MutationProvenance::DirectHuman { incognito: true };
        let patrol = MutationProvenance::NonDirect("discovery patrol".into());

        // ReadOnly floor or ReadOnly session access is always denied.
        assert!(matches!(
            evaluate_mutation_policy(
                &readonly_floor,
                WorkspaceAccess::WorkspaceWrite,
                &direct,
                false
            ),
            SettingsMutationPolicy::Denied(_)
        ));
        assert!(matches!(
            evaluate_mutation_policy(&writable_floor, WorkspaceAccess::ReadOnly, &direct, false),
            SettingsMutationPolicy::Denied(_)
        ));
        assert!(matches!(
            evaluate_mutation_policy(
                &Sandbox::Disabled,
                WorkspaceAccess::ReadOnly,
                &direct,
                false
            ),
            SettingsMutationPolicy::Denied(_)
        ));

        // Non-direct provenance (patrol, worker, schedule, goal, child, Room, steering automation) is always denied.
        assert!(matches!(
            evaluate_mutation_policy(
                &Sandbox::Disabled,
                WorkspaceAccess::DangerFullAccess,
                &patrol,
                false,
            ),
            SettingsMutationPolicy::Denied(_)
        ));

        // WorkspaceWrite requires approval.
        assert_eq!(
            evaluate_mutation_policy(
                &writable_floor,
                WorkspaceAccess::WorkspaceWrite,
                &direct,
                false
            ),
            SettingsMutationPolicy::RequireApproval
        );

        // DangerFullAccess + DirectHuman + non-incognito + non-privacy allows direct update.
        assert_eq!(
            evaluate_mutation_policy(
                &Sandbox::Disabled,
                WorkspaceAccess::DangerFullAccess,
                &direct,
                false,
            ),
            SettingsMutationPolicy::AllowDirect
        );

        // Incognito always requires explicit approval even under DangerFullAccess.
        assert_eq!(
            evaluate_mutation_policy(
                &Sandbox::Disabled,
                WorkspaceAccess::DangerFullAccess,
                &incognito,
                false,
            ),
            SettingsMutationPolicy::RequireApproval
        );

        // Privacy changes (memory.enabled / memory.agentReadEnabled) ALWAYS require approval even under DangerFullAccess.
        assert_eq!(
            evaluate_mutation_policy(
                &Sandbox::Disabled,
                WorkspaceAccess::DangerFullAccess,
                &direct,
                true,
            ),
            SettingsMutationPolicy::RequireApproval
        );
        assert!(changes_require_explicit_approval(&[SettingChange {
            field: "memory.agentReadEnabled",
            before: json!(false),
            after: json!(true),
        }]));
        assert!(changes_require_explicit_approval(&[SettingChange {
            field: "memory.enabled",
            before: json!(true),
            after: json!(false),
        }]));
        assert!(!changes_require_explicit_approval(&[SettingChange {
            field: "language",
            before: json!("auto"),
            after: json!("zh-CN"),
        }]));
    }

    #[tokio::test]
    async fn prepare_update_orchestration_enforces_denial_noop_cas_privacy_and_downgrade() {
        let (_temp, store) = test_store().await;
        let ctx = test_tool_context();
        let cancel = CancellationToken::new();
        let direct = MutationProvenance::DirectHuman { incognito: false };

        // 1. ReadOnly rejects even a no-op update before short-circuiting.
        let readonly_gate =
            TestGate::new(Sandbox::Disabled, WorkspaceAccess::ReadOnly, direct.clone());
        let noop_input: UpdateInput =
            serde_json::from_value(json!({ "language": "auto" })).unwrap();
        let err = prepare_update_with(
            store.clone(),
            readonly_gate.clone(),
            noop_input.clone(),
            json!({ "language": "auto" }),
            ctx.clone(),
            cancel.clone(),
        )
        .await
        .err()
        .expect("ReadOnly must deny even no-op");
        assert!(matches!(err, ToolRejection::PolicyDenied { .. }));
        assert_eq!(readonly_gate.approval_count(), 0);

        // 2. Non-direct provenance (e.g., discovery patrol) denies without prompting for approval.
        let patrol_gate = TestGate::new(
            Sandbox::Disabled,
            WorkspaceAccess::DangerFullAccess,
            MutationProvenance::NonDirect("patrol".into()),
        );
        let lang_input: UpdateInput =
            serde_json::from_value(json!({ "language": "zh-CN" })).unwrap();
        let err = prepare_update_with(
            store.clone(),
            patrol_gate.clone(),
            lang_input.clone(),
            json!({ "language": "zh-CN" }),
            ctx.clone(),
            cancel.clone(),
        )
        .await
        .err()
        .expect("patrol run must be denied");
        assert!(matches!(err, ToolRejection::PolicyDenied { .. }));
        assert_eq!(patrol_gate.approval_count(), 0);

        // 3. Stale expectedRevision returns a conflict effect WITHOUT prompting for approval.
        let ws_gate = TestGate::new(
            Sandbox::Disabled,
            WorkspaceAccess::WorkspaceWrite,
            direct.clone(),
        );
        let stale_input: UpdateInput =
            serde_json::from_value(json!({ "expectedRevision": 99, "language": "zh-CN" })).unwrap();
        let prepared = prepare_update_with(
            store.clone(),
            ws_gate.clone(),
            stale_input,
            json!({ "expectedRevision": 99, "language": "zh-CN" }),
            ctx.clone(),
            cancel.clone(),
        )
        .await
        .unwrap();
        assert!(prepared.approval_id().is_none());
        assert_eq!(ws_gate.approval_count(), 0);
        let err = run_prepared(prepared).await.unwrap_err();
        assert!(err.to_string().contains("revision conflict"));

        // 4. No-op under WorkspaceWrite returns "unchanged" WITHOUT approval or revision bump.
        let prepared = prepare_update_with(
            store.clone(),
            ws_gate.clone(),
            noop_input,
            json!({ "language": "auto" }),
            ctx.clone(),
            cancel.clone(),
        )
        .await
        .unwrap();
        assert!(prepared.approval_id().is_none());
        assert_eq!(ws_gate.approval_count(), 0);
        let ok = run_prepared(prepared).await.unwrap().into_json().unwrap();
        assert_eq!(ok["status"], "unchanged");
        assert_eq!(store.runtime_policy().await.unwrap().revision, 0);

        // 5. DangerFullAccess + DirectHuman + memory.agentReadEnabled MUST require explicit approval.
        let full_gate = TestGate::new(
            Sandbox::Disabled,
            WorkspaceAccess::DangerFullAccess,
            direct.clone(),
        );
        let privacy_input: UpdateInput =
            serde_json::from_value(json!({ "memory": { "agentReadEnabled": true } })).unwrap();
        let prepared = prepare_update_with(
            store.clone(),
            full_gate.clone(),
            privacy_input,
            json!({ "memory": { "agentReadEnabled": true } }),
            ctx.clone(),
            cancel.clone(),
        )
        .await
        .unwrap();
        assert!(
            prepared.approval_id().is_some(),
            "memory.agentReadEnabled must require approval even in DangerFullAccess"
        );
        assert_eq!(full_gate.approval_count(), 1);
        let ok = run_prepared(prepared).await.unwrap().into_json().unwrap();
        assert_eq!(ok["status"], "updated");
        assert_eq!(ok["revision"], 1);
        assert_eq!(ok["settings"]["memory"]["agentReadEnabled"], true);

        // 6. DangerFullAccess + incognito MUST require explicit approval even for non-privacy fields.
        let incognito_gate = TestGate::new(
            Sandbox::Disabled,
            WorkspaceAccess::DangerFullAccess,
            MutationProvenance::DirectHuman { incognito: true },
        );
        let prepared = prepare_update_with(
            store.clone(),
            incognito_gate.clone(),
            lang_input.clone(),
            json!({ "language": "zh-CN" }),
            ctx.clone(),
            cancel.clone(),
        )
        .await
        .unwrap();
        assert!(prepared.approval_id().is_some());
        assert_eq!(incognito_gate.approval_count(), 1);

        // 7. DangerFullAccess + DirectHuman + non-privacy field commits directly without approval.
        let direct_gate = TestGate::new(
            Sandbox::Disabled,
            WorkspaceAccess::DangerFullAccess,
            direct.clone(),
        );
        let prepared = prepare_update_with(
            store.clone(),
            direct_gate.clone(),
            lang_input,
            json!({ "language": "zh-CN" }),
            ctx.clone(),
            cancel.clone(),
        )
        .await
        .unwrap();
        assert!(prepared.approval_id().is_none());
        assert_eq!(direct_gate.approval_count(), 0);
        let ok = run_prepared(prepared).await.unwrap().into_json().unwrap();
        assert_eq!(ok["status"], "updated");
        assert_eq!(ok["revision"], 2);
        assert_eq!(ok["settings"]["language"], "zh-CN");

        // 8. Permission downgrade between prepare (AllowDirect) and execute (WorkspaceWrite) blocks commit.
        let downgrade_gate = TestGate::new(
            Sandbox::Disabled,
            WorkspaceAccess::DangerFullAccess,
            direct.clone(),
        );
        let en_input: UpdateInput = serde_json::from_value(json!({ "language": "en" })).unwrap();
        let prepared = prepare_update_with(
            store.clone(),
            downgrade_gate.clone(),
            en_input.clone(),
            json!({ "language": "en" }),
            ctx.clone(),
            cancel.clone(),
        )
        .await
        .unwrap();
        assert!(prepared.approval_id().is_none());
        downgrade_gate.set_access(WorkspaceAccess::WorkspaceWrite);
        let err = run_prepared(prepared).await.unwrap_err();
        assert!(err.to_string().contains("explicit approval"));
        assert_eq!(store.runtime_policy().await.unwrap().revision, 2);

        // 9. Provenance becoming NonDirect (e.g., steering automation merged) between prepare and execute blocks even an approved call.
        let steering_gate =
            TestGate::new(Sandbox::Disabled, WorkspaceAccess::WorkspaceWrite, direct);
        let prepared = prepare_update_with(
            store.clone(),
            steering_gate.clone(),
            en_input,
            json!({ "language": "en" }),
            ctx,
            cancel,
        )
        .await
        .unwrap();
        assert!(prepared.approval_id().is_some());
        steering_gate.set_provenance(MutationProvenance::NonDirect("automation steering".into()));
        let err = run_prepared(prepared).await.unwrap_err();
        assert!(err.to_string().contains("automation steering"));
        assert_eq!(store.runtime_policy().await.unwrap().revision, 2);

        store.shutdown().await.unwrap();
    }

    #[test]
    fn approval_summary_formats_field_diffs_cleanly() {
        let changes = vec![
            SettingChange {
                field: "language",
                before: json!("auto"),
                after: json!("zh-CN"),
            },
            SettingChange {
                field: "memory.enabled",
                before: json!(true),
                after: json!(false),
            },
            SettingChange {
                field: "compactionPrompt",
                before: json!("Keep it short."),
                after: Value::Null,
            },
        ];
        assert_eq!(
            approval_method(&changes),
            r#"update[language: "auto" -> "zh-CN", memory.enabled: true -> false, compactionPrompt: "Keep it short." -> null]"#
        );
    }

    #[test]
    fn declarations_are_valid_deferred_tool_schemas() {
        let tools = declarations();
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0].definition.name, GET);
        assert_eq!(tools[0].semantics, ToolSemantics::Parallel);
        assert_eq!(tools[1].definition.name, UPDATE);
        assert_eq!(tools[1].semantics, ToolSemantics::ExclusiveStep);
        assert!(
            tools[1]
                .definition
                .description
                .contains("ONLY call this tool when the user explicitly asks"),
            "SettingsUpdate description must constrain autonomous background modification"
        );

        let schema = &tools[1].definition.input_schema;
        assert!(
            schema.get("required").is_none()
                || schema["required"].as_array().is_some_and(Vec::is_empty),
            "UpdateInput fields must remain optional"
        );
        let props = schema["properties"].as_object().unwrap();
        assert!(props.contains_key("compactionPrompt"));
        assert!(props.contains_key("language"));
        assert!(props.contains_key("shell"));
        assert!(!props.contains_key("chatDefaults"));
        assert!(!props.contains_key("networkProxy"));

        // Non-nullable fields must not advertise null in their JSON schema.
        for key in [
            "expectedRevision",
            "personalization",
            "language",
            "memory",
            "workspaceInstructions",
            "predictions",
            "shell",
            "decisions",
        ] {
            assert!(
                !schema_allows_null(&props[key]),
                "non-nullable top-level property {key} should not allow null: {}",
                props[key]
            );
        }
        assert!(!schema_allows_null(
            &props["personalization"]["properties"]["displayName"]
        ));
        assert!(!schema_allows_null(
            &props["memory"]["properties"]["enabled"]
        ));
        assert!(!schema_allows_null(
            &props["memory"]["properties"]["agentReadEnabled"]
        ));
        assert!(!schema_allows_null(&props["shell"]["properties"]["titles"]));

        // Explicitly nullable fields must advertise null.
        assert!(schema_allows_null(&props["compactionPrompt"]));
        assert!(schema_allows_null(
            &props["personalization"]["properties"]["avatar"]
        ));
        assert!(schema_allows_null(
            &props["predictions"]["properties"]["prompt"]
        ));
    }
}
