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

use maka_agent_facts::configuration::ModelSelection;
use maka_agent_facts::configuration::SetDefaultConnectionTargetInput;
use maka_agent_facts::configuration::{
    CatalogModelReference, CatalogMutationResult, ConnectionVersionBasis,
};
use maka_plugin_core::contract::{Contract, Interface, Method, MethodMode, Transport};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Serialize, JsonSchema)]
pub struct DictationConnection {
    pub basis: ConnectionVersionBasis,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsDictationChoice")]
pub struct DictationChoice {
    pub name: String,
    pub provider_name: String,
    pub basis: ConnectionVersionBasis,
    pub supported_protocols: Vec<maka_agent_facts::configuration::policy::DictationProtocol>,
    pub default_protocol: maka_agent_facts::configuration::policy::DictationProtocol,
    pub default_model: Option<String>,
    pub audio_destination: maka_agent_facts::configuration::policy::DictationAudioDestination,
    pub endpoint_host: Option<String>,
    pub has_credential: bool,
    pub api_key_required: bool,
    pub ready: bool,
    pub blocked_reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsDictationResolved")]
pub struct DictationResolved {
    pub connection_id: String,
    pub name: Option<String>,
    pub provider_name: Option<String>,
    pub basis: Option<ConnectionVersionBasis>,
    pub protocol: maka_agent_facts::configuration::policy::DictationProtocol,
    pub model: Option<String>,
    pub audio_destination:
        Option<maka_agent_facts::configuration::policy::DictationAudioDestination>,
    pub endpoint_host: Option<String>,
    pub ready: bool,
    pub blocked_reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsDictationLocalNativeStatus")]
pub struct DictationLocalNativeStatus {
    pub model_id: String,
    pub ready: bool,
    pub assets_ready: bool,
    pub ort_ready: bool,
    pub blocked_reason: Option<String>,
    pub detail: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsDictationPolishTargetSummary")]
pub struct DictationPolishTargetSummary {
    pub connection_id: String,
    pub connection_name: String,
    pub provider_name: String,
    pub model_id: String,
    pub is_loopback: bool,
    #[serde(default)]
    pub is_builtin_local: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint_host: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsDictationStatus")]
pub struct DictationStatus {
    pub revision: u64,
    pub policy: maka_agent_facts::configuration::policy::DictationPolicy,
    pub choices: Vec<DictationChoice>,
    pub resolved: Option<DictationResolved>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_native: Option<DictationLocalNativeStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub polish_target: Option<DictationPolishTargetSummary>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DictationInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection: Option<ConnectionVersionBasis>,
    #[serde(default)]
    pub local_native: bool,
    #[schemars(length(max = 34952536))]
    pub audio: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<maka_agent_facts::configuration::policy::DictationProtocol>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
}

#[derive(Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsVoiceAssetsStatusInput")]
pub struct VoiceAssetsStatusInput {
    #[serde(default)]
    pub verify: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "SettingsVoiceRuntimeSourceKind")]
pub enum VoiceRuntimeSourceKind {
    Asset,
    EnvOverride,
    Missing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "SettingsVoiceRuntimeState")]
pub enum VoiceRuntimeState {
    Missing,
    Configured,
    Loaded,
    Invalid,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsVoiceRuntimeStatus")]
pub struct VoiceRuntimeStatus {
    pub state: VoiceRuntimeState,
    pub ready: bool,
    pub loaded: bool,
    pub source: VoiceRuntimeSourceKind,
    pub managed_asset_id: Option<String>,
    pub detail: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "SettingsVoiceAssetInstallState")]
pub enum VoiceAssetInstallState {
    NotInstalled,
    Downloading,
    Installed,
    Corrupted,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsVoiceAssetItemSummary")]
pub struct VoiceAssetItemSummary {
    pub id: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modality: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<String>,
    pub display_name: String,
    pub version: String,
    pub license: String,
    pub expected_bytes: u64,
    pub installed_bytes: u64,
    pub downloaded_bytes: u64,
    pub state: VoiceAssetInstallState,
    pub verified: bool,
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "SettingsQwen3Acceleration")]
pub enum Qwen3AccelerationKind {
    Metal,
    Cpu,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsVoiceAssetsStatus")]
pub struct VoiceAssetsStatus {
    pub assets_dir: Option<String>,
    pub total_disk_bytes: u64,
    pub installed_bytes: u64,
    pub staging_bytes: u64,
    pub ort_runtime: VoiceRuntimeStatus,
    pub local_asr: DictationLocalNativeStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qwen3_acceleration: Option<Qwen3AccelerationKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_llm_acceleration: Option<Qwen3AccelerationKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub builtin_local_connection_id: Option<String>,
    pub assets: Vec<VoiceAssetItemSummary>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsVoiceAssetActionInput")]
pub struct VoiceAssetActionInput {
    pub asset_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsVoiceAssetActionResult")]
pub struct VoiceAssetActionResult {
    pub asset_id: String,
    pub status: String,
    pub freed_bytes: u64,
    pub message: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsCatalogModelsRead")]
pub struct CatalogModelsRead {
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    #[schemars(with = "CatalogModelReference")]
    pub after: Option<CatalogModelReference>,
}
#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsCatalogModel")]
pub struct CatalogModel {
    pub reference: CatalogModelReference,
    pub label: String,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<u64>")]
    pub context_window: Option<u64>,
}
#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsCatalogModelsPage")]
pub struct CatalogModelsPage {
    #[schemars(length(max = 16))]
    pub models: Vec<CatalogModel>,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<CatalogModelReference>")]
    pub after: Option<CatalogModelReference>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "SettingsModelsRead")]
pub enum ModelsRead {
    Start {
        #[serde(default)]
        query: String,
        #[serde(default, rename = "connectionId")]
        connection_id: Option<String>,
    },
    Continue {
        #[schemars(range(max = 9_007_199_254_740_991u64))]
        revision: u64,
        cursor: ModelCursor,
    },
}
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsModelCursor")]
pub struct ModelCursor {
    pub query: String,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<String>")]
    pub connection_id: Option<String>,
    pub connection: usize,
    pub model: usize,
}
#[derive(Serialize, JsonSchema, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsModelChoice")]
pub struct ModelChoice {
    /// Provider preset behind this connection, independent of its editable display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<ModelToolPreferences>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<ModelLimitSettings>,
    pub selection: ModelSelection,
    pub connection_name: String,
    pub label: String,
    #[schemars(length(max = 8))]
    pub thinking_levels: Vec<maka_agent_facts::execution::ThinkingLevel>,
    #[schemars(
        with = "maka_plugin_core::wire_schema::RequiredNullable<maka_agent_facts::execution::ThinkingLevel>"
    )]
    pub default_thinking_level: Option<maka_agent_facts::execution::ThinkingLevel>,
}
#[derive(Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsModelToolPreferences")]
pub struct ModelToolPreferences {
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<bool>")]
    pub code_mode: Option<bool>,
    #[schemars(
        with = "maka_plugin_core::wire_schema::RequiredNullable<maka_agent_facts::execution::CodeLanguage>"
    )]
    pub code_mode_language: Option<maka_agent_facts::execution::CodeLanguage>,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<bool>")]
    pub apply_patch: Option<bool>,
}
#[derive(Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsModelLimits")]
pub struct ModelLimits {
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<u64>")]
    pub context_window: Option<u64>,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<u64>")]
    pub input_limit: Option<u64>,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<u64>")]
    pub max_output_tokens: Option<u64>,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<u64>")]
    pub compaction_threshold: Option<u64>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsModelLimitSettings")]
pub struct ModelLimitSettings {
    pub overrides: ModelLimits,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<u64>")]
    pub context_window: Option<u64>,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<u64>")]
    pub input_limit: Option<u64>,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<u64>")]
    pub max_output_tokens: Option<u64>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsUpdateModelSettings")]
pub struct UpdateModelSettings {
    pub expected: ConnectionVersionBasis,
    pub model_id: String,
    pub tools: ModelToolPreferences,
    pub limits: ModelLimits,
}
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsResolveModel")]
pub struct ResolveModel {
    pub connection_id: String,
    pub model_id: String,
    #[serde(default)]
    #[schemars(with = "maka_agent_facts::configuration::ModelOverride")]
    pub overrides: Option<maka_agent_facts::configuration::ModelOverride>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsModelDefaults")]
pub struct ModelDefaults {
    pub catalog_matched: bool,
    pub label: String,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<u64>")]
    pub context_window: Option<u64>,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<u64>")]
    pub input_limit: Option<u64>,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<u64>")]
    pub max_output_tokens: Option<u64>,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<u64>")]
    pub compaction_threshold: Option<u64>,
    pub code_mode: bool,
    pub code_mode_language: maka_agent_facts::execution::CodeLanguage,
    pub apply_patch: bool,
    #[schemars(length(max = 8))]
    pub thinking_levels: Vec<maka_agent_facts::execution::ThinkingLevel>,
    #[schemars(
        with = "maka_plugin_core::wire_schema::RequiredNullable<maka_agent_facts::execution::ThinkingLevel>"
    )]
    pub default_thinking_level: Option<maka_agent_facts::execution::ThinkingLevel>,
}
#[derive(Serialize, JsonSchema, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "SettingsDefaultModel")]
pub enum DefaultModel {
    None,
    Unavailable {
        target: maka_agent_facts::configuration::ConnectionTarget,
    },
    Ready {
        choice: Box<ModelChoice>,
        #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<ModelDefaults>")]
        defaults: Option<ModelDefaults>,
    },
}
#[derive(Serialize, JsonSchema, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "SettingsModelsPage")]
pub enum ModelsPage {
    Changed {
        revision: u64,
    },
    Ready {
        revision: u64,
        #[schemars(length(max = 16))]
        choices: Vec<ModelChoice>,
        #[serde(rename = "defaultModel")]
        default_model: Box<DefaultModel>,
        #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<ModelCursor>")]
        next: Option<ModelCursor>,
    },
}
#[derive(Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "SettingsConnectionsRead")]
pub enum ConnectionsRead {
    Start,
    Continue { revision: u64, offset: usize },
}
#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsConnectionSummary")]
pub struct ConnectionSummary {
    /// Editing controls implemented by this Settings service for the provider.
    pub editable: bool,
    pub basis: maka_agent_facts::configuration::ConnectionVersionBasis,
    pub slug: String,
    pub name: String,
    pub provider: maka_agent_facts::provider::Identity,
    pub enabled: bool,
    pub enabled_model_count: usize,
    pub usage_limits: bool,
    pub discovery: bool,
}

#[derive(Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "SettingsConnectionUsageLimits")]
pub enum ConnectionUsageLimits {
    Ready {
        limits: Vec<maka_agent_ports::provider::UsageLimit>,
    },
    Unsupported,
    Superseded,
    AuthenticationRequired,
    UsageCredentialRequired,
    Unavailable,
}
#[derive(Serialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "SettingsConnectionsPage")]
pub enum ConnectionsPage {
    Changed {
        revision: u64,
    },
    Ready {
        revision: u64,
        #[schemars(
            with = "maka_plugin_core::wire_schema::RequiredNullable<maka_agent_facts::configuration::ConnectionTarget>"
        )]
        default_target: Option<maka_agent_facts::configuration::ConnectionTarget>,
        #[schemars(length(max = 16))]
        connections: Vec<ConnectionSummary>,
        #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<usize>")]
        next: Option<usize>,
    },
}
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsConnectionRead")]
pub struct ConnectionRead {
    pub connection_id: String,
    #[serde(default)]
    pub revision: Option<u64>,
    /// Opt in to the complete editing projection; credential reads stay narrow.
    #[serde(default)]
    pub include_editing_facts: bool,
}
#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsConnectionEditingFacts")]
pub struct ConnectionEditingFacts {
    pub discovered_model_ids: Vec<String>,
    pub enabled_model_ids: Vec<String>,
    #[schemars(
        with = "maka_plugin_core::wire_schema::RequiredNullable<BTreeMap<String, maka_agent_facts::configuration::ModelOverride>>"
    )]
    pub model_overrides: Option<BTreeMap<String, maka_agent_facts::configuration::ModelOverride>>,
    #[schemars(
        with = "maka_plugin_core::wire_schema::RequiredNullable<BTreeMap<String, serde_json::Value>>"
    )]
    pub request_body_overlay: Option<serde_json::Value>,
}
#[derive(Serialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "SettingsConnectionDetail")]
pub enum ConnectionDetail {
    Stale {
        #[schemars(
            with = "maka_plugin_core::wire_schema::RequiredNullable<maka_agent_facts::configuration::ConnectionVersionBasis>"
        )]
        actual: Option<maka_agent_facts::configuration::ConnectionVersionBasis>,
    },
    Ready {
        target: Box<maka_agent_facts::configuration::ConnectionCredentialTarget>,
        name: String,
        enabled: bool,
        enabled_model_count: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[schemars(with = "ConnectionEditingFacts")]
        editing: Option<ConnectionEditingFacts>,
    },
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "SettingsProvidersRead")]
pub struct ProvidersRead {
    pub offset: usize,
}
#[derive(Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "SettingsProvider")]
pub struct Provider {
    pub identity: maka_agent_facts::provider::Identity,
    pub descriptor: maka_agent_ports::provider::Descriptor,
}
#[derive(Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "SettingsProviderAuthenticationSummary")]
pub struct ProviderAuthenticationSummary {
    pub label: String,
    pub interactive: bool,
}
#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsProviderSummary")]
pub struct ProviderSummary {
    pub custom_endpoint: bool,
    pub identity: maka_agent_facts::provider::Identity,
    pub label: String,
    pub authentication: Vec<ProviderAuthenticationSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub realtime: Vec<maka_agent_facts::duplex::RealtimeProtocol>,
}
#[derive(Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "SettingsProvidersPage")]
pub struct ProvidersPage {
    pub providers: Vec<ProviderSummary>,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<usize>")]
    pub next: Option<usize>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsSaveCredential")]
pub struct SaveCredential {
    pub expected: maka_agent_facts::configuration::ConnectionCredentialTarget,
    #[serde(deserialize_with = "Option::deserialize")]
    #[schemars(
        with = "maka_plugin_core::wire_schema::RequiredNullable<maka_agent_facts::configuration::CredentialVersionBasis>"
    )]
    pub expected_credential: Option<maka_agent_facts::configuration::CredentialVersionBasis>,
}
#[derive(Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "SettingsCredentialSaveResult")]
pub enum CredentialSaveResult {
    Saved {
        connection: maka_agent_facts::oauth::ConnectionIdentity,
    },
    Rejected {
        reason: CredentialRejection,
    },
}
#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "SettingsCredentialRejection")]
pub enum CredentialRejection {
    InvalidInput,
    InvalidSecret,
    SecretUnavailable,
    ProviderUnavailable,
    AuthenticationUnavailable,
    AttemptConflict,
    ConnectionChanged,
    CredentialChanged,
    SlugTaken,
    Authentication,
}
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsCredentialLogin")]
pub struct LoginCredential {
    pub expected: maka_agent_facts::configuration::ConnectionCredentialTarget,
    #[serde(deserialize_with = "Option::deserialize")]
    #[schemars(
        with = "maka_plugin_core::wire_schema::RequiredNullable<maka_agent_facts::configuration::CredentialVersionBasis>"
    )]
    pub expected_credential: Option<maka_agent_facts::configuration::CredentialVersionBasis>,
    pub method: String,
}
#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsLoginPrompt")]
pub struct LoginPrompt {
    pub url: String,
    pub user_code: String,
}
#[derive(Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "SettingsCredentialLoginResult")]
pub enum CredentialLoginResult {
    Saved {
        connection: maka_agent_facts::oauth::ConnectionIdentity,
    },
    Rejected {
        reason: CredentialRejection,
    },
    Failed {
        reason: LoginFailure,
        message: String,
    },
}
#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "SettingsLoginFailure")]
pub enum LoginFailure {
    Cancelled,
    Expired,
    Transport,
    Authentication,
}
fn schema<T: JsonSchema>(contract: schemars::generate::Contract) -> serde_json::Value {
    let settings =
        schemars::generate::SchemaSettings::default().with(|settings| settings.contract = contract);
    serde_json::to_value(settings.into_generator().into_root_schema_for::<T>())
        .expect("settings schema")
}
fn method<I: JsonSchema, O: JsonSchema>(mode: MethodMode) -> Method {
    Method {
        progress: None,
        mode,
        input: schema::<I>(schemars::generate::Contract::Deserialize).into(),
        output: schema::<O>(schemars::generate::Contract::Serialize).into(),
        resources: BTreeMap::new(),
    }
}
pub fn authentication_contract() -> Contract {
    Contract {
        name: "maka.settings.Authentication".into(),
        version: 1,
        transport: Transport::Remote,
        interface: Interface::Service {
            methods: BTreeMap::from([
                (
                    "provider".into(),
                    method::<maka_agent_facts::provider::Identity, Provider>(MethodMode::Query),
                ),
                (
                    "loginCredential".into(),
                    Method {
                        progress: Some(
                            schema::<LoginPrompt>(schemars::generate::Contract::Serialize).into(),
                        ),
                        ..method::<LoginCredential, CredentialLoginResult>(MethodMode::Mutation)
                    },
                ),
            ]),
        },
    }
}

