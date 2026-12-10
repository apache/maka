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

use maka_agent_facts::configuration::quick_tools::{
    QuickToolCommandInfo, QuickToolsPlatform, QuickToolsPreferenceChange, QuickToolsPreferences,
    QuickToolsPreferencesPatch, QuickToolsSettingsAnswer,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Opens a desktop-client lifetime subscription that registers the client's in-memory
/// QuickTools snapshot and receives direct apply commands when permitted.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentQuickToolsConnect")]
pub struct QuickToolsConnect {
    #[schemars(length(min = 1))]
    pub client_id: String,
    pub platform: QuickToolsPlatform,
    pub revision: u64,
    pub settings: QuickToolsPreferences,
    #[serde(default)]
    pub commands: Vec<QuickToolCommandInfo>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentQuickToolsClientEvent")]
pub enum QuickToolsClientEvent {
    Connected {
        client_id: String,
        revision: u64,
    },
    Apply {
        request_id: String,
        expected_revision: u64,
        expected_before: QuickToolsPreferences,
        patch: QuickToolsPreferencesPatch,
        changes: Vec<QuickToolsPreferenceChange>,
    },
}

/// Refreshes the in-memory QuickTools snapshot for an already connected desktop client.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentQuickToolsSync")]
pub struct QuickToolsSync {
    #[schemars(length(min = 1))]
    pub client_id: String,
    pub platform: QuickToolsPlatform,
    pub revision: u64,
    pub settings: QuickToolsPreferences,
    #[serde(default)]
    pub commands: Vec<QuickToolCommandInfo>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentQuickToolsSyncResult")]
pub struct QuickToolsSyncResult {
    pub accepted: bool,
    pub revision: u64,
}

/// Reports the local CAS + shortcut registration result for a direct apply event.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentQuickToolsApplyReply")]
pub struct QuickToolsApplyReply {
    #[schemars(length(min = 1))]
    pub client_id: String,
    #[schemars(length(min = 1))]
    pub request_id: String,
    pub result: QuickToolsSettingsAnswer,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentQuickToolsApplyAck")]
pub struct QuickToolsApplyAck {
    pub accepted: bool,
}
