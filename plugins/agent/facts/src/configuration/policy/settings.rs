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

use crate::configuration::present;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProxyProtocol {
    Http,
    Https,
    Socks5,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NetworkProxy {
    pub enabled: bool,
    pub protocol: ProxyProtocol,
    pub host: String,
    pub port: u16,
    pub auth_enabled: bool,
    pub username: String,
    pub bypass_list: Vec<String>,
    pub auto_bypass_domains: Vec<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Personalization {
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<ProfileAvatar>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProfileAvatar {
    Blue,
    Green,
    Rose,
    Amber,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "BakaWorkerPillsMode")]
pub enum BakaWorkerPillsMode {
    #[default]
    Off,
    WhenSidebarClosed,
    Always,
}

impl BakaWorkerPillsMode {
    pub fn is_off(&self) -> bool {
        matches!(self, Self::Off)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BakaAppearance {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    pub avatar: BakaAvatar,
    pub show_capsule_avatar: bool,
    #[serde(default, skip_serializing_if = "BakaWorkerPillsMode::is_off")]
    pub worker_pills_mode: BakaWorkerPillsMode,
}

impl Default for BakaAppearance {
    fn default() -> Self {
        Self {
            display_name: None,
            avatar: BakaAvatar::default(),
            show_capsule_avatar: true,
            worker_pills_mode: BakaWorkerPillsMode::Off,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum BakaAvatar {
    Preset {
        shape: BakaAvatarShape,
        color: BakaAvatarColor,
    },
    Custom {
        default_asset: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        working_asset: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        waiting_asset: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error_asset: Option<String>,
    },
}

impl Default for BakaAvatar {
    fn default() -> Self {
        Self::Preset {
            shape: BakaAvatarShape::Classic,
            color: BakaAvatarColor::Sky,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BakaAvatarShape {
    Classic,
    Cloud,
    Ghost,
    Cat,
    Sprout,
    Pebble,
    Flower,
    Robot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BakaAvatarColor {
    Sky,
    Coral,
    Mint,
    Amber,
    Grape,
    Teal,
    Berry,
    Slate,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MemoryPolicy {
    pub enabled: bool,
    pub agent_read_enabled: bool,
}
impl Default for MemoryPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            agent_read_enabled: true,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "DecisionPolicy")]
pub struct DecisionPolicy {
    pub recommend_tools: bool,
    pub recommend_skills: bool,
    pub computer_risk: bool,
    pub dynamic_effort: bool,
}
impl Default for DecisionPolicy {
    fn default() -> Self {
        Self {
            recommend_tools: true,
            recommend_skills: true,
            computer_risk: false,
            dynamic_effort: false,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnabledPolicy {
    pub enabled: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ShellPreference {
    Auto,
    GitBash,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShellPolicy {
    pub preference: ShellPreference,
    pub executable: String,
    pub titles: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "PromptTemplatePinAction")]
pub enum PromptTemplatePinAction {
    Send,
    Insert,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "ImageGenerationPolicy")]
pub enum ImageGenerationPolicy {
    #[default]
    Auto,
    Disabled,
    Target {
        #[serde(
            default,
            rename = "hostRootId",
            skip_serializing_if = "Option::is_none"
        )]
        host_root_id: Option<String>,
        #[serde(rename = "connectionId")]
        connection_id: String,
        #[serde(rename = "modelId")]
        model_id: String,
    },
}

impl ImageGenerationPolicy {
    pub fn is_auto(&self) -> bool {
        matches!(self, Self::Auto)
    }
}

pub const MAX_DICTATION_MODEL_CHARS: usize = 256;
pub const MAX_DICTATION_LANGUAGE_CHARS: usize = 32;
pub const MAX_DICTATION_PROMPT_CHARS: usize = 1024;
pub const MAX_DICTATION_LOCAL_MODEL_ID_CHARS: usize = 64;
pub const DEFAULT_LOCAL_DICTATION_MODEL_ID: &str = "whisper-base-int8";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "DictationProtocol")]
pub enum DictationProtocol {
    DeepseekToolsAsr,
    OpenaiAudioTranscriptions,
    DeepgramListenV1,
    DashscopeAsr,
    VolcengineAsrFlash,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "DictationAudioDestination")]
pub enum DictationAudioDestination {
    HostLoopback,
    RemoteEndpoint,
    OnDevice,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "DictationTarget")]
pub enum DictationTarget {
    Connection {
        connection_id: String,
        protocol: DictationProtocol,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
    },
    LocalNative {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model_id: Option<String>,
    },
}

fn is_false(value: &bool) -> bool {
    !*value
}

pub const MAX_DICTATION_POLISH_DICTIONARY_TERMS: usize = 200;
pub const MAX_DICTATION_POLISH_TERM_CHARS: usize = 64;
pub const MAX_DICTATION_POLISH_CONNECTION_ID_CHARS: usize = 256;
pub const MAX_DICTATION_POLISH_MODEL_ID_CHARS: usize = 256;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "DictationPolishPolicy")]
pub struct DictationPolishPolicy {
    #[serde(default, skip_serializing_if = "is_false")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dictionary_terms: Vec<String>,
}

impl DictationPolishPolicy {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "DictationPolicy")]
pub struct DictationPolicy {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<DictationTarget>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub allow_loopback: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "DictationPolishPolicy::is_default")]
    pub polish: DictationPolishPolicy,
}

impl DictationPolicy {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

pub const DEFAULT_COLD_ARCHIVE_AFTER_DAYS: u32 = 14;
pub const DEFAULT_PRUNE_STALE_TRACES_AFTER_DAYS: u32 = 90;
pub const MAX_STORAGE_LIFECYCLE_DAYS: u32 = 3650;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "StorageLifecyclePolicy")]
pub struct StorageLifecyclePolicy {
    #[serde(default = "default_cold_archive_after_days")]
    pub cold_archive_after_days: Option<u32>,
    #[serde(default = "default_archive_explicitly_archived")]
    pub archive_explicitly_archived: bool,
    #[serde(default = "default_prune_stale_traces_after_days")]
    pub prune_stale_traces_after_days: Option<u32>,
}

fn default_cold_archive_after_days() -> Option<u32> {
    Some(DEFAULT_COLD_ARCHIVE_AFTER_DAYS)
}

fn default_archive_explicitly_archived() -> bool {
    true
}

fn default_prune_stale_traces_after_days() -> Option<u32> {
    Some(DEFAULT_PRUNE_STALE_TRACES_AFTER_DAYS)
}

impl Default for StorageLifecyclePolicy {
    fn default() -> Self {
        Self {
            cold_archive_after_days: Some(DEFAULT_COLD_ARCHIVE_AFTER_DAYS),
            archive_explicitly_archived: true,
            prune_stale_traces_after_days: Some(DEFAULT_PRUNE_STALE_TRACES_AFTER_DAYS),
        }
    }
}

impl StorageLifecyclePolicy {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn validate(&self) -> Result<(), String> {
        if let Some(days) = self.cold_archive_after_days
            && !(1..=MAX_STORAGE_LIFECYCLE_DAYS).contains(&days)
        {
            return Err(format!(
                "storageLifecycle.coldArchiveAfterDays must be within 1..={MAX_STORAGE_LIFECYCLE_DAYS}"
            ));
        }
        if let Some(days) = self.prune_stale_traces_after_days
            && !(1..=MAX_STORAGE_LIFECYCLE_DAYS).contains(&days)
        {
            return Err(format!(
                "storageLifecycle.pruneStaleTracesAfterDays must be within 1..={MAX_STORAGE_LIFECYCLE_DAYS}"
            ));
        }
        Ok(())
    }
}

fn default_remote_sharing_co_located() -> bool {
    true
}

fn default_remote_sharing_external_agents() -> bool {
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "RemoteModelSharingPolicy")]
pub struct RemoteModelSharingPolicy {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_remote_sharing_co_located")]
    pub allow_co_located: bool,
    #[serde(default = "default_remote_sharing_external_agents")]
    pub share_external_agents: bool,
}

