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

use super::{SendDelivery, SessionCreateInput, SessionSendInput, WorkMember};
use maka_agent_facts::{
    durable::{ExecutionIdentity, RunId, Terminal},
    room::{PublishedEvidence, RoomAuthor},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkSnapshot {
    pub member: WorkMember,
    pub output_sequence: u64,
    pub run: Option<RunId>,
    pub terminal: Option<Terminal>,
    pub summary: Option<String>,
    pub interaction: Option<WorkInteraction>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum WorkInteraction {
    One(String),
    Parallel(Vec<String>),
}

impl WorkInteraction {
    pub fn requests(&self) -> &[String] {
        match self {
            Self::One(request) => std::slice::from_ref(request),
            Self::Parallel(requests) => requests,
        }
    }
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkUpdate {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub answers: Vec<WorkerAnswer>,
    pub manager_session_id: String,
    pub binding_id: uuid::Uuid,
    pub version: u64,
    pub snapshot: WorkSnapshot,
    pub user_preview: Option<maka_agent_facts::message::WorkUserProgress>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum WorkBinding {
    DeliverySupport,
    Bind,
    Unbind { binding_id: uuid::Uuid },
    MarkRead { binding_id: uuid::Uuid, run: RunId },
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkerDelivery {
    pub binding_id: uuid::Uuid,
    pub authorization: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkerAnswer {
    pub original_op_id: uuid::Uuid,
    pub run_id: RunId,
    pub outcome: WorkerOutcome,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkerOutcome {
    Deliver {
        text: String,
        row: maka_agent_facts::history::HistoryRowAddress,
        through: u64,
    },
    Review {
        terminal: Terminal,
    },
}

pub const ENDPOINT: &str = "agent";
pub const READ: &str = "readRootResource";
pub const LIST: &str = "listRootSessions";
pub const DELIVER: &str = "deliverRootOperation";
pub const MAX_HOPS: u8 = 6;

/// Metadata manifest for a binary attachment streamed alongside a cross-Root
/// Send or Wake call. Only this manifest (never raw bytes) is persisted in the
/// outbox and hashed into `request_digest`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CrossRootAttachment {
    /// Attachment stream key in the Host transport `Attachments` map.
    pub key: String,
    /// Source Session artifact ID on the originating Root (used when streaming on dispatch).
    pub source_artifact_id: String,
    pub name: String,
    pub mime_type: String,
    pub bytes: u64,
    pub digest: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeliveryRequest {
    pub request_digest: String,
    pub operation: Operation,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Operation {
    pub op_id: uuid::Uuid,
    pub source_root: String,
    pub target_root: String,
    pub hop_count: u8,
    pub action: Action,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Action {
    Create {
        input: Box<SessionCreateInput>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        manager_session_id: Option<String>,
    },
    WorkBinding {
        manager_session_id: String,
        worker_session_id: String,
        binding: WorkBinding,
    },
    WorkInteractionSupport,
    WorkUpdate {
        update: Box<WorkUpdate>,
    },
    Send {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        worker_delivery: Option<WorkerDelivery>,
        input: Box<SessionSendInput>,
        caller: Option<ExecutionIdentity>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<CrossRootAttachment>,
    },
    Wake {
        source_room_id: String,
        source_message_id: String,
        target_session_id: String,
        author: RoomAuthor,
        message: String,
        evidence: Vec<PublishedEvidence>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context_envelope: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        delivery: Option<SendDelivery>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<CrossRootAttachment>,
    },
    Complete {
        original_op_id: uuid::Uuid,
        destination: CompletionDestination,
        worker_session_id: String,
        message_id: String,
        status: CompletionStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
}

#[derive(Clone, Deserialize, Serialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum CompletionDestination {
    Room {
        session_id: String,
        message_id: String,
    },
    Session {
        session_id: String,
    },
}

#[derive(Clone, Copy, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CompletionStatus {
    Completed,
    Failed,
    Cancelled,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ReadOutput {
    Page { value: serde_json::Value },
    Image { mime_type: String, data: String },
    Audio { mime_type: String, data: String },
}
