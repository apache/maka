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

//! Non-sensitive preference projection and patching shared across settings surfaces.

use super::{
    DecisionPolicy, EnabledPolicy, MemoryPolicy, MessagePredictionSettings, Personalization,
    ProfileAvatar, RuntimePolicy, RuntimePolicySnapshot,
};
use crate::configuration::present;
use crate::language::LanguagePreference;
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NonSensitivePreferences {
    pub personalization: Personalization,
    pub language: LanguagePreference,
    pub memory: MemoryPolicy,
    pub workspace_instructions: EnabledPolicy,
    pub predictions: MessagePredictionSettings,
    pub compaction_prompt: Option<String>,
    pub shell: NonSensitiveShellPreferences,
    pub decisions: DecisionPolicy,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NonSensitiveShellPreferences {
    pub titles: bool,
}

impl NonSensitivePreferences {
    pub fn from_policy(policy: &RuntimePolicy) -> Self {
        Self {
            personalization: policy.personalization.clone(),
            language: policy.language.clone().unwrap_or(LanguagePreference::Auto),
            memory: policy.memory.clone(),
            workspace_instructions: policy.workspace_instructions.clone(),
            predictions: policy.predictions.clone(),
            compaction_prompt: policy.compaction_prompt.clone(),
            shell: NonSensitiveShellPreferences {
                titles: policy.shell.titles,
            },
            decisions: policy.decisions,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreferenceChange {
    pub field: &'static str,
    pub before: Value,
    pub after: Value,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NonSensitivePreferencesPatch {
    /// User personalization preferences (displayName and avatar color).
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "PersonalizationPreferencePatch")]
    pub personalization: Option<PersonalizationPreferencePatch>,
    /// Interface and assistant language preference: "auto" or a canonical BCP-47 tag (e.g. "en", "zh-CN", "ja").
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "LanguagePreference")]
    pub language: Option<LanguagePreference>,
    /// Memory collection and agent read toggles.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "MemoryPreferencePatch")]
    pub memory: Option<MemoryPreferencePatch>,
    /// Workspace instructions (AGENTS.md / CLAUDE.md) loading toggle.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "EnabledPreferencePatch")]
    pub workspace_instructions: Option<EnabledPreferencePatch>,
    /// Composer message prediction preferences.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "PredictionsPreferencePatch")]
    pub predictions: Option<PredictionsPreferencePatch>,
    /// Custom compaction prompt override; pass null or blank to restore the built-in default.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<String>")]
    pub compaction_prompt: Option<Option<String>>,
    /// Non-sensitive shell UI preferences (titles only; shell executable/preference cannot be changed).
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "ShellPreferencePatch")]
    pub shell: Option<ShellPreferencePatch>,
    /// Automatic tool and skill recommendation toggles.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "DecisionsPreferencePatch")]
    pub decisions: Option<DecisionsPreferencePatch>,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PersonalizationPreferencePatch {
    /// Display name shown in the UI; blank clears it.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "String")]
    pub display_name: Option<String>,
    /// Profile avatar color ("blue", "green", "rose", "amber") or null to clear.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<ProfileAvatar>")]
    pub avatar: Option<Option<ProfileAvatar>>,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MemoryPreferencePatch {
    /// Whether automatic conversation memory is enabled.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "bool")]
    pub enabled: Option<bool>,
    /// Whether agents may read stored memories.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "bool")]
    pub agent_read_enabled: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EnabledPreferencePatch {
    /// Whether workspace instructions (AGENTS.md / CLAUDE.md) are loaded.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "bool")]
    pub enabled: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PredictionsPreferencePatch {
    /// Enable or disable composer message predictions.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "bool")]
    pub enabled: Option<bool>,
    /// Limit predictions to ordinary sessions only.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "bool")]
    pub ordinary_sessions_only: Option<bool>,
    /// Live sampling percentage (0 to 100).
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "f64", range(min = 0, max = 100))]
    pub live_sample_percent: Option<f64>,
    /// Catch-up sampling percentage (0 to 100).
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "f64", range(min = 0, max = 100))]
    pub catch_up_sample_percent: Option<f64>,
    /// Custom prediction prompt; pass null or blank to restore the built-in default.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<String>")]
    pub prompt: Option<Option<String>>,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShellPreferencePatch {
    /// Whether shell commands display generated titles.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "bool")]
    pub titles: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DecisionsPreferencePatch {
    /// Enable automatic tool recommendations.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "bool")]
    pub recommend_tools: Option<bool>,
    /// Enable automatic skill recommendations.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "bool")]
    pub recommend_skills: Option<bool>,
    /// Enable automatic risk checks for desktop and browser actions.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "bool")]
    pub computer_risk: Option<bool>,
    /// Enable cache-safe per-turn dynamic reasoning effort selection.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "bool")]
    pub dynamic_effort: Option<bool>,
}

fn nullable<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

pub fn normalize_optional_text(value: Option<String>) -> Option<String> {
    value.filter(|text| !text.trim().is_empty())
}

pub fn normalize_optional_string(value: String) -> String {
    normalize_optional_text(Some(value)).unwrap_or_default()
}

fn normalize_percent(value: f64) -> f64 {
    if value == 0.0 { 0.0 } else { value }
}

fn update_field<T: PartialEq + Serialize>(
    changes: &mut Vec<PreferenceChange>,
    field: &'static str,
    slot: &mut T,
    after: T,
) {
    if *slot != after {
        changes.push(PreferenceChange {
            field,
            before: json!(&*slot),
            after: json!(&after),
        });
        *slot = after;
    }
}

impl NonSensitivePreferencesPatch {
    pub fn apply(
        &self,
        current: &RuntimePolicy,
    ) -> Result<(RuntimePolicy, Vec<PreferenceChange>), String> {
        let mut next = current.clone();
        let mut changes = Vec::new();

        if let Some(personalization) = &self.personalization {
            if let Some(display_name) = &personalization.display_name {
                update_field(
                    &mut changes,
                    "personalization.displayName",
                    &mut next.personalization.display_name,
                    normalize_optional_string(display_name.clone()),
                );
            }
            if let Some(avatar) = personalization.avatar {
                update_field(
                    &mut changes,
                    "personalization.avatar",
                    &mut next.personalization.avatar,
                    avatar,
                );
            }
        }

        if let Some(language) = &self.language {
            let before = next.language.clone().unwrap_or(LanguagePreference::Auto);
            if *language != before {
                changes.push(PreferenceChange {
                    field: "language",
                    before: json!(before),
                    after: json!(language),
                });
                next.language = Some(language.clone());
            }
        }

        if let Some(memory) = &self.memory {
            if let Some(enabled) = memory.enabled {
                update_field(
                    &mut changes,
                    "memory.enabled",
                    &mut next.memory.enabled,
                    enabled,
                );
            }
            if let Some(agent_read_enabled) = memory.agent_read_enabled {
                update_field(
                    &mut changes,
                    "memory.agentReadEnabled",
                    &mut next.memory.agent_read_enabled,
                    agent_read_enabled,
                );
            }
        }

        if let Some(workspace_instructions) = &self.workspace_instructions
            && let Some(enabled) = workspace_instructions.enabled
        {
            update_field(
                &mut changes,
                "workspaceInstructions.enabled",
                &mut next.workspace_instructions.enabled,
                enabled,
            );
        }

        if let Some(predictions) = &self.predictions {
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
                candidate.prompt = normalize_optional_text(prompt.clone());
            }
            candidate.validate()?;

            update_field(
                &mut changes,
                "predictions.enabled",
                &mut next.predictions.enabled,
                candidate.enabled,
            );
            update_field(
                &mut changes,
                "predictions.ordinarySessionsOnly",
                &mut next.predictions.ordinary_sessions_only,
                candidate.ordinary_sessions_only,
            );
            update_field(
                &mut changes,
                "predictions.liveSamplePercent",
                &mut next.predictions.live_sample_percent,
                candidate.live_sample_percent,
            );
            update_field(
                &mut changes,
                "predictions.catchUpSamplePercent",
                &mut next.predictions.catch_up_sample_percent,
                candidate.catch_up_sample_percent,
            );
            update_field(
                &mut changes,
                "predictions.prompt",
                &mut next.predictions.prompt,
                candidate.prompt,
            );
        }

        if let Some(compaction_prompt) = &self.compaction_prompt {
            update_field(
                &mut changes,
                "compactionPrompt",
                &mut next.compaction_prompt,
                normalize_optional_text(compaction_prompt.clone()),
            );
        }

        if let Some(shell) = &self.shell
            && let Some(titles) = shell.titles
        {
            update_field(&mut changes, "shell.titles", &mut next.shell.titles, titles);
        }

        if let Some(decisions) = &self.decisions {
            if let Some(recommend_tools) = decisions.recommend_tools {
                update_field(
                    &mut changes,
                    "decisions.recommendTools",
                    &mut next.decisions.recommend_tools,
                    recommend_tools,
                );
            }
            if let Some(computer_risk) = decisions.computer_risk {
                update_field(
                    &mut changes,
                    "decisions.computerRisk",
                    &mut next.decisions.computer_risk,
                    computer_risk,
                );
            }
            if let Some(recommend_skills) = decisions.recommend_skills {
                update_field(
                    &mut changes,
                    "decisions.recommendSkills",
                    &mut next.decisions.recommend_skills,
                    recommend_skills,
                );
            }
            if let Some(dynamic_effort) = decisions.dynamic_effort {
                update_field(
                    &mut changes,
                    "decisions.dynamicEffort",
                    &mut next.decisions.dynamic_effort,
                    dynamic_effort,
                );
            }
        }

        RuntimePolicySnapshot {
            revision: 1,
            policy: next.clone(),
        }
        .validate()?;

        Ok((next, changes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::configuration::policy::{ProxyProtocol, ShellPreference};
    use crate::execution::SandboxMode;

    #[test]
    fn computer_risk_opt_in_is_independent_of_recommendations() {
        let mut policy = RuntimePolicy::default();
        policy.decisions.recommend_tools = false;
        policy.decisions.recommend_skills = false;
        let patch: NonSensitivePreferencesPatch = serde_json::from_value(json!({
            "decisions": { "computerRisk": true }
        }))
        .unwrap();
        let (updated, changes) = patch.apply(&policy).unwrap();
        assert_eq!(
            updated.decisions,
            DecisionPolicy {
                recommend_tools: false,
                recommend_skills: false,
                computer_risk: true,
                dynamic_effort: false,
            }
        );
        assert_eq!(
            changes,
            [PreferenceChange {
                field: "decisions.computerRisk",
                before: json!(false),
                after: json!(true)
            }]
        );

        let effort_patch: NonSensitivePreferencesPatch = serde_json::from_value(json!({
            "decisions": { "dynamicEffort": true }
        }))
        .unwrap();
        let (with_effort, effort_changes) = effort_patch.apply(&updated).unwrap();
        assert_eq!(
            with_effort.decisions,
            DecisionPolicy {
                recommend_tools: false,
                recommend_skills: false,
                computer_risk: true,
                dynamic_effort: true,
            }
        );
        assert_eq!(
            effort_changes,
            [PreferenceChange {
                field: "decisions.dynamicEffort",
                before: json!(false),
                after: json!(true)
            }]
        );
    }

    #[test]
    fn projection_excludes_sensitive_fields_and_patch_rejects_them() {
        let mut policy = RuntimePolicy::default();
        policy.network_proxy.enabled = true;
        policy.network_proxy.username = "secret-user".into();
        policy.chat_defaults.sandbox_mode = SandboxMode::DangerFullAccess;
        policy.shell.preference = ShellPreference::GitBash;
        policy.shell.executable = "/bin/bash".into();
        policy.external_agents.antigravity.executable = "/usr/local/bin/agy".into();

        let projected = serde_json::to_value(NonSensitivePreferences::from_policy(&policy))
            .expect("serialize projection");
        for forbidden in [
            "networkProxy",
            "chatDefaults",
            "externalAgents",
            "promptTemplates",
            "imageGeneration",
        ] {
            assert!(projected.get(forbidden).is_none(), "leaked {forbidden}");
        }
        assert!(projected["shell"].get("executable").is_none());
        assert!(projected["shell"].get("preference").is_none());
        assert_eq!(projected["language"], json!("auto"));

        for invalid in [
            json!({ "networkProxy": { "enabled": false } }),
            json!({ "chatDefaults": { "sandboxMode": "danger_full_access" } }),
            json!({ "shell": { "executable": "/bin/sh" } }),
            json!({ "externalAgents": { "antigravity": { "executable": "/bin/sh" } } }),
            json!({ "language": null }),
            json!({ "personalization": { "displayName": null } }),
            json!({ "memory": { "enabled": null } }),
            json!({ "shell": { "titles": null } }),
        ] {
            assert!(
                serde_json::from_value::<NonSensitivePreferencesPatch>(invalid.clone()).is_err(),
                "expected rejection for {invalid}"
            );
        }
    }

    #[test]
    fn blank_text_normalization_is_uniform_and_preserves_long_prompts_and_sensitive_fields() {
        let mut policy = RuntimePolicy::default();
        policy.personalization.display_name = "Ada".into();
        policy.compaction_prompt = Some("Existing compaction".into());
        policy.predictions.prompt = Some("Existing prediction".into());
        policy.network_proxy.enabled = true;
        policy.network_proxy.protocol = ProxyProtocol::Socks5;
        policy.network_proxy.host = "proxy.internal".into();
        policy.shell.executable = "/opt/bash".into();

        let clear_patch: NonSensitivePreferencesPatch = serde_json::from_value(json!({
            "personalization": { "displayName": "   	  " },
            "compactionPrompt": "
        ",
            "predictions": { "prompt": "   ", "liveSamplePercent": -0.0 }
        }))
        .expect("parse blank patch");
        let (cleared, changes) = clear_patch.apply(&policy).expect("apply blank patch");
        assert_eq!(cleared.personalization.display_name, "");
        assert_eq!(cleared.compaction_prompt, None);
        assert_eq!(cleared.predictions.prompt, None);
        assert_eq!(
            cleared.predictions.live_sample_percent.to_bits(),
            0.0_f64.to_bits()
        );
        assert_eq!(cleared.network_proxy, policy.network_proxy);
        assert_eq!(cleared.shell.executable, "/opt/bash");
        assert_eq!(changes.len(), 4);

        let long_prompt = "x".repeat(20_000);
        let long_patch: NonSensitivePreferencesPatch = serde_json::from_value(json!({
            "personalization": { "displayName": "A".repeat(256) },
            "compactionPrompt": long_prompt,
            "predictions": { "prompt": "y".repeat(12_000) }
        }))
        .expect("parse long prompt patch");
        let (updated, _) = long_patch.apply(&cleared).expect("no tool-only length cap");
        assert_eq!(updated.personalization.display_name.len(), 256);
        assert_eq!(
            updated.compaction_prompt.as_deref().map(str::len),
            Some(20_000)
        );
        assert_eq!(
            updated.predictions.prompt.as_deref().map(str::len),
            Some(12_000)
        );

        let noop_patch: NonSensitivePreferencesPatch = serde_json::from_value(json!({
            "language": "auto",
            "shell": { "titles": true }
        }))
        .expect("parse noop patch");
        let (same, noop_changes) = noop_patch.apply(&updated).expect("apply noop");
        assert!(noop_changes.is_empty());
        assert_eq!(same, updated);

        let bad_percent: NonSensitivePreferencesPatch = serde_json::from_value(json!({
            "predictions": { "liveSamplePercent": 101.0 }
        }))
        .expect("parse out-of-range percent");
        assert!(bad_percent.apply(&updated).is_err());
    }
}
