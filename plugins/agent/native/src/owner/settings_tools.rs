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
//! the prompt prefix cache. Only a compile-time whitelist of non-privacy,
//! non-security, non-credential `RuntimePolicy` fields is exposed or writable.
//! Mutations require explicit human approval outside Full Access (and always
//! under scheduled background triggers), refuse Read-Only runs/sessions,
//! short-circuit no-ops without approval or revision bumps, and commit through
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
    durable::{ApprovalId, AuthorizationObligation, Trigger},
    language::LanguagePreference,
    tool_call::ToolRejection,
    tool_output::ToolSuccess,
    tools::{
        PreparationFuture, PreparedEffect, ToolCallContext, ToolDefinition, ToolError, ToolHandler,
        ToolNesting, ToolPreparer, ToolRegistration, ToolSemantics,
    },
};
use maka_config::ConfigurationStore;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

pub(crate) const GET: &str = "SettingsGet";
pub(crate) const UPDATE: &str = "SettingsUpdate";
pub(crate) const NAMES: &[&str] = &[GET, UPDATE];

const APPROVAL_VALUE_PREVIEW_CHARS: usize = 60;

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GetInput {}

#[derive(Clone, Debug, Default, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UpdateInput {
    /// Optional optimistic-concurrency revision from SettingsGet or a previous SettingsUpdate.
    /// When omitted, the revision captured during preparation is used for CAS.
    #[serde(default)]
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    expected_revision: Option<u64>,
    /// User personalization preferences (displayName and avatar color).
    #[serde(default)]
    personalization: Option<PersonalizationUpdate>,
    /// Interface and assistant language preference: "auto" or a canonical BCP-47 tag (e.g. "en", "zh-CN", "ja").
    #[serde(default)]
    language: Option<LanguagePreference>,
    /// Memory collection and agent read toggles.
    #[serde(default)]
    memory: Option<MemoryUpdate>,
    /// Workspace instructions (AGENTS.md / CLAUDE.md) loading toggle.
    #[serde(default)]
    workspace_instructions: Option<WorkspaceInstructionsUpdate>,
    /// Composer message prediction preferences.
    #[serde(default)]
    predictions: Option<PredictionsUpdate>,
    /// Custom context compaction prompt, or null to restore the built-in default.
    #[serde(default, deserialize_with = "deserialize_nullable_field")]
    #[schemars(with = "Option<String>")]
    compaction_prompt: Option<Option<String>>,
    /// Non-security shell presentation preferences (titles only).
    #[serde(default)]
    shell: Option<ShellUpdate>,
    /// Tool and skill recommendation preferences.
    #[serde(default)]
    decisions: Option<DecisionsUpdate>,
}

