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

use super::{MirrorSyncPolicy, RegisteredRootId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

pub(in crate::maka_server) const MIRROR_PUSH_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MirrorProject {
    pub project_id: String,
    pub name: String,
    pub path: Option<String>,
    pub repo_identity: Option<String>,
    pub updated_at_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MirrorSession {
    pub session_id: String,
    pub project_id: Option<String>,
    pub title: String,
    pub kind: MirrorSessionKind,
    pub activity: MirrorActivity,
    pub archived: bool,
    pub pending_approvals_count: u32,
    pub updated_at_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MirrorSessionKind {
    Agent = 0,
    Room = 1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MirrorActivity {
    Idle = 0,
    Working = 1,
    Waiting = 2,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MirrorMessage {
    pub message_id: String,
    pub sequence: u64,
    pub role: String,
    pub body_text: String,
    pub created_at_ms: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MirrorMessagePart {
    #[serde(flatten)]
    pub message: MirrorMessage,
    pub offset: u64,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MirrorApproval {
    pub request_id: String,
    pub summary: String,
    pub created_at_ms: u64,
}

/// A page of a session's history. The last page removes any obsolete suffix.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MirrorHistory {
    pub session_id: String,
    pub messages: Vec<MirrorMessagePart>,
    pub truncate_after: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_digest: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MirrorApprovals {
    pub session_id: String,
    pub entries: Vec<MirrorApproval>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MirrorDelta {
    pub projects: Vec<MirrorProject>,
    pub sessions: Vec<MirrorSession>,
    pub history: Option<MirrorHistory>,
    pub approvals: Option<MirrorApprovals>,
    pub removed_session_ids: Vec<String>,
    pub removed_project_ids: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum MirrorPush {
    Update {
        previous_cursor: Option<Uuid>,
        cursor: Uuid,
        delta: Box<MirrorDelta>,
    },
    Disable {
        previous_cursor: Option<Uuid>,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum MirrorPushed {
    Applied { cursor: Uuid },
    CursorMismatch { cursor: Option<Uuid> },
    Disabled,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MirrorSync {
    pub cursor: Option<Uuid>,
    pub mirror_enabled: bool,
    /// Returned when the caller's cursor differs, so it can reconcile deletions.
    pub inventory: Option<MirrorInventory>,
    /// Server-side mirror storage policy effective for this Host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<MirrorSyncPolicy>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_history_digests: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MirrorInventory {
    pub project_ids: Vec<String>,
    pub session_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub history_digests: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MirrorCoverage {
    pub root_id: RegisteredRootId,
    pub display_name: String,
    pub online: bool,
    pub mirror_enabled: Option<bool>,
    pub last_synced_at_ms: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MirrorCheckout {
    #[serde(flatten)]
    pub project: MirrorProject,
    #[serde(flatten)]
    pub source: MirrorCoverage,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogicalProject {
    pub repo_identity: Option<String>,
    pub checkouts: Vec<MirrorCheckout>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MirrorProjects {
    pub projects: Vec<LogicalProject>,
    pub coverage: Vec<MirrorCoverage>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MirrorSessionCursor {
    pub revision: Uuid,
    pub updated_at_ms: u64,
    pub root_id: RegisteredRootId,
    pub session_id: String,
}

#[derive(Debug, Default)]
pub struct MirrorSessionFilter {
    pub repo_identity: Option<String>,
    pub root_id: Option<RegisteredRootId>,
    pub cursor: Option<MirrorSessionCursor>,
    pub limit: Option<u32>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MirrorSessionEntry {
    pub root_id: RegisteredRootId,
    #[serde(flatten)]
    pub session: MirrorSession,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MirrorSessions {
    pub sessions: Vec<MirrorSessionEntry>,
    pub next_cursor: Option<MirrorSessionCursor>,
    pub coverage: Vec<MirrorCoverage>,
}

/// Resume after the last complete message in this revision of the session history.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MirrorTranscriptCursor {
    pub revision: Uuid,
    pub sequence: u64,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MirrorTranscript {
    #[serde(flatten)]
    pub entry: MirrorSessionEntry,
    pub messages: Vec<MirrorMessage>,
    pub next_cursor: Option<MirrorTranscriptCursor>,
    pub pending_approvals: Vec<MirrorApproval>,
    pub read_only_mirror: bool,
    pub source_online: bool,
    pub last_synced_at_ms: u64,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MirrorSearchHit {
    pub root_id: RegisteredRootId,
    pub session_id: String,
    pub kind: MirrorSessionKind,
    pub title: String,
    pub snippet: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MirrorSearch {
    pub hits: Vec<MirrorSearchHit>,
    pub coverage: Vec<MirrorCoverage>,
}
