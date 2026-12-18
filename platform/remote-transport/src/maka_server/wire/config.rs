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

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub const SHARED_CONFIG_BYTES: usize = 1024 * 1024;
pub(in crate::maka_server) const MAX_CONFIG_REVISION: u64 = 9_007_199_254_740_991;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PublishConfig {
    pub expected_revision: u64,
    pub config: SharedConfig,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigRevision {
    pub revision: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedConfigSnapshot {
    pub revision: u64,
    pub config: SharedConfig,
}

/// Absent preferences leave local values alone.
#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct SharedConfig {
    pub settings: SharedSettings,
    pub presets: Vec<SharedPreset>,
    pub skills: Vec<SharedSkill>,
    pub model_aliases: BTreeMap<String, SharedModelTarget>,
    pub connection_templates: Vec<SharedConnection>,
    /// Caller-encrypted data. The server and Host store it verbatim.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encrypted_credentials: Option<EncryptedCredentials>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct SharedSettings {
    pub language: Option<String>,
    pub predictions: Option<Value>,
    pub compaction_prompt: Option<String>,
    pub display_name: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SharedPreset {
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub instruction: String,
    pub model_alias: String,
    pub thinking_level: Option<String>,
    #[serde(default = "enabled")]
    pub enabled: bool,
}

fn enabled() -> bool {
    true
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SharedSkill {
    pub name: String,
    pub sha256: String,
    pub markdown: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SharedModelTarget {
    pub connection_slug: String,
    pub model_id: String,
    pub service_tier: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SharedConnection {
    pub slug: String,
    pub name: String,
    pub provider: SharedProvider,
    pub base_url: Option<String>,
    #[serde(default)]
    pub enabled_model_ids: Vec<String>,
    pub model_overrides: Option<BTreeMap<String, Value>>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SharedProvider {
    pub package_id: String,
    pub entry_id: String,
    pub scope: String,
    pub name: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EncryptedCredentials {
    pub format: String,
    pub ciphertext: String,
}