#[derive(Clone, Debug, Default, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PersonalizationUpdate {
    /// Display name shown in the UI and prompt context.
    #[serde(default)]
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
    #[serde(default)]
    enabled: Option<bool>,
    /// Whether agents may read stored memories.
    #[serde(default)]
    agent_read_enabled: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WorkspaceInstructionsUpdate {
    /// Whether workspace instruction files are included in prompts.
    #[serde(default)]
    enabled: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PredictionsUpdate {
    /// Whether composer message predictions are enabled.
    #[serde(default)]
    enabled: Option<bool>,
    /// Whether predictions run only in ordinary sessions (skipping Bot sessions).
    #[serde(default)]
    ordinary_sessions_only: Option<bool>,
    /// Sampling rate (0 to 100) for live message predictions.
    #[serde(default)]
    #[schemars(range(min = 0, max = 100))]
    live_sample_percent: Option<f64>,
    /// Sampling rate (0 to 100) for catch-up message predictions.
    #[serde(default)]
    #[schemars(range(min = 0, max = 100))]
    catch_up_sample_percent: Option<f64>,
    /// Custom prediction prompt, or null (or blank) to restore the built-in default.
    #[serde(default, deserialize_with = "deserialize_nullable_field")]
    #[schemars(with = "Option<String>")]
    prompt: Option<Option<String>>,
}

#[derive(Clone, Debug, Default, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ShellUpdate {
    /// Whether shell tool executions show generated titles.
    #[serde(default)]
    titles: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DecisionsUpdate {
    /// Whether to recommend deferred tools automatically.
    #[serde(default)]
    recommend_tools: Option<bool>,
    /// Whether to recommend skills automatically.
    #[serde(default)]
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
            "Update non-sensitive Maka application settings (personalization, language, memory, workspace instructions, composer predictions, compaction prompt, shell titles, or recommendation toggles). ONLY call this tool when the user explicitly asks to change Maka settings; never modify settings autonomously during background automations, scheduled tasks, or patrols. Rejects security, privacy, proxy, shell executable, sandbox, and credential fields. Returns field-level before/after diffs; no-op updates return status 'unchanged' without prompting for approval or incrementing revision. Requires user approval outside Full Access and is prohibited in Read-Only mode.",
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

fn evaluate_mutation_policy(
    spec_sandbox: &maka_sandbox::Sandbox,
    access: WorkspaceAccess,
    trigger: &Trigger,
) -> SettingsMutationPolicy {
    if !crate::mcp::floor_allows_mcp(spec_sandbox) {
        SettingsMutationPolicy::Denied(
            "Application settings cannot be modified in a read-only run.".into(),
        )
    } else if access == WorkspaceAccess::ReadOnly {
        SettingsMutationPolicy::Denied(
            "Application settings cannot be modified in read-only mode.".into(),
        )
    } else if matches!(spec_sandbox, maka_sandbox::Sandbox::Disabled)
        && access == WorkspaceAccess::DangerFullAccess
        && !matches!(trigger, Trigger::Schedule { .. })
    {
        SettingsMutationPolicy::AllowDirect
    } else {
        SettingsMutationPolicy::RequireApproval
    }
}

async fn settings_mutation_policy(
    access: &RunAccess,
) -> Result<(SettingsMutationPolicy, ResolvedConfiguration), String> {
    let live = access
        .live_configuration()
        .await
        .map_err(|error| error.to_string())?;
    let spec = access.spec();
    let policy = evaluate_mutation_policy(
        &spec.permission_ceiling.sandbox,
        live.permissions.access,
        &spec.trigger,
    );
    Ok((policy, live))
}

async fn verify_execution_policy(access: &RunAccess, approved: bool) -> Result<(), ToolError> {
    if approved {
        access.require_execution().await?;
    }
    let (policy, _) = settings_mutation_policy(access)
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
        if let Some(text) = compaction_prompt
            && text.trim().is_empty()
        {
            return Err(
                "compactionPrompt cannot be blank; pass null to restore the built-in default."
                    .into(),
            );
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

async fn prepare_update(
    owner: Arc<Owner>,
    access: Arc<RunAccess>,
    input: UpdateInput,
    confirmation_input: Value,
    context: ToolCallContext,
    cancellation: CancellationToken,
) -> Result<PreparedEffect, ToolRejection> {
    let (policy, _) = settings_mutation_policy(&access)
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

    let cas_revision = input.expected_revision.unwrap_or(snapshot.revision);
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
    let approved = approval.is_some();
    let prepared = PreparedEffect::new(move |cancel| {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(ToolError::Failed("SettingsUpdate cancelled".into()));
            }
            verify_execution_policy(&access, approved).await?;
            let payload = commit_update(&owner.configuration, cas_revision, &input).await?;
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
    use maka_agent_facts::configuration::policy::ShellPreference;
    use maka_event_log::root::{RootNamespaces, RootOwner};
    use maka_sandbox::{Network, Sandbox, filesystem};

    async fn test_store() -> (tempfile::TempDir, ConfigurationStore) {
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
        let store = ConfigurationStore::for_root(owner).await.unwrap();
        (temp, store)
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

        // Sensitive / security / credential / privacy fields must never appear.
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

        // shell must only expose titles, never preference or executable.
        let shell = settings["shell"].as_object().unwrap();
        assert_eq!(shell.len(), 1);
        assert_eq!(shell.get("titles"), Some(&json!(true)));
        assert!(!shell.contains_key("preference"));
        assert!(!shell.contains_key("executable"));

        store.shutdown().await.unwrap();
    }

    #[test]
    fn deny_unknown_fields_rejects_sensitive_and_unknown_inputs() {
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

        // Invalid BCP-47 language tag is rejected at deserialization.
        assert!(
            serde_json::from_value::<UpdateInput>(json!({ "language": "not a locale!" })).is_err()
        );
        // SettingsGet rejects any unexpected fields.
        assert!(serde_json::from_value::<GetInput>(json!({ "includeSecrets": true })).is_err());
    }

    #[tokio::test]
    async fn settings_update_applies_diff_clears_null_handles_noop_and_conflicts() {
        let (_temp, store) = test_store().await;

        // Seed a non-default shell preference/executable to verify shell.titles updates preserve them.
        let mut seeded = store.runtime_policy().await.unwrap().policy;
        seeded.shell.preference = ShellPreference::Auto;
        seeded.shell.executable = String::new();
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
    fn mutation_policy_enforces_readonly_approval_and_schedule_boundaries() {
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
        let message_trigger = Trigger::Message {
            message_id: "msg-1".into(),
        };
        let schedule_trigger = Trigger::Schedule {
            schedule_id: "sched-1".into(),
        };

        // ReadOnly floor or ReadOnly session access is always denied.
        assert!(matches!(
            evaluate_mutation_policy(
                &readonly_floor,
                WorkspaceAccess::WorkspaceWrite,
                &message_trigger
            ),
            SettingsMutationPolicy::Denied(_)
        ));
        assert!(matches!(
            evaluate_mutation_policy(&writable_floor, WorkspaceAccess::ReadOnly, &message_trigger),
            SettingsMutationPolicy::Denied(_)
        ));
        assert!(matches!(
            evaluate_mutation_policy(
                &Sandbox::Disabled,
                WorkspaceAccess::ReadOnly,
                &message_trigger
            ),
            SettingsMutationPolicy::Denied(_)
        ));

        // WorkspaceWrite requires approval (for both ordinary sessions and Bot).
        assert_eq!(
            evaluate_mutation_policy(
                &writable_floor,
                WorkspaceAccess::WorkspaceWrite,
                &message_trigger
            ),
            SettingsMutationPolicy::RequireApproval
        );

        // DangerFullAccess with Disabled sandbox allows direct interactive updates.
        assert_eq!(
            evaluate_mutation_policy(
                &Sandbox::Disabled,
                WorkspaceAccess::DangerFullAccess,
                &message_trigger
            ),
            SettingsMutationPolicy::AllowDirect
        );

        // Scheduled background trigger still requires explicit approval even under DangerFullAccess.
        assert_eq!(
            evaluate_mutation_policy(
                &Sandbox::Disabled,
                WorkspaceAccess::DangerFullAccess,
                &schedule_trigger
            ),
            SettingsMutationPolicy::RequireApproval
        );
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
        let props = tools[1].definition.input_schema["properties"]
            .as_object()
            .unwrap();
        assert!(props.contains_key("compactionPrompt"));
        assert!(props.contains_key("language"));
        assert!(props.contains_key("shell"));
        assert!(!props.contains_key("chatDefaults"));
        assert!(!props.contains_key("networkProxy"));
    }
}
