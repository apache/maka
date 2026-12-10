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
}
impl Default for DecisionPolicy {
    fn default() -> Self {
        Self {
            recommend_tools: true,
            recommend_skills: true,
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

pub const DEFAULT_COLD_ARCHIVE_AFTER_DAYS: u32 = 14;
pub const DEFAULT_PRUNE_STALE_TRACES_AFTER_DAYS: u32 = 90;
pub const DEFAULT_PRUNE_MIN_BLOB_BYTES: u64 = 4096;
pub const MAX_STORAGE_LIFECYCLE_DAYS: u32 = 3650;
pub const MIN_PRUNE_BLOB_BYTES: u64 = 256;
pub const MAX_PRUNE_BLOB_BYTES: u64 = 100 * 1024 * 1024;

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
    #[serde(default = "default_prune_min_blob_bytes")]
    pub prune_min_blob_bytes: u64,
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

fn default_prune_min_blob_bytes() -> u64 {
    DEFAULT_PRUNE_MIN_BLOB_BYTES
}

impl Default for StorageLifecyclePolicy {
    fn default() -> Self {
        Self {
            cold_archive_after_days: Some(DEFAULT_COLD_ARCHIVE_AFTER_DAYS),
            archive_explicitly_archived: true,
            prune_stale_traces_after_days: Some(DEFAULT_PRUNE_STALE_TRACES_AFTER_DAYS),
            prune_min_blob_bytes: DEFAULT_PRUNE_MIN_BLOB_BYTES,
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
        if !(MIN_PRUNE_BLOB_BYTES..=MAX_PRUNE_BLOB_BYTES).contains(&self.prune_min_blob_bytes) {
            return Err(format!(
                "storageLifecycle.pruneMinBlobBytes must be within {MIN_PRUNE_BLOB_BYTES}..={MAX_PRUNE_BLOB_BYTES}"
            ));
        }
        Ok(())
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
