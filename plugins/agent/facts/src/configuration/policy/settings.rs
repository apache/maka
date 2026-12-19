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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MemoryPolicy {
    pub enabled: bool,
    pub agent_read_enabled: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "DecisionPolicy")]
pub struct DecisionPolicy {
    pub recommend_tools: bool,
    pub recommend_skills: bool,
    pub computer_risk: bool,
}
impl Default for DecisionPolicy {
    fn default() -> Self {
        Self {
            recommend_tools: true,
            recommend_skills: true,
            computer_risk: false,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "DictationProtocol")]
pub enum DictationProtocol {
    DeepseekToolsAsr,
    OpenaiAudioTranscriptions,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "DictationBackendKind")]
pub enum DictationBackendKind {
    Connection,
    System,
    ManagedRuntime,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "DictationExecutionSite")]
pub enum DictationExecutionSite {
    CaptureDevice,
    SettingsHost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "DictationAudioDestination")]
pub enum DictationAudioDestination {
    DeviceOnly,
    SystemManaged,
    HostLoopback,
    RemoteEndpoint,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "DictationRecognitionMode")]
pub enum DictationRecognitionMode {
    Batch,
    Live,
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
}

fn is_false(value: &bool) -> bool {
    !*value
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
