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

use super::RowPosition;
use maka_agent_facts::context::{ModelPurpose, PreparedContextBreakdown};
use maka_agent_facts::durable::{ModelAttemptId, StepId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentHistoryRequestContextSection")]
pub enum HistoryRequestContextSection {
    Overview,
    Messages,
    Tools,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentHistoryRequestContextFidelity")]
pub enum HistoryRequestContextFidelity {
    Exact,
    Reconstructed,
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentHistoryRequestContextRead")]
pub struct HistoryRequestContextRead {
    #[schemars(length(min = 1))]
    pub session_id: String,
    #[schemars(range(min = 1, max = 9_007_199_254_740_991u64))]
    pub through: u64,
    /// Any original row in the Run being inspected.
    pub position: RowPosition,
    pub attempt_id: ModelAttemptId,
    pub section: HistoryRequestContextSection,
    #[serde(default)]
    pub cursor: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "section",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
#[schemars(rename = "AgentHistoryRequestContext")]
pub enum HistoryRequestContext {
    Overview {
        fidelity: HistoryRequestContextFidelity,
        step_id: StepId,
        attempt_id: ModelAttemptId,
        purpose: ModelPurpose,
        parameters: Box<HistoryRequestContextParameters>,
        breakdown: Box<PreparedContextBreakdown>,
        #[schemars(range(max = 9_007_199_254_740_991u64))]
        estimated_input_tokens: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[schemars(range(max = 9_007_199_254_740_991u64))]
        context_window: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[schemars(range(max = 9_007_199_254_740_991u64))]
        input_limit: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[schemars(range(max = 9_007_199_254_740_991u64))]
        declared_window: Option<u64>,
        #[schemars(range(max = 9_007_199_254_740_991u64))]
        message_count: u64,
        #[schemars(range(max = 9_007_199_254_740_991u64))]
        tool_count: u64,
        #[schemars(range(max = 9_007_199_254_740_991u64))]
        system_estimated_tokens: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        system_prompt: Option<Box<HistoryRequestSystemPrompt>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        compaction: Option<Box<HistoryRequestCompactionInfo>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        usage: Option<Box<maka_agent_facts::model::ModelUsage>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        outcome: Option<maka_agent_facts::accounting::Outcome>,
    },
    Messages {
        fidelity: HistoryRequestContextFidelity,
        #[schemars(range(max = 9_007_199_254_740_991u64))]
        total_count: u64,
        messages: Vec<HistoryRequestContextMessage>,
        #[serde(skip_serializing_if = "Option::is_none")]
        next_cursor: Option<String>,
    },
    Tools {
        fidelity: HistoryRequestContextFidelity,
        #[schemars(range(max = 9_007_199_254_740_991u64))]
        total_count: u64,
        tool_catalog_digest: String,
        tools: Vec<HistoryRequestContextTool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        next_cursor: Option<String>,
    },
}

/// Sanitized model request parameters for display only. Never exposes
/// provider credentials, HTTP headers, endpoint URLs, or raw body_overlay.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "AgentHistoryRequestContextParameters")]
pub struct HistoryRequestContextParameters {
    pub model_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    pub connection_slug: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<maka_agent_facts::execution::ThinkingLevel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_choice: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub max_output_tokens: Option<u64>,
    pub protocol: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wire_format: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_compression: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "AgentHistoryRequestSystemPrompt")]
pub struct HistoryRequestSystemPrompt {
    pub rendered: String,
    pub blocks: Vec<HistoryRequestSystemBlock>,
    pub sources: Vec<HistoryRequestSourceRevision>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentHistoryRequestSystemBlockKind")]
pub enum HistoryRequestSystemBlockKind {
    BaseInstructions,
    GlobalInstructions,
    WorkspaceInstructions,
    Skills,
    Role,
    SessionInstructions,
    AvailableRoles,
    DynamicContext,
    Other,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "AgentHistoryRequestSystemBlock")]
pub struct HistoryRequestSystemBlock {
    pub kind: HistoryRequestSystemBlockKind,
    pub label: String,
    pub text: String,
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub bytes: u64,
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub estimated_tokens: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "AgentHistoryRequestSourceRevision")]
pub struct HistoryRequestSourceRevision {
    pub kind: String,
    pub name: String,
    pub package_id: String,
    pub entry_id: String,
    pub revision: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "AgentHistoryRequestCompactionInfo")]
pub struct HistoryRequestCompactionInfo {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_checkpoint_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compaction_recovery_of: Option<ModelAttemptId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary_repair_of: Option<ModelAttemptId>,
    pub is_compaction_request: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "AgentHistoryRequestContextTool")]
pub struct HistoryRequestContextTool {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contract_digest: Option<String>,
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub estimated_tokens: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentHistoryRequestContextRole")]
pub enum HistoryRequestContextRole {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "AgentHistoryRequestContextMessage")]
pub struct HistoryRequestContextMessage {
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub index: u64,
    pub role: HistoryRequestContextRole,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_pinned_memory: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_native_checkpoint: bool,
    pub parts: Vec<HistoryRequestContextPart>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "AgentHistoryRequestOpaqueMetadata")]
pub struct HistoryRequestOpaqueMetadata {
    pub opaque_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    pub digest: String,
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub bytes: u64,
    pub replayable: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
#[schemars(rename = "AgentHistoryRequestMediaRef")]
pub enum HistoryRequestMediaRef {
    Content {
        digest: String,
        #[schemars(range(max = 9_007_199_254_740_991u64))]
        bytes: u64,
    },
    Attachment {
        id: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "AgentHistoryRequestMediaDescriptor")]
pub struct HistoryRequestMediaDescriptor {
    pub media_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    pub handling: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_ref: Option<HistoryRequestMediaRef>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
#[schemars(rename = "AgentHistoryRequestContextToolOutputPart")]
pub enum HistoryRequestContextToolOutputPart {
    Text {
        text: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        truncated: bool,
        #[schemars(range(max = 9_007_199_254_740_991u64))]
        total_bytes: u64,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        is_json: bool,
    },
    Media {
        media: HistoryRequestMediaDescriptor,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
#[schemars(rename = "AgentHistoryRequestContextPart")]
pub enum HistoryRequestContextPart {
    Text {
        text: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        truncated: bool,
        #[schemars(range(max = 9_007_199_254_740_991u64))]
        total_bytes: u64,
    },
    Reasoning {
        #[serde(skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        truncated: bool,
        #[schemars(range(max = 9_007_199_254_740_991u64))]
        total_bytes: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        opaque: Option<HistoryRequestOpaqueMetadata>,
    },
    OpaqueCompaction {
        metadata: HistoryRequestOpaqueMetadata,
    },
    Media {
        media: HistoryRequestMediaDescriptor,
    },
    ToolCall {
        tool_call_id: String,
        tool_name: String,
        input: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        input_is_json: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        input_truncated: bool,
        #[schemars(range(max = 9_007_199_254_740_991u64))]
        input_total_bytes: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        provider_executed: Option<bool>,
    },
    ToolResult {
        tool_call_id: String,
        tool_name: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        is_error: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        is_notification: bool,
        parts: Vec<HistoryRequestContextToolOutputPart>,
    },
}
