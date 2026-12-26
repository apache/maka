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

//! Root control policy. Storing a setting does not grant execution capability.
mod codec;
pub mod network_test;
pub mod network_update;
mod predictions;
mod preferences;
mod settings;
use crate::execution::SandboxMode;
use crate::language::LanguagePreference;
pub use codec::{
    decode_canonical_snapshot, normalize_dictation_optional_value, normalize_mutation,
};
pub use predictions::{MessagePredictionSettings, default_prediction_prompt};
pub use preferences::*;
use serde::{Deserialize, Serialize};
pub use settings::*;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChatDefaults {
    pub sandbox_mode: SandboxMode,
}

impl Default for ChatDefaults {
    fn default() -> Self {
        Self {
            sandbox_mode: SandboxMode::WorkspaceWrite,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimePolicy {
    pub predictions: MessagePredictionSettings,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction_prompt: Option<String>,
    pub network_proxy: NetworkProxy,
    pub personalization: Personalization,
    pub memory: MemoryPolicy,
    pub workspace_instructions: EnabledPolicy,
    pub chat_defaults: ChatDefaults,
    pub shell: ShellPolicy,
    pub external_agents: ExternalAgents,
    pub decisions: DecisionPolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<LanguagePreference>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prompt_templates: Vec<PromptTemplate>,
    #[serde(default, skip_serializing_if = "ImageGenerationPolicy::is_auto")]
    pub image_generation: ImageGenerationPolicy,
    #[serde(default, skip_serializing_if = "StorageLifecyclePolicy::is_default")]
    pub storage_lifecycle: StorageLifecyclePolicy,
    #[serde(default, skip_serializing_if = "RemoteModelSharingPolicy::is_default")]
    pub remote_model_sharing: RemoteModelSharingPolicy,
    #[serde(default, skip_serializing_if = "DictationPolicy::is_default")]
    pub dictation: DictationPolicy,
    #[serde(default, skip_serializing_if = "BotChoiceAutoExpire::is_default")]
    pub bot_choice_auto_expire: BotChoiceAutoExpire,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalAgents {
    pub antigravity: ExternalAgent,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalAgent {
    pub executable: String,
}

impl Default for RuntimePolicy {
    fn default() -> Self {
        Self {
            predictions: MessagePredictionSettings::default(),
            network_proxy: NetworkProxy {
                enabled: false,
                protocol: ProxyProtocol::Http,
                host: "127.0.0.1".into(),
                port: 7890,
                auth_enabled: false,
                username: String::new(),
                bypass_list: ["metaso.cn", "baidu.com"].map(String::from).to_vec(),
                auto_bypass_domains: [
                    "localhost",
                    "127.0.0.1",
                    "::1",
                    "192.168.*",
                    "10.*",
                    "*.local",
                ]
                .map(String::from)
                .to_vec(),
            },
            compaction_prompt: None,
            language: None,
            personalization: Personalization::default(),
            memory: MemoryPolicy {
                enabled: false,
                agent_read_enabled: false,
            },
            workspace_instructions: EnabledPolicy { enabled: true },
            chat_defaults: ChatDefaults::default(),
            shell: ShellPolicy {
                preference: ShellPreference::Auto,
                executable: String::new(),
                titles: true,
            },
            external_agents: ExternalAgents::default(),
            decisions: DecisionPolicy::default(),
            prompt_templates: Vec::new(),
            image_generation: ImageGenerationPolicy::Auto,
            storage_lifecycle: StorageLifecyclePolicy::default(),
            remote_model_sharing: RemoteModelSharingPolicy::default(),
            dictation: DictationPolicy::default(),
            bot_choice_auto_expire: BotChoiceAutoExpire::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimePolicySnapshot {
    pub revision: u64,
    pub policy: RuntimePolicy,
}
impl RuntimePolicySnapshot {
    pub fn validate(&self) -> Result<(), String> {
        decode_canonical_snapshot(serde_json::to_value(self).map_err(|e| e.to_string())?)
            .map(|_| ())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RuntimePolicyMutation {
    SetNetworkProxy { value: NetworkProxy },
    SetPersonalization { value: Personalization },
    SetMemory { value: MemoryPolicy },
    SetWorkspaceInstructions { value: EnabledPolicy },
    SetChatDefaults { value: ChatDefaults },
    SetShell { value: ShellPolicy },
    SetExternalAgents { value: ExternalAgents },
    SetDecisions { value: DecisionPolicy },
    SetPromptTemplates { value: Vec<PromptTemplate> },
    SetImageGeneration { value: ImageGenerationPolicy },
    SetStorageLifecycle { value: StorageLifecyclePolicy },
    SetRemoteModelSharing { value: RemoteModelSharingPolicy },
    SetDictation { value: DictationPolicy },
    SetBotChoiceAutoExpire { value: BotChoiceAutoExpire },
    PatchAgentSettings { value: AgentSettingsPatch },
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimePolicyMutationInput {
    pub expected_revision: u64,
    pub operation: RuntimePolicyMutation,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum RuntimePolicyMutationResult {
    Committed {
        revision: u64,
    },
    RevisionConflict {
        expected_revision: u64,
        actual_revision: u64,
    },
}