impl Default for RemoteModelSharingPolicy {
    fn default() -> Self {
        Self {
            enabled: false,
            allow_co_located: true,
            share_external_agents: true,
        }
    }
}

impl RemoteModelSharingPolicy {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn allows_models(&self, co_located: bool) -> bool {
        if co_located {
            self.allow_co_located
        } else {
            self.enabled
        }
    }

    pub fn allows_external(&self, co_located: bool) -> bool {
        self.allows_models(co_located) && self.share_external_agents
    }

    pub fn effective_scope(&self, co_located: bool) -> ShareScope {
        let models = if self.allows_models(co_located) {
            ModelShareScope::All
        } else {
            ModelShareScope::None
        };
        let external_agents = if self.allows_external(co_located) {
            ExternalAgentShareScope::All
        } else {
            ExternalAgentShareScope::None
        };
        ShareScope {
            models,
            external_agents,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ScopedModelRef")]
pub struct ScopedModelRef {
    pub connection_id: String,
    pub model_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "mode",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "ModelShareScope")]
pub enum ModelShareScope {
    #[default]
    None,
    All,
    Selected {
        #[serde(default)]
        connection_ids: Vec<String>,
        #[serde(default)]
        models: Vec<ScopedModelRef>,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "mode",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "ExternalAgentShareScope")]
pub enum ExternalAgentShareScope {
    #[default]
    None,
    All,
    Selected {
        #[serde(default)]
        runtimes: Vec<String>,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ShareScope")]
pub struct ShareScope {
    pub models: ModelShareScope,
    #[serde(default)]
    pub external_agents: ExternalAgentShareScope,
}

impl ShareScope {
    pub fn allows_any_models(&self) -> bool {
        match &self.models {
            ModelShareScope::None => false,
            ModelShareScope::All => true,
            ModelShareScope::Selected {
                connection_ids,
                models,
            } => !connection_ids.is_empty() || !models.is_empty(),
        }
    }

    pub fn allows_model(&self, connection_id: &str, model_id: &str) -> bool {
        match &self.models {
            ModelShareScope::None => false,
            ModelShareScope::All => true,
            ModelShareScope::Selected {
                connection_ids,
                models,
            } => {
                connection_ids.iter().any(|id| id == connection_id)
                    || models
                        .iter()
                        .any(|m| m.connection_id == connection_id && m.model_id == model_id)
            }
        }
    }

    pub fn allows_any_external(&self) -> bool {
        match &self.external_agents {
            ExternalAgentShareScope::None => false,
            ExternalAgentShareScope::All => true,
            ExternalAgentShareScope::Selected { runtimes } => !runtimes.is_empty(),
        }
    }

    pub fn allows_external(&self, runtime: &str) -> bool {
        match &self.external_agents {
            ExternalAgentShareScope::None => false,
            ExternalAgentShareScope::All => true,
            ExternalAgentShareScope::Selected { runtimes } => {
                runtimes.iter().any(|allowed| allowed == runtime)
            }
        }
    }

    pub fn selected_external_runtimes(&self) -> Option<&[String]> {
        match &self.external_agents {
            ExternalAgentShareScope::Selected { runtimes } => Some(runtimes.as_slice()),
            ExternalAgentShareScope::None | ExternalAgentShareScope::All => None,
        }
    }

    pub fn is_empty(&self) -> bool {
        !self.allows_any_models() && !self.allows_any_external()
    }

    pub fn normalize(&mut self) {
        if let ModelShareScope::Selected {
            connection_ids,
            models,
        } = &mut self.models
        {
            connection_ids.sort();
            connection_ids.dedup();
            models.sort();
            models.dedup();
            models.retain(|m| !connection_ids.iter().any(|c| c == &m.connection_id));
        }
        if let ExternalAgentShareScope::Selected { runtimes } = &mut self.external_agents {
            runtimes.sort();
            runtimes.dedup();
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "PromptTemplate")]
pub struct PromptTemplate {
    pub id: String,
    pub name: String,
    pub title: String,
    pub content: String,
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub updated_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin_action: Option<PromptTemplatePinAction>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentSettingsPatch {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub personalization: Option<PersonalizationPatch>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub memory: Option<MemoryPatch>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub workspace_instructions: Option<EnabledPatch>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PersonalizationPatch {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub display_name: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MemoryPatch {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub enabled: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub agent_read_enabled: Option<bool>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnabledPatch {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub enabled: Option<bool>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "BakaChoiceAutoExpire")]
pub enum BakaChoiceAutoExpire {
    #[default]
    Off,
    #[serde(rename = "24h")]
    After24h,
    #[serde(rename = "3d")]
    After3d,
    #[serde(rename = "7d")]
    After7d,
}

impl BakaChoiceAutoExpire {
    pub fn is_default(&self) -> bool {
        matches!(self, Self::Off)
    }

    pub fn ttl_ms(self) -> Option<i64> {
        match self {
            Self::Off => None,
            Self::After24h => Some(24 * 60 * 60 * 1_000),
            Self::After3d => Some(3 * 24 * 60 * 60 * 1_000),
            Self::After7d => Some(7 * 24 * 60 * 60 * 1_000),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::After24h => "24h",
            Self::After3d => "3d",
            Self::After7d => "7d",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn baka_appearance_defaults_worker_pills_mode_to_off_and_omits_default_in_json() {
        let appearance = BakaAppearance::default();
        assert_eq!(appearance.worker_pills_mode, BakaWorkerPillsMode::Off);
        assert_eq!(
            serde_json::to_value(&appearance).unwrap(),
            json!({
                "avatar": { "kind": "preset", "shape": "classic", "color": "sky" },
                "showCapsuleAvatar": true
            })
        );
    }

    #[test]
    fn baka_appearance_deserializes_legacy_json_without_worker_pills_mode() {
        let legacy = json!({
            "displayName": "River",
            "showCapsuleAvatar": false,
            "avatar": { "kind": "preset", "shape": "sprout", "color": "sky" }
        });
        let decoded: BakaAppearance = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(decoded.worker_pills_mode, BakaWorkerPillsMode::Off);
        assert_eq!(serde_json::to_value(&decoded).unwrap(), legacy);
    }

    #[test]
    fn baka_appearance_roundtrips_all_worker_pills_modes_and_rejects_invalid() {
        for (wire, expected) in [
            ("off", BakaWorkerPillsMode::Off),
            (
                "when_sidebar_closed",
                BakaWorkerPillsMode::WhenSidebarClosed,
            ),
            ("always", BakaWorkerPillsMode::Always),
        ] {
            let input = json!({
                "showCapsuleAvatar": true,
                "workerPillsMode": wire,
                "avatar": { "kind": "preset", "shape": "classic", "color": "sky" }
            });
            let decoded: BakaAppearance = serde_json::from_value(input).unwrap();
            assert_eq!(decoded.worker_pills_mode, expected);
            let encoded = serde_json::to_value(&decoded).unwrap();
            if expected.is_off() {
                assert!(encoded.get("workerPillsMode").is_none());
            } else {
                assert_eq!(encoded["workerPillsMode"], json!(wire));
            }
        }

        let invalid = json!({
            "showCapsuleAvatar": true,
            "workerPillsMode": "sometimes",
            "avatar": { "kind": "preset", "shape": "classic", "color": "sky" }
        });
        assert!(serde_json::from_value::<BakaAppearance>(invalid).is_err());
    }
}
