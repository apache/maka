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

use maka_agent_api::contract::ModelChoice;
use maka_agent_facts::{
    configuration::{
        ImageInput, InputModalities, MediaTransportCapabilities, ModelCapabilities, ModelInfo,
        ModelOverride,
    },
    context::{ModelOperation, ModelRequestContext},
    execution::{CodeLanguage, EditingTools, ThinkingLevel},
    executor::{Output as ExecutorOutput, TurnUsage as ExecutorTurnUsage},
    language::Language,
    model::{
        ModelEvent,
        error::ModelError,
        prompt::Message,
        request::{ProviderKind, RequestCompression, ToolChoiceMode},
    },
    provider::Identity as ProviderIdentity,
    tools::{ProviderToolProtocol, ToolDefinition},
};
use maka_agent_ports::executor::Outcome as ExecutorOutcome;
use maka_model::image_generation::{AspectRatio, ImageBackground, ImageQuality};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

/// Public preparation facts resolved by the provider Host without exposing Vault secrets or URLs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemotePreparedModel {
    pub connection_id: String,
    pub connection_slug: String,
    pub model: String,
    pub service_tier: Option<String>,
    pub provider_id: String,
    pub provider: ProviderIdentity,
    pub adapter: String,
    pub protocol: ProviderKind,
    pub capabilities: ModelCapabilities,
    pub input_modalities: InputModalities,
    pub media_transport: MediaTransportCapabilities,
    pub image_input: Option<ImageInput>,
    pub provider_tools: Option<ProviderToolProtocol>,
    pub request_compression: RequestCompression,
    pub options: Value,
    pub context: Option<ModelRequestContext>,
    pub main_output_limit: Option<u64>,
    pub input_limit: Option<u64>,
    pub thinking_level: Option<ThinkingLevel>,
    pub editing_tools: Option<EditingTools>,
    pub code_language: CodeLanguage,
    pub public_model: Option<ModelInfo>,
    pub model_override: Option<ModelOverride>,
    /// Stable route digest computed on the provider Host from (adapter, protocol, base_url).
    pub route_fingerprint: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ephemeral_effort: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub thinking_levels: Vec<ThinkingLevel>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", content = "payload", rename_all = "snake_case")]
pub(crate) enum ModelClientFrame {
    WatchCatalog,
    PrepareModel {
        connection_id: String,
        model_id: String,
        service_tier: Option<String>,
        thinking_level: Option<ThinkingLevel>,
        session_id: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        supports_openai_compatible_responses: bool,
    },
    StreamStart {
        connection_id: String,
        model_id: String,
        service_tier: Option<String>,
        expected_route_fingerprint: Option<String>,
        conversation_id: Option<Uuid>,
        operation: ModelOperation,
        language: Language,
        messages: Vec<Message>,
        media_count: u32,
        tools: Vec<ToolDefinition>,
        tool_choice: ToolChoiceMode,
        provider_options: Value,
        max_output_tokens: Option<u64>,
    },
    Cancel,
    GenerateImage {
        connection_id: String,
        model_id: String,
        prompt: String,
        reference_mimes: Vec<String>,
        has_mask: bool,
        mask_mime: Option<String>,
        aspect_ratio: Option<AspectRatio>,
        quality: Option<ImageQuality>,
        background: Option<ImageBackground>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Discovery {
    Refreshing,
    Ready,
    Failed,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", content = "payload", rename_all = "snake_case")]
pub(crate) enum ModelServerFrame {
    Catalog {
        native: Vec<ModelChoice>,
        external: Vec<ModelChoice>,
        discovery: Discovery,
    },
    CatalogRetired,
    CatalogReplaced,
    PreparedModel(Result<Box<RemotePreparedModel>, String>),
    Event(Box<ModelEvent>),
    Done,
    Error(ModelError),
    GeneratedImages(Result<RemoteGeneratedImageResponse, String>),
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteGeneratedImageResponse {
    pub model: String,
    pub display_name: String,
    pub connection_name: String,
    pub text: Option<String>,
    pub images: Vec<RemoteGeneratedImageMeta>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteGeneratedImageMeta {
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    pub revised_prompt: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteAttachmentManifest {
    pub name: String,
    pub mime_type: String,
    pub is_image: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", content = "payload", rename_all = "snake_case")]
pub(crate) enum ExternalClientFrame {
    Start {
        session_id: String,
        runtime: String,
        model: Option<String>,
        effort: Option<String>,
        message: String,
        instructions: Option<String>,
        workspace_path: String,
        tool_definitions: Vec<Value>,
        attachments: Vec<RemoteAttachmentManifest>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        history_delivery: Option<crate::executor::external::HistoryDelivery>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        supports_turn_usage_timing: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        supports_acp_protocol: bool,
    },
    Steer {
        message: String,
        attachments: Vec<RemoteAttachmentManifest>,
    },
    ToolResult {
        call_id: Uuid,
        value: Value,
        fatal_error: Option<String>,
    },
    FinishTurn,
    Cancel,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", content = "payload", rename_all = "snake_case")]
pub(crate) enum ExternalServerFrame {
    Output(ExecutorOutput),
    TurnUsage {
        usage: ExecutorTurnUsage,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model_time_ms: Option<u64>,
    },
    ToolCall {
        call_id: Uuid,
        name: String,
        arguments: Value,
    },
    ToolCancel {
        call_id: Uuid,
    },
    AcpProtocol {
        version: u8,
    },
    Completed(ExecutorOutcome),
    Failed {
        message: String,
        cancelled: bool,
    },
}
