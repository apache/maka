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

use super::{MirrorSessionKind, RegisteredRootId};
use serde::{Deserialize, Serialize};

pub const MAX_RETENTION_DAYS: u32 = 3650;
pub const MS_PER_DAY: u64 = 86_400_000;

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MirrorSyncPolicy {
    #[serde(default)]
    pub paused: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retention_days: Option<u32>,
    #[serde(default)]
    pub exclude_archived: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_session_ids: Vec<String>,
}

impl MirrorSyncPolicy {
    pub fn has_filters(&self) -> bool {
        self.paused
            || self.retention_days.is_some()
            || self.exclude_archived
            || !self.excluded_session_ids.is_empty()
    }

    pub fn retention_cutoff_ms(&self, now_ms: u64) -> Option<u64> {
        self.retention_days
            .map(|days| now_ms.saturating_sub(u64::from(days).saturating_mul(MS_PER_DAY)))
    }

    /// Evaluates whether a session should be stored in the server mirror.
    /// Explicitly excluded sessions are always rejected; active (working/waiting)
    /// sessions are protected from automatic retention/archive pruning.
    pub fn permits_session(
        &self,
        session_id: &str,
        archived: bool,
        active: bool,
        updated_at_ms: u64,
        now_ms: u64,
    ) -> bool {
        if self.paused {
            return false;
        }
        if self
            .excluded_session_ids
            .iter()
            .any(|excluded| excluded == session_id)
        {
            return false;
        }
        if active {
            return true;
        }
        if self.exclude_archived && archived {
            return false;
        }
        if let Some(cutoff) = self.retention_cutoff_ms(now_ms)
            && updated_at_ms < cutoff
        {
            return false;
        }
        true
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoragePolicy {
    pub retention_days: Option<u32>,
    pub exclude_archived: bool,
    pub updated_at_ms: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StoragePolicyUpdateRequest {
    #[serde(default)]
    pub retention_days: Option<u32>,
    /// When true, atomically preserve the server's current retention_days inside the write tx.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub preserve_retention: bool,
    /// When None, atomically preserve the server's current exclude_archived inside the write tx.
    #[serde(default)]
    pub exclude_archived: Option<bool>,
    #[serde(default = "default_true")]
    pub compact: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StoragePolicyPreviewRequest {
    #[serde(default)]
    pub retention_days: Option<u32>,
    /// When true, preview using the server's current retention_days.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub preserve_retention: bool,
    /// When None, preview using the server's current exclude_archived setting.
    #[serde(default)]
    pub exclude_archived: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoragePolicyPreview {
    pub matching_sessions: u64,
    pub matching_messages: u64,
    pub estimated_content_bytes: u64,
    pub protected_active_sessions: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StorageHostStatus {
    Online,
    Offline,
    Revoked,
    Orphan,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StorageHostMirrorState {
    Active,
    Paused,
    HostDisabled,
    Empty,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostStorageSummary {
    pub root_id: String,
    pub display_name: String,
    pub status: StorageHostStatus,
    pub mirror_state: StorageHostMirrorState,
    pub mirror_paused: bool,
    pub session_count: u64,
    pub archived_session_count: u64,
    pub message_count: u64,
    pub content_bytes: u64,
    pub last_synced_at_ms: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LargeSessionSummary {
    pub root_id: String,
    pub host_display_name: String,
    pub session_id: String,
    pub title: String,
    pub kind: MirrorSessionKind,
    pub archived: bool,
    pub active: bool,
    pub message_count: u64,
    pub content_bytes: u64,
    pub updated_at_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExcludedSessionEntry {
    pub root_id: String,
    pub host_display_name: String,
    pub session_id: String,
    pub title: String,
    pub excluded_at_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageOverview {
    pub mirror_db_bytes: u64,
    pub mirror_active_bytes: u64,
    pub mirror_reclaimable_bytes: u64,
    pub directory_db_bytes: u64,
    pub total_sessions: u64,
    pub archived_sessions: u64,
    pub total_messages: u64,
    pub total_content_bytes: u64,
    pub orphan_host_count: u64,
    pub orphan_sessions: u64,
    pub orphan_content_bytes: u64,
    pub policy: StoragePolicy,
    pub hosts: Vec<HostStorageSummary>,
    pub largest_sessions: Vec<LargeSessionSummary>,
    pub excluded_sessions: Vec<ExcludedSessionEntry>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageActionResult {
    pub removed_roots: u64,
    pub removed_sessions: u64,
    pub removed_messages: u64,
    pub bytes_before: u64,
    pub bytes_after: u64,
    pub reclaimed_bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HostMirrorPauseRequest {
    pub paused: bool,
    #[serde(default = "default_true")]
    pub purge_existing: bool,
    #[serde(default = "default_true")]
    pub compact: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PruneOrphansRequest {
    #[serde(default = "default_true")]
    pub compact: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExcludeSessionRequest {
    pub root_id: RegisteredRootId,
    pub session_id: String,
    #[serde(default = "default_true")]
    pub compact: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RestoreSessionRequest {
    pub root_id: RegisteredRootId,
    pub session_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreSessionResponse {
    pub restored: bool,
}