pub fn contract() -> Contract {
    Contract {
        name: "maka.settings.Settings".into(),
        version: 1,
        transport: Transport::Remote,
        interface: Interface::Service {
            methods: BTreeMap::from([
                (
                    "channelQuery".into(),
                    method::<crate::channels::Read, crate::channels::Snapshot>(MethodMode::Query),
                ),
                (
                    "channelSave".into(),
                    Method {
                        resources: BTreeMap::from([(
                            "secret".into(),
                            maka_plugin_core::contract::ResourceType {
                                name: "maka.text.utf8".into(),
                                version: 1,
                            }
                            .optional(),
                        )]),
                        ..method::<maka_config::channels::Save, maka_config::channels::Updated>(
                            MethodMode::Mutation,
                        )
                    },
                ),
                (
                    "channelRemove".into(),
                    method::<maka_config::channels::Remove, maka_config::channels::Updated>(
                        MethodMode::Mutation,
                    ),
                ),
                (
                    "channelPair".into(),
                    method::<maka_config::channels::Pair, maka_config::channels::Updated>(
                        MethodMode::Mutation,
                    ),
                ),
                (
                    "channelBumpGeneration".into(),
                    method::<maka_config::channels::BumpGeneration, maka_config::channels::Updated>(
                        MethodMode::Mutation,
                    ),
                ),
                (
                    "network".into(),
                    method::<crate::network::Read, crate::network::Snapshot>(MethodMode::Query),
                ),
                (
                    "updateNetwork".into(),
                    Method {
                        resources: BTreeMap::from([(
                            "secret".into(),
                            maka_plugin_core::contract::ResourceType {
                                name: "maka.text.utf8".into(),
                                version: 1,
                            }
                            .optional(),
                        )]),
                        ..method::<crate::network::Update, crate::network::Updated>(
                            MethodMode::Mutation,
                        )
                    },
                ),
                (
                    "usage".into(),
                    method::<crate::usage::Read, crate::usage::Page>(MethodMode::Query),
                ),
                (
                    "usageSummary".into(),
                    method::<crate::usage::SummaryRead, crate::usage::Report>(MethodMode::Query),
                ),
                (
                    "prices".into(),
                    method::<maka_agent_facts::pricing::Query, maka_agent_facts::pricing::Page>(
                        MethodMode::Query,
                    ),
                ),
                (
                    "updatePrice".into(),
                    method::<maka_agent_facts::pricing::Update, crate::usage::PricingResult>(
                        MethodMode::Mutation,
                    ),
                ),
                (
                    "assistantPreferences".into(),
                    method::<crate::preferences::Read, crate::preferences::Preferences>(
                        MethodMode::Query,
                    ),
                ),
                (
                    "watchAssistantPreferences".into(),
                    method::<crate::preferences::Read, crate::preferences::Preferences>(
                        MethodMode::Subscription,
                    ),
                ),
                (
                    "updateAssistantPreferences".into(),
                    method::<crate::preferences::Update, crate::preferences::Updated>(
                        MethodMode::Mutation,
                    ),
                ),
                (
                    "connections".into(),
                    method::<ConnectionsRead, ConnectionsPage>(MethodMode::Query),
                ),
                (
                    "connection".into(),
                    method::<ConnectionRead, ConnectionDetail>(MethodMode::Query),
                ),
                (
                    "dictationConnections".into(),
                    method::<crate::preferences::Read, Vec<DictationConnection>>(MethodMode::Query),
                ),
                (
                    "dictationStatus".into(),
                    method::<crate::preferences::Read, DictationStatus>(MethodMode::Query),
                ),
                (
                    "transcribeDictation".into(),
                    method::<DictationInput, String>(MethodMode::Query),
                ),
                (
                    "voiceAssetsStatus".into(),
                    method::<VoiceAssetsStatusInput, VoiceAssetsStatus>(MethodMode::Query),
                ),
                (
                    "voiceAssetInstall".into(),
                    method::<VoiceAssetActionInput, VoiceAssetActionResult>(MethodMode::Mutation),
                ),
                (
                    "voiceAssetRemove".into(),
                    method::<VoiceAssetActionInput, VoiceAssetActionResult>(MethodMode::Mutation),
                ),
                (
                    "connectionUsageLimits".into(),
                    method::<ConnectionVersionBasis, ConnectionUsageLimits>(MethodMode::Query),
                ),
                (
                    "providers".into(),
                    method::<ProvidersRead, ProvidersPage>(MethodMode::Query),
                ),
                (
                    "create".into(),
                    method::<
                        maka_agent_facts::configuration::CreateCatalogConnectionInput,
                        CatalogMutationResult,
                    >(MethodMode::Mutation),
                ),
                (
                    "update".into(),
                    method::<
                        maka_agent_facts::configuration::UpdateCatalogConnectionInput,
                        CatalogMutationResult,
                    >(MethodMode::Mutation),
                ),
                (
                    "remove".into(),
                    method::<
                        maka_agent_facts::configuration::RemoveCatalogConnectionInput,
                        CatalogMutationResult,
                    >(MethodMode::Mutation),
                ),
                (
                    "credentialStatus".into(),
                    method::<
                        maka_agent_facts::configuration::CredentialVaultQueryInput,
                        maka_agent_facts::configuration::CredentialVaultQueryResult,
                    >(MethodMode::Query),
                ),
                (
                    "deleteCredential".into(),
                    method::<
                        maka_agent_facts::configuration::DeleteCredentialInput,
                        maka_agent_facts::configuration::CredentialMutationResult,
                    >(MethodMode::Mutation),
                ),
                (
                    "saveCredential".into(),
                    Method {
                        progress: None,
                        resources: BTreeMap::from([(
                            "secret".into(),
                            maka_plugin_core::contract::ResourceType {
                                name: "maka.text.utf8".into(),
                                version: 1,
                            }
                            .required(),
                        )]),
                        ..method::<SaveCredential, CredentialSaveResult>(MethodMode::Mutation)
                    },
                ),
                (
                    "saveUsageCredential".into(),
                    Method {
                        resources: BTreeMap::from([(
                            "secret".into(),
                            maka_plugin_core::contract::ResourceType {
                                name: "maka.text.utf8".into(),
                                version: 1,
                            }
                            .required(),
                        )]),
                        ..method::<
                            SaveCredential,
                            maka_agent_facts::configuration::CredentialMutationResult,
                        >(MethodMode::Mutation)
                    },
                ),
                (
                    "models".into(),
                    method::<ModelsRead, ModelsPage>(MethodMode::Query),
                ),
                (
                    "updateModelSettings".into(),
                    method::<UpdateModelSettings, CatalogMutationResult>(MethodMode::Mutation),
                ),
                (
                    "catalogModels".into(),
                    method::<CatalogModelsRead, CatalogModelsPage>(MethodMode::Query),
                ),
                (
                    "resolveModel".into(),
                    method::<ResolveModel, DefaultModel>(MethodMode::Query),
                ),
                (
                    "setDefault".into(),
                    method::<SetDefaultConnectionTargetInput, CatalogMutationResult>(
                        MethodMode::Mutation,
                    ),
                ),
                (
                    "storageOverview".into(),
                    method::<super::storage::OverviewRead, super::storage::StorageOverview>(
                        MethodMode::Query,
                    ),
                ),
                (
                    "storageSessions".into(),
                    method::<super::storage::SessionsRead, super::storage::SessionsPage>(
                        MethodMode::Query,
                    ),
                ),
                (
                    "storageArchivedSessions".into(),
                    method::<
                        super::storage::ArchivedSessionsRead,
                        super::storage::ArchivedSessionsOutput,
                    >(MethodMode::Query),
                ),
                (
                    "storageWorktrees".into(),
                    method::<super::storage::WorktreesRead, super::storage::WorktreesPage>(
                        MethodMode::Query,
                    ),
                ),
                (
                    "storageCheckpoints".into(),
                    method::<super::storage::CheckpointsRead, super::storage::CheckpointsPage>(
                        MethodMode::Query,
                    ),
                ),
                (
                    "storageCleanup".into(),
                    method::<super::storage::CleanupInput, super::storage::CleanupResult>(
                        MethodMode::Mutation,
                    ),
                ),
                (
                    "listModelShares".into(),
                    method::<
                        super::model_shares::ModelSharesRead,
                        super::model_shares::ModelSharesSnapshot,
                    >(MethodMode::Query),
                ),
                (
                    "watchModelShares".into(),
                    method::<
                        super::model_shares::ModelSharesRead,
                        super::model_shares::ModelSharesSnapshot,
                    >(MethodMode::Subscription),
                ),
                (
                    "previewModelShare".into(),
                    method::<
                        super::model_shares::PreviewModelShareInput,
                        super::model_shares::ModelSharePreview,
                    >(MethodMode::Query),
                ),
                (
                    "createModelShareInvite".into(),
                    Method {
                        progress: Some(
                            schemars::schema_for!(super::model_shares::ModelShareUriDelivery)
                                .into(),
                        ),
                        ..method::<
                            super::model_shares::CreateModelShareInput,
                            super::model_shares::ModelShareSummary,
                        >(MethodMode::Mutation)
                    },
                ),
                (
                    "reissueModelShareInvite".into(),
                    Method {
                        progress: Some(
                            schemars::schema_for!(super::model_shares::ModelShareUriDelivery)
                                .into(),
                        ),
                        ..method::<
                            super::model_shares::ReissueModelShareInput,
                            super::model_shares::ModelShareSummary,
                        >(MethodMode::Mutation)
                    },
                ),
                (
                    "updateModelShare".into(),
                    method::<
                        super::model_shares::UpdateModelShareInput,
                        super::model_shares::ModelShareSummary,
                    >(MethodMode::Mutation),
                ),
                (
                    "revokeModelShare".into(),
                    method::<
                        super::model_shares::RevokeModelShareInput,
                        super::model_shares::RevokeModelShareResult,
                    >(MethodMode::Mutation),
                ),
                (
                    "connectModelShare".into(),
                    Method {
                        progress: None,
                        resources: BTreeMap::from([(
                            "ticket".into(),
                            maka_plugin_core::contract::ResourceType {
                                name: "maka.text.utf8".into(),
                                version: 1,
                            }
                            .required(),
                        )]),
                        ..method::<
                            super::model_shares::ConnectModelShareInput,
                            super::model_shares::ModelShareSourceSummary,
                        >(MethodMode::Mutation)
                    },
                ),
                (
                    "removeModelShareSource".into(),
                    method::<
                        super::model_shares::RemoveModelShareSourceInput,
                        super::model_shares::RemoveModelShareSourceResult,
                    >(MethodMode::Mutation),
                ),
            ]),
        },
    }
}

#[derive(Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "SettingsSetupResult")]
pub enum SetupResult {
    Ready {
        connection: maka_agent_facts::configuration::ConnectionVersionBasis,
    },
    Empty,
    Failed,
    Superseded,
}
pub fn channel_runtime_contract() -> Contract {
    Contract {
        name: "maka.settings.ChannelRuntime".into(),
        version: 1,
        transport: Transport::Local,
        interface: Interface::Service {
            methods: BTreeMap::from([
                (
                    "channelWorkerAccounts".into(),
                    method::<
                        crate::channels::WorkerAccountsRead,
                        crate::channels::WorkerAccountsSnapshot,
                    >(MethodMode::Query),
                ),
                (
                    "channelCredentialRead".into(),
                    method::<
                        crate::channels::CredentialRead,
                        maka_config::channels::CredentialReadResult,
                    >(MethodMode::Query),
                ),
                (
                    "channelCredentialWrite".into(),
                    Method {
                        resources: BTreeMap::from([(
                            "secret".into(),
                            maka_plugin_core::contract::ResourceType {
                                name: "maka.text.utf8".into(),
                                version: 1,
                            }
                            .optional(),
                        )]),
                        ..method::<
                            crate::channels::CredentialWrite,
                            maka_config::channels::FenceResult,
                        >(MethodMode::Mutation)
                    },
                ),
                (
                    "channelStatusReport".into(),
                    method::<crate::channels::StatusReport, maka_config::channels::FenceResult>(
                        MethodMode::Mutation,
                    ),
                ),
                (
                    "channelInboundSubmit".into(),
                    method::<crate::channels::InboundSubmit, maka_config::channels::Admission>(
                        MethodMode::Mutation,
                    ),
                ),
                (
                    "channelOutboxPull".into(),
                    method::<crate::channels::OutboxPull, maka_config::channels::OutboxPullResult>(
                        MethodMode::Query,
                    ),
                ),
                (
                    "channelOutboxAck".into(),
                    method::<crate::channels::OutboxAck, maka_config::channels::OutboxAckResult>(
                        MethodMode::Mutation,
                    ),
                ),
                (
                    "channelFeedbackAck".into(),
                    method::<crate::channels::FeedbackAck, maka_config::channels::FenceResult>(
                        MethodMode::Mutation,
                    ),
                ),
                (
                    "channelMediaPut".into(),
                    method::<crate::channels::MediaPut, maka_config::channels::ChannelMediaPutResult>(
                        MethodMode::Query,
                    ),
                ),
                (
                    "channelMediaGet".into(),
                    method::<crate::channels::MediaGet, crate::channels::MediaGetResponse>(
                        MethodMode::Query,
                    ),
                ),
            ]),
        },
    }
}

pub fn setup_contract() -> Contract {
    Contract {
        name: "maka.settings.Setup".into(),
        version: 1,
        transport: Transport::Remote,
        interface: Interface::Service {
            methods: BTreeMap::from([(
                "discoverModels".into(),
                method::<maka_agent_facts::configuration::ConnectionCredentialTarget, SetupResult>(
                    MethodMode::Mutation,
                ),
            )]),
        },
    }
}
