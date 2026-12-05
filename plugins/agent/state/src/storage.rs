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

//! Read-only storage accounting over canonical Agent tables and content references.
//!
//! Uses dense flat arrays for full scans (eliminating millions of HashMap/String allocations)
//! and an indexed O(delta) incremental engine keyed by monotonic `contents.id` watermarks so
//! multi-gigabyte State Roots refresh in a few milliseconds.

use maka_event_log::{StoreError, connection::Query, root_store::DataWriter};
use maka_sandbox::workspace::BindingRef;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

/// Matches `maka_agent_api::IMPLEMENTATION`, the authoritative `plugin_data` namespace
/// written by `plugins/agent/native/src/owner/worktrees.rs`.
pub const AGENT_WORKTREE_NAMESPACE_PACKAGE: &str = "maka.agent.api";

pub const BASELINE_VERSION: u32 = 1;
const MAX_INCREMENTAL_CONTENT_DELTA: i64 = 50_000;
const UNOWNED: u32 = u32::MAX;
const SHARED: u32 = u32::MAX - 1;
const FLAG_EXTERNAL: u8 = 1 << 0;
const FLAG_RETAINED_SNAPSHOT: u8 = 1 << 1;
const FLAG_IMPORTED: u8 = 1 << 2;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ArchivedSessionTarget {
    pub session_id: String,
    pub revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SessionStorageEntry {
    pub session_id: String,
    pub revision: u64,
    pub title: String,
    pub kind: String,
    pub workspace_path: Option<String>,
    pub archived: bool,
    pub pinned: bool,
    pub working: bool,
    pub imported: bool,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    pub artifact_count: u64,
    pub artifact_bytes: u64,
    pub referenced_bytes: u64,
    pub reclaimable_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeSessionUser {
    pub session_id: String,
    pub title: String,
    pub archived: bool,
    pub working: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeAllocationRecord {
    pub plugin_data_key: String,
    pub session_id: String,
    pub session_exists: bool,
    pub session_in_control: bool,
    pub session_archived: bool,
    pub session_working: bool,
    pub session_title: Option<String>,
    pub allocation_json: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeUsageReport {
    pub allocations: Vec<WorktreeAllocationRecord>,
    /// All live (non-permanently-removed) sessions referencing each worktree dir ID,
    /// including derived sessions that reused another session's workspace binding.
    pub dir_live_sessions: HashMap<String, Vec<WorktreeSessionUser>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct AgentStorageSummary {
    pub sessions: Vec<SessionStorageEntry>,
    pub total_session_unique_bytes: u64,
    pub shared_content_bytes: u64,
    pub artifact_unique_bytes: u64,
    pub imported_snapshot_unique_bytes: u64,
    pub memory_entry_count: u64,
    pub worktree_usage: WorktreeUsageReport,
}

/// Compact per-session accounting persisted inside `AgentStorageBaseline`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct SessionAccountingEntry {
    pub referenced_bytes: u64,
    pub reclaimable_bytes: u64,
    pub artifact_bytes: u64,
    pub artifact_count: u64,
    pub imported: bool,
}

/// Compact serializable baseline (~100 KB for ~1,000 sessions) enabling O(delta)
/// millisecond refreshes over multi-gigabyte databases without scanning immutable history.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AgentStorageBaseline {
    pub version: u32,
    pub min_content_id: i64,
    pub max_content_id: i64,
    pub recompression_cursor: i64,
    pub retirement_count: u64,
    pub pending_releases_count: u64,
    pub artifacts_count: u64,
    pub snapshots_count: u64,
    pub package_files_count: u64,
    pub baseline_session_ids: Vec<String>,
    pub session_accounting: HashMap<String, SessionAccountingEntry>,
    pub total_session_unique_bytes: u64,
    pub shared_content_bytes: u64,
    pub artifact_unique_bytes: u64,
    pub imported_snapshot_unique_bytes: u64,
}

pub async fn inspect(data: &DataWriter) -> Result<AgentStorageSummary, StoreError> {
    let (summary, _baseline) = inspect_with_baseline(data).await?;
    Ok(summary)
}

/// Full storage scan using dense flat arrays; returns both the live summary and
/// a compact baseline that subsequent calls can advance in O(delta).
pub async fn inspect_with_baseline(
    data: &DataWriter,
) -> Result<(AgentStorageSummary, AgentStorageBaseline), StoreError> {
    data.query(InspectAgentStorageFull).await
}

/// Attempt an O(delta) incremental refresh against a previously persisted baseline.
/// Returns `Ok(None)` whenever deletions, retirements, recompression, or a large backlog
/// require a fresh full scan.
pub async fn refresh_from_baseline(
    data: &DataWriter,
    baseline: AgentStorageBaseline,
) -> Result<Option<(AgentStorageSummary, AgentStorageBaseline)>, StoreError> {
    data.query(RefreshAgentStorageIncremental { baseline })
        .await
}

/// Lightweight worktree usage & allocation query without scanning `contents` or session history.
pub async fn inspect_worktree_usage(data: &DataWriter) -> Result<WorktreeUsageReport, StoreError> {
    data.query(InspectWorktreeUsage).await
}

/// Lightweight archived-session target list for bulk cleanup without scanning `contents`.
pub async fn list_archived_removable_sessions(
    data: &DataWriter,
) -> Result<Vec<ArchivedSessionTarget>, StoreError> {
    data.query(ListArchivedRemovableSessions).await
}

/// Lightweight session title + archived lookup for checkpoint drill-down without scanning `contents`.
pub async fn list_session_labels(
    data: &DataWriter,
) -> Result<HashMap<String, (String, bool)>, StoreError> {
    data.query(ListSessionLabels).await
}

struct ListSessionLabels;
impl Query for ListSessionLabels {
    type Output = HashMap<String, (String, bool)>;
    fn execute(self, conn: &Connection) -> Result<Self::Output, StoreError> {
        let mut map = HashMap::new();
        let mut stmt = conn.prepare("SELECT id, archived, configuration FROM session_control")?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)? != 0,
                row.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            let (id, archived, config_str) = row?;
            let title = serde_json::from_str::<Value>(&config_str)
                .ok()
                .and_then(|v| {
                    v.get("title")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                })
                .unwrap_or_default();
            map.insert(id, (title, archived));
        }
        Ok(map)
    }
}

struct InspectWorktreeUsage;
impl Query for InspectWorktreeUsage {
    type Output = WorktreeUsageReport;
    fn execute(self, conn: &Connection) -> Result<Self::Output, StoreError> {
        load_worktree_usage(conn)
    }
}

struct ListArchivedRemovableSessions;
impl Query for ListArchivedRemovableSessions {
    type Output = Vec<ArchivedSessionTarget>;
    fn execute(self, conn: &Connection) -> Result<Self::Output, StoreError> {
        let mut stmt = conn.prepare(
            "SELECT s.id, s.revision, s.configuration, b.metadata_epoch
             FROM session_control s
             LEFT JOIN workspace_bindings b
               ON b.id = json_extract(s.configuration, '$.workspace.id')
             WHERE s.archived = 1
               AND NOT EXISTS (
                   SELECT 1 FROM session_retirements r
                   WHERE r.session_id = s.id AND r.remove_session = 1
               )
               AND NOT EXISTS (
                   SELECT 1 FROM agent_runs ar
                   WHERE ar.session = s.id AND ar.terminal IS NULL
               )",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?.max(0) as u64,
                row.get::<_, String>(2)?,
                row.get::<_, Option<i64>>(3)?,
            ))
        })?;
        let mut targets = Vec::new();
        for row in rows {
            let (session_id, local_rev, config_str, metadata_epoch) = row?;
            let config: Value = serde_json::from_str(&config_str).unwrap_or(Value::Null);
            let revision = effective_session_revision(
                local_rev,
                &config,
                metadata_epoch.map(|e| e.max(0) as u64),
            );
            targets.push(ArchivedSessionTarget {
                session_id,
                revision,
            });
        }
        Ok(targets)
    }
}

struct RawSession {
    id: String,
    revision: u64,
    created_at: u64,
    updated_at: u64,
    archived: bool,
    workspace_path: Option<String>,
    config: Value,
}

struct FastSentinels {
    min_content_id: i64,
    max_content_id: i64,
    recompression_cursor: i64,
    retirement_count: u64,
    pending_releases_count: u64,
    artifacts_count: u64,
    snapshots_count: u64,
    package_files_count: u64,
}

fn read_fast_sentinels(conn: &Connection) -> Result<FastSentinels, StoreError> {
    // Separate scalar subqueries let SQLite apply its O(log N) one-pass B-tree
    // min/max optimization instead of scanning all 4M+ index entries (0.08 ms vs 282 ms).
    let (min_content_id, max_content_id): (i64, i64) = conn.query_row(
        "SELECT COALESCE((SELECT MIN(id) FROM contents), 0), COALESCE((SELECT MAX(id) FROM contents), 0)",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let recompression_cursor: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(cursor_id), 0) FROM content_recompression_state",
            [],
            |row| row.get(0),
        )
        .unwrap_or(0);
    let retirement_count: u64 = conn
        .query_row(
            "SELECT COUNT(*) FROM session_retirements WHERE remove_session = 1",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap_or(0)
        .max(0) as u64;
    let pending_releases_count: u64 = conn
        .query_row("SELECT COUNT(*) FROM pending_content_releases", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap_or(0)
        .max(0) as u64;
    let artifacts_count: u64 = conn
        .query_row("SELECT COUNT(*) FROM agent_artifacts", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap_or(0)
        .max(0) as u64;
    let snapshots_count: u64 = conn
        .query_row("SELECT COUNT(*) FROM agent_history_snapshots", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap_or(0)
        .max(0) as u64;
    let package_files_count: u64 = conn
        .query_row(
            "SELECT COUNT(*) FROM application_package_files",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap_or(0)
        .max(0) as u64;
    Ok(FastSentinels {
        min_content_id,
        max_content_id,
        recompression_cursor,
        retirement_count,
        pending_releases_count,
        artifacts_count,
        snapshots_count,
        package_files_count,
    })
}

fn load_working_sessions(conn: &Connection) -> Result<HashSet<String>, StoreError> {
    let mut working_sessions = HashSet::new();
    let mut stmt =
        conn.prepare("SELECT DISTINCT session FROM agent_runs WHERE terminal IS NULL")?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
    for row in rows {
        working_sessions.insert(row?);
    }
    Ok(working_sessions)
}

fn load_visible_sessions(conn: &Connection) -> Result<Vec<RawSession>, StoreError> {
    let mut raw_sessions = Vec::new();
    let mut stmt = conn.prepare(
        "SELECT s.id, s.revision, s.created_at, max(s.updated_at, s.catalog_activity_at),
                s.archived, s.configuration, b.workspace_json, b.metadata_epoch
         FROM session_control s
         LEFT JOIN workspace_bindings b
           ON b.id = json_extract(s.configuration, '$.workspace.id')
         WHERE NOT EXISTS (
             SELECT 1 FROM session_retirements r
             WHERE r.session_id = s.id AND r.remove_session = 1
         )",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, i64>(1)?.max(0) as u64,
            row.get::<_, i64>(2)?.max(0) as u64,
            row.get::<_, i64>(3)?.max(0) as u64,
            row.get::<_, i64>(4)? != 0,
            row.get::<_, String>(5)?,
            row.get::<_, Option<String>>(6)?,
            row.get::<_, Option<i64>>(7)?,
        ))
    })?;
    for row in rows {
        let (
            id,
            local_rev,
            created_at,
            updated_at,
            archived,
            config_str,
            binding_ws_json,
            metadata_epoch,
        ) = row?;
        let config: Value = serde_json::from_str(&config_str).unwrap_or(Value::Null);
        let revision =
            effective_session_revision(local_rev, &config, metadata_epoch.map(|e| e.max(0) as u64));
        let workspace_path = binding_ws_json
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
            .and_then(|v| v.get("path").and_then(Value::as_str).map(ToOwned::to_owned))
            .or_else(|| {
                config
                    .get("workspace")
                    .and_then(|w| w.get("path"))
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
            });
        raw_sessions.push(RawSession {
            id,
            revision,
            created_at,
            updated_at,
            archived,
            workspace_path,
            config,
        });
    }
    Ok(raw_sessions)
}

fn assemble_session_entries(
    raw_sessions: Vec<RawSession>,
    working_sessions: &HashSet<String>,
    accounting: &HashMap<String, SessionAccountingEntry>,
) -> Vec<SessionStorageEntry> {
    let mut sessions = Vec::with_capacity(raw_sessions.len());
    for raw in raw_sessions {
        let title = raw
            .config
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let workspace_path = raw.workspace_path;
        let pinned = raw
            .config
            .get("pinned")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let kind = if raw.config.get("kind").and_then(Value::as_str) == Some("room") {
            "room".to_owned()
        } else if raw
            .config
            .get("parentSessionId")
            .and_then(Value::as_str)
            .is_some()
        {
            "subagent".to_owned()
        } else {
            "conversation".to_owned()
        };
        let working = working_sessions.contains(&raw.id);
        let acc = accounting.get(&raw.id);
        sessions.push(SessionStorageEntry {
            session_id: raw.id,
            revision: raw.revision,
            title,
            kind,
            workspace_path,
            archived: raw.archived,
            pinned,
            working,
            imported: acc.is_some_and(|a| a.imported),
            created_at_ms: raw.created_at,
            updated_at_ms: raw.updated_at,
            artifact_count: acc.map_or(0, |a| a.artifact_count),
            artifact_bytes: acc.map_or(0, |a| a.artifact_bytes),
            referenced_bytes: acc.map_or(0, |a| a.referenced_bytes),
            reclaimable_bytes: acc.map_or(0, |a| a.reclaimable_bytes),
        });
    }
    sessions.sort_by(|a, b| {
        b.reclaimable_bytes
            .cmp(&a.reclaimable_bytes)
            .then_with(|| b.referenced_bytes.cmp(&a.referenced_bytes))
            .then_with(|| b.updated_at_ms.cmp(&a.updated_at_ms))
    });
    sessions
}

/// Dense flat-array content ownership ledger over an integer ID window `[base_id, base_id + len)`.
/// Replaces multi-million-entry HashMaps/HashSets with contiguous Vec indexing and zero String clones.
struct DenseContentLedger {
    base_id: i64,
    sizes: Vec<u32>,
    large_sizes: HashMap<i64, u64>,
    owner: Vec<u32>,
    shared_sessions: HashMap<usize, Vec<u32>>,
    artifact_owner: Vec<u32>,
    shared_artifacts: HashMap<usize, Vec<u32>>,
    flags: Vec<u8>,
}

impl DenseContentLedger {
    fn new(base_id: i64, max_id: i64) -> Self {
        let len = if max_id >= base_id {
            ((max_id - base_id) as usize).saturating_add(1)
        } else {
            0
        };
        Self {
            base_id,
            sizes: vec![0u32; len],
            large_sizes: HashMap::new(),
            owner: vec![UNOWNED; len],
            shared_sessions: HashMap::new(),
            artifact_owner: vec![UNOWNED; len],
            shared_artifacts: HashMap::new(),
            flags: vec![0u8; len],
        }
    }

    #[inline]
    fn idx(&self, cid: i64) -> Option<usize> {
        if cid < self.base_id {
            return None;
        }
        let i = (cid - self.base_id) as usize;
        (i < self.sizes.len()).then_some(i)
    }

    #[inline]
    fn set_size(&mut self, cid: i64, len: u64) {
        if let Some(i) = self.idx(cid) {
            if let Ok(small) = u32::try_from(len) {
                self.sizes[i] = small;
            } else {
                self.sizes[i] = u32::MAX;
                self.large_sizes.insert(cid, len);
            }
        }
    }

    #[inline]
    fn size_at(&self, i: usize) -> u64 {
        let s = self.sizes[i];
        if s == u32::MAX {
            let cid = self.base_id + i as i64;
            self.large_sizes
                .get(&cid)
                .copied()
                .unwrap_or(u32::MAX as u64)
        } else {
            s as u64
        }
    }

    #[inline]
    fn mark_flag(&mut self, cid: i64, flag: u8) {
        if let Some(i) = self.idx(cid) {
            self.flags[i] |= flag;
        }
    }

    #[inline]
    fn record_session_ref(&mut self, sid_idx: u32, cid: i64) {
        let Some(i) = self.idx(cid) else {
            return;
        };
        let cur = self.owner[i];
        if cur == UNOWNED {
            self.owner[i] = sid_idx;
        } else if cur == sid_idx {
            // Fast path: duplicate ref from the same session.
        } else if cur != SHARED {
            self.owner[i] = SHARED;
            self.shared_sessions.insert(i, vec![cur, sid_idx]);
        } else if let Some(list) = self.shared_sessions.get_mut(&i)
            && !list.contains(&sid_idx)
        {
            list.push(sid_idx);
        }
    }

    #[inline]
    fn record_artifact_ref(&mut self, sid_idx: u32, cid: i64) {
        let Some(i) = self.idx(cid) else {
            return;
        };
        let cur = self.artifact_owner[i];
        if cur == UNOWNED {
            self.artifact_owner[i] = sid_idx;
        } else if cur == sid_idx {
            // Fast path: duplicate artifact ref from the same session.
        } else if cur != SHARED {
            self.artifact_owner[i] = SHARED;
            self.shared_artifacts.insert(i, vec![cur, sid_idx]);
        } else if let Some(list) = self.shared_artifacts.get_mut(&i)
            && !list.contains(&sid_idx)
        {
            list.push(sid_idx);
        }
    }
}

struct SessionTable {
    ids: Vec<String>,
    index: HashMap<String, u32>,
}

impl SessionTable {
    fn new(raw_sessions: &[RawSession]) -> Self {
        let mut ids = Vec::with_capacity(raw_sessions.len() + 32);
        let mut index = HashMap::with_capacity(raw_sessions.len() + 32);
        for raw in raw_sessions {
            let idx = ids.len() as u32;
            ids.push(raw.id.clone());
            index.insert(raw.id.clone(), idx);
        }
        Self { ids, index }
    }

    #[inline]
    fn intern_str(&mut self, sid: &str) -> u32 {
        if let Some(&idx) = self.index.get(sid) {
            return idx;
        }
        let idx = self.ids.len() as u32;
        let owned = sid.to_owned();
        self.ids.push(owned.clone());
        self.index.insert(owned, idx);
        idx
    }
}

struct LedgerTotals {
    session_accounting: HashMap<String, SessionAccountingEntry>,
    total_session_unique_bytes: u64,
    shared_content_bytes: u64,
    artifact_unique_bytes: u64,
    imported_snapshot_unique_bytes: u64,
}

fn finalize_ledger(
    ledger: &DenseContentLedger,
    sessions: &SessionTable,
    artifact_counts: &[u64],
    imported_flags: &[bool],
) -> LedgerTotals {
    let n = sessions.ids.len();
    let mut referenced = vec![0u64; n];
    let mut reclaimable = vec![0u64; n];
    let mut artifact_bytes = vec![0u64; n];

    let mut total_session_unique_bytes = 0u64;
    let mut shared_content_bytes = 0u64;
    let mut artifact_unique_bytes = 0u64;
    let mut imported_snapshot_unique_bytes = 0u64;

    for i in 0..ledger.sizes.len() {
        let len = ledger.size_at(i);
        let owner = ledger.owner[i];
        let art_owner = ledger.artifact_owner[i];
        let flag = ledger.flags[i];

        if owner != UNOWNED {
            let is_external = (flag & FLAG_EXTERNAL) != 0;
            let is_retained = (flag & FLAG_RETAINED_SNAPSHOT) != 0;
            if !is_external {
                total_session_unique_bytes = total_session_unique_bytes.saturating_add(len);
            }
            if owner != SHARED {
                let s = owner as usize;
                referenced[s] = referenced[s].saturating_add(len);
                let extra = usize::from(is_external) + usize::from(is_retained);
                if extra == 0 {
                    reclaimable[s] = reclaimable[s].saturating_add(len);
                } else {
                    shared_content_bytes = shared_content_bytes.saturating_add(len);
                }
            } else {
                shared_content_bytes = shared_content_bytes.saturating_add(len);
                if let Some(list) = ledger.shared_sessions.get(&i) {
                    for &s in list {
                        let s = s as usize;
                        referenced[s] = referenced[s].saturating_add(len);
                    }
                }
            }
        }

        if art_owner != UNOWNED {
            artifact_unique_bytes = artifact_unique_bytes.saturating_add(len);
            if art_owner != SHARED {
                let s = art_owner as usize;
                artifact_bytes[s] = artifact_bytes[s].saturating_add(len);
            } else if let Some(list) = ledger.shared_artifacts.get(&i) {
                for &s in list {
                    let s = s as usize;
                    artifact_bytes[s] = artifact_bytes[s].saturating_add(len);
                }
            }
        }

        if (flag & FLAG_IMPORTED) != 0 {
            imported_snapshot_unique_bytes = imported_snapshot_unique_bytes.saturating_add(len);
        }
    }

    let mut session_accounting = HashMap::with_capacity(n);
    for s in 0..n {
        let ref_b = referenced[s];
        let rec_b = reclaimable[s];
        let art_b = artifact_bytes[s];
        let art_c = artifact_counts.get(s).copied().unwrap_or(0);
        let imp = imported_flags.get(s).copied().unwrap_or(false);
        if ref_b > 0 || rec_b > 0 || art_b > 0 || art_c > 0 || imp {
            session_accounting.insert(
                sessions.ids[s].clone(),
                SessionAccountingEntry {
                    referenced_bytes: ref_b,
                    reclaimable_bytes: rec_b,
                    artifact_bytes: art_b,
                    artifact_count: art_c,
                    imported: imp,
                },
            );
        }
    }

    LedgerTotals {
        session_accounting,
        total_session_unique_bytes,
        shared_content_bytes,
        artifact_unique_bytes,
        imported_snapshot_unique_bytes,
    }
}

/// Populate a dense ledger for all content IDs strictly greater than `after_cid` (use 0 for full scan).
fn scan_content_window(
    conn: &Connection,
    after_cid: i64,
    max_cid: i64,
    raw_sessions: &[RawSession],
) -> Result<LedgerTotals, StoreError> {
    let base_id = if after_cid > 0 { after_cid + 1 } else { 1 };
    let mut ledger = DenseContentLedger::new(base_id, max_cid);
    if ledger.sizes.is_empty() {
        return Ok(LedgerTotals {
            session_accounting: HashMap::new(),
            total_session_unique_bytes: 0,
            shared_content_bytes: 0,
            artifact_unique_bytes: 0,
            imported_snapshot_unique_bytes: 0,
        });
    }

    let mut sessions = SessionTable::new(raw_sessions);

    // 1. Load compressed payload sizes into dense Vec (no HashMap overhead).
    if after_cid > 0 {
        let mut stmt = conn.prepare("SELECT id, length(payload) FROM contents WHERE id > ?1")?;
        let mut rows = stmt.query([after_cid])?;
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            let len: i64 = row.get(1)?;
            ledger.set_size(id, len.max(0) as u64);
        }
    } else {
        let mut stmt = conn.prepare("SELECT id, length(payload) FROM contents")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            let len: i64 = row.get(1)?;
            ledger.set_size(id, len.max(0) as u64);
        }
    }

    // 2. Non-session external content pins (packages, operations, executor profiles).
    for (full_sql, inc_sql) in [
        (
            "SELECT content_id FROM application_package_files",
            "SELECT content_id FROM application_package_files WHERE content_id > ?1",
        ),
        (
            "SELECT outcome_content_id FROM application_operations WHERE outcome_content_id IS NOT NULL",
            "SELECT outcome_content_id FROM application_operations WHERE outcome_content_id > ?1",
        ),
        (
            "SELECT content_id FROM agent_executor_profile_contents",
            "SELECT content_id FROM agent_executor_profile_contents WHERE content_id > ?1",
        ),
    ] {
        let sql = if after_cid > 0 { inc_sql } else { full_sql };
        if let Ok(mut stmt) = conn.prepare(sql) {
            let res = if after_cid > 0 {
                stmt.query([after_cid])
            } else {
                stmt.query([])
            };
            if let Ok(mut rows) = res {
                while let Ok(Some(row)) = rows.next() {
                    if let Ok(cid) = row.get::<_, i64>(0) {
                        ledger.mark_flag(cid, FLAG_EXTERNAL);
                    }
                }
            }
        }
    }

    // 3. Build compact run -> session_idx lookup once (avoids 8M-row SQL JOINs and String clones).
    let mut run_to_session: HashMap<String, u32> = HashMap::new();
    {
        let mut stmt = conn.prepare("SELECT run, session, spec_content_id FROM agent_run_specs")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let run: String = row.get(0)?;
            let sid_str = row.get_ref(1)?.as_str().unwrap_or_default();
            let cid: i64 = row.get(2)?;
            let s_idx = sessions.intern_str(sid_str);
            run_to_session.insert(run, s_idx);
            if cid > after_cid {
                ledger.record_session_ref(s_idx, cid);
            }
        }
    }

    // 4. Run-scoped large tables: scan single-table (zero SQL JOIN, zero String allocation).
    for (full_sql, inc_sql, is_artifact) in [
        (
            "SELECT run, content_id FROM agent_request_specs",
            "SELECT run, content_id FROM agent_request_specs WHERE content_id > ?1",
            false,
        ),
        (
            "SELECT run, content_id FROM agent_answer_parts",
            "SELECT run, content_id FROM agent_answer_parts WHERE content_id > ?1",
            false,
        ),
        (
            "SELECT run, body_content_id FROM agent_facts",
            "SELECT run, body_content_id FROM agent_facts WHERE body_content_id > ?1",
            false,
        ),
        (
            "SELECT run, content_id FROM agent_content_pins",
            "SELECT run, content_id FROM agent_content_pins WHERE content_id > ?1",
            false,
        ),
        (
            "SELECT run, content_id FROM agent_history_content_refs",
            "SELECT run, content_id FROM agent_history_content_refs WHERE content_id > ?1",
            true,
        ),
    ] {
        let sql = if after_cid > 0 { inc_sql } else { full_sql };
        if let Ok(mut stmt) = conn.prepare(sql) {
            let res = if after_cid > 0 {
                stmt.query([after_cid])
            } else {
                stmt.query([])
            };
            if let Ok(mut rows) = res {
                while let Ok(Some(row)) = rows.next() {
                    let Ok(run_str) = row.get_ref(0).and_then(|v| Ok(v.as_str()?)) else {
                        continue;
                    };
                    let Ok(cid) = row.get::<_, i64>(1) else {
                        continue;
                    };
                    if let Some(&s_idx) = run_to_session.get(run_str) {
                        ledger.record_session_ref(s_idx, cid);
                        if is_artifact {
                            ledger.record_artifact_ref(s_idx, cid);
                        }
                    }
                }
            }
        }
    }

    // 5. Session-scoped tables.
    for (full_sql, inc_sql) in [
        (
            "SELECT session, body_content_id FROM agent_queue_events",
            "SELECT session, body_content_id FROM agent_queue_events WHERE body_content_id > ?1",
        ),
        (
            "SELECT session, content_id FROM agent_queue_content_pins",
            "SELECT session, content_id FROM agent_queue_content_pins WHERE content_id > ?1",
        ),
        (
            "SELECT session, body_content_id FROM agent_standalone_cell_events",
            "SELECT session, body_content_id FROM agent_standalone_cell_events WHERE body_content_id > ?1",
        ),
        (
            "SELECT e.session, p.content_id FROM agent_standalone_cell_pins p JOIN agent_standalone_cell_events e ON e.cell = p.cell",
            "SELECT e.session, p.content_id FROM agent_standalone_cell_pins p JOIN agent_standalone_cell_events e ON e.cell = p.cell WHERE p.content_id > ?1",
        ),
        (
            "SELECT session, value_content_id FROM agent_session_values",
            "SELECT session, value_content_id FROM agent_session_values WHERE value_content_id > ?1",
        ),
        (
            "SELECT session, content_id FROM agent_cell_notifications",
            "SELECT session, content_id FROM agent_cell_notifications WHERE content_id > ?1",
        ),
        (
            "SELECT session, spec_content_id FROM agent_usage_aux_specs",
            "SELECT session, spec_content_id FROM agent_usage_aux_specs WHERE spec_content_id > ?1",
        ),
        (
            "SELECT s.session, e.body_content_id FROM agent_usage_aux_events e JOIN agent_usage_aux_specs s ON s.request = e.request",
            "SELECT s.session, e.body_content_id FROM agent_usage_aux_events e JOIN agent_usage_aux_specs s ON s.request = e.request WHERE e.body_content_id > ?1",
        ),
        (
            "SELECT session, descriptor_content_id FROM agent_external_steering",
            "SELECT session, descriptor_content_id FROM agent_external_steering WHERE descriptor_content_id > ?1",
        ),
    ] {
        let sql = if after_cid > 0 { inc_sql } else { full_sql };
        if let Ok(mut stmt) = conn.prepare(sql) {
            let res = if after_cid > 0 {
                stmt.query([after_cid])
            } else {
                stmt.query([])
            };
            if let Ok(mut rows) = res {
                while let Ok(Some(row)) = rows.next() {
                    let Ok(sid_str) = row.get_ref(0).and_then(|v| Ok(v.as_str()?)) else {
                        continue;
                    };
                    let Ok(cid) = row.get::<_, i64>(1) else {
                        continue;
                    };
                    let s_idx = sessions.intern_str(sid_str);
                    ledger.record_session_ref(s_idx, cid);
                }
            }
        }
    }

    // 6. Artifacts & artifact registrations.
    let mut artifact_counts: Vec<u64> = vec![0; sessions.ids.len()];
    {
        let sql = if after_cid > 0 {
            "SELECT session, content_id FROM agent_artifacts WHERE content_id > ?1"
        } else {
            "SELECT session, content_id FROM agent_artifacts"
        };
        let mut stmt = conn.prepare(sql)?;
        let mut rows = if after_cid > 0 {
            stmt.query([after_cid])?
        } else {
            stmt.query([])?
        };
        while let Some(row) = rows.next()? {
            let sid_str = row.get_ref(0)?.as_str().unwrap_or_default();
            let cid: i64 = row.get(1)?;
            let s_idx = sessions.intern_str(sid_str);
            if artifact_counts.len() <= s_idx as usize {
                artifact_counts.resize(s_idx as usize + 1, 0);
            }
            artifact_counts[s_idx as usize] += 1;
            ledger.record_artifact_ref(s_idx, cid);
            ledger.record_session_ref(s_idx, cid);
        }
    }
    {
        let sql = if after_cid > 0 {
            "SELECT session, body_content_id, content_id, provenance_content_id
             FROM agent_session_artifact_registrations
             WHERE content_id > ?1 OR body_content_id > ?1 OR provenance_content_id > ?1"
        } else {
            "SELECT session, body_content_id, content_id, provenance_content_id
             FROM agent_session_artifact_registrations"
        };
        let mut stmt = conn.prepare(sql)?;
        let mut rows = if after_cid > 0 {
            stmt.query([after_cid])?
        } else {
            stmt.query([])?
        };
        while let Some(row) = rows.next()? {
            let sid_str = row.get_ref(0)?.as_str().unwrap_or_default();
            let body_cid: i64 = row.get(1)?;
            let cid: i64 = row.get(2)?;
            let prov_cid: Option<i64> = row.get(3)?;
            let s_idx = sessions.intern_str(sid_str);
            ledger.record_artifact_ref(s_idx, cid);
            ledger.record_session_ref(s_idx, body_cid);
            ledger.record_session_ref(s_idx, cid);
            if let Some(p) = prov_cid {
                ledger.record_session_ref(s_idx, p);
            }
        }
    }

    // 7. Imported history snapshots (pinned against reclaimable_bytes).
    let mut imported_flags: Vec<bool> = vec![false; sessions.ids.len()];
    for (full_sql, inc_sql) in [
        (
            "SELECT session, manifest_content_id FROM agent_history_snapshots",
            "SELECT session, manifest_content_id FROM agent_history_snapshots WHERE manifest_content_id > ?1",
        ),
        (
            "SELECT s.session, p.content_id FROM agent_history_snapshot_pins p JOIN agent_history_snapshots s ON s.snapshot = p.snapshot",
            "SELECT s.session, p.content_id FROM agent_history_snapshot_pins p JOIN agent_history_snapshots s ON s.snapshot = p.snapshot WHERE p.content_id > ?1",
        ),
        (
            "SELECT s.session, r.content_id FROM agent_history_snapshot_run_refs r JOIN agent_history_snapshots s ON s.snapshot = r.snapshot",
            "SELECT s.session, r.content_id FROM agent_history_snapshot_run_refs r JOIN agent_history_snapshots s ON s.snapshot = r.snapshot WHERE r.content_id > ?1",
        ),
        (
            "SELECT session, manifest_content_id FROM agent_history_snapshot_imports",
            "SELECT session, manifest_content_id FROM agent_history_snapshot_imports WHERE manifest_content_id > ?1",
        ),
    ] {
        let sql = if after_cid > 0 { inc_sql } else { full_sql };
        if let Ok(mut stmt) = conn.prepare(sql) {
            let res = if after_cid > 0 {
                stmt.query([after_cid])
            } else {
                stmt.query([])
            };
            if let Ok(mut rows) = res {
                while let Ok(Some(row)) = rows.next() {
                    let Ok(sid_str) = row.get_ref(0).and_then(|v| Ok(v.as_str()?)) else {
                        continue;
                    };
                    let Ok(cid) = row.get::<_, i64>(1) else {
                        continue;
                    };
                    let s_idx = sessions.intern_str(sid_str);
                    if imported_flags.len() <= s_idx as usize {
                        imported_flags.resize(s_idx as usize + 1, false);
                    }
                    imported_flags[s_idx as usize] = true;
                    ledger.mark_flag(cid, FLAG_IMPORTED | FLAG_RETAINED_SNAPSHOT);
                    ledger.record_session_ref(s_idx, cid);
                }
            }
        }
    }

    Ok(finalize_ledger(
        &ledger,
        &sessions,
        &artifact_counts,
        &imported_flags,
    ))
}

struct InspectAgentStorageFull;

impl Query for InspectAgentStorageFull {
    type Output = (AgentStorageSummary, AgentStorageBaseline);

    fn execute(self, conn: &Connection) -> Result<Self::Output, StoreError> {
        let sentinels = read_fast_sentinels(conn)?;
        let working_sessions = load_working_sessions(conn)?;
        let raw_sessions = load_visible_sessions(conn)?;
        let baseline_session_ids: Vec<String> = raw_sessions.iter().map(|s| s.id.clone()).collect();

        let totals = scan_content_window(conn, 0, sentinels.max_content_id, &raw_sessions)?;
        let sessions =
            assemble_session_entries(raw_sessions, &working_sessions, &totals.session_accounting);

        let memory_entry_count: u64 = conn.query_row(
            "SELECT COUNT(*) FROM agent_memory_versions WHERE disposition = 'current'",
            [],
            |row| row.get::<_, i64>(0),
        )? as u64;
        let worktree_usage = load_worktree_usage(conn)?;

        let summary = AgentStorageSummary {
            sessions,
            total_session_unique_bytes: totals.total_session_unique_bytes,
            shared_content_bytes: totals.shared_content_bytes,
            artifact_unique_bytes: totals.artifact_unique_bytes,
            imported_snapshot_unique_bytes: totals.imported_snapshot_unique_bytes,
            memory_entry_count,
            worktree_usage,
        };
        let baseline = AgentStorageBaseline {
            version: BASELINE_VERSION,
            min_content_id: sentinels.min_content_id,
            max_content_id: sentinels.max_content_id,
            recompression_cursor: sentinels.recompression_cursor,
            retirement_count: sentinels.retirement_count,
            pending_releases_count: sentinels.pending_releases_count,
            artifacts_count: sentinels.artifacts_count,
            snapshots_count: sentinels.snapshots_count,
            package_files_count: sentinels.package_files_count,
            baseline_session_ids,
            session_accounting: totals.session_accounting,
            total_session_unique_bytes: totals.total_session_unique_bytes,
            shared_content_bytes: totals.shared_content_bytes,
            artifact_unique_bytes: totals.artifact_unique_bytes,
            imported_snapshot_unique_bytes: totals.imported_snapshot_unique_bytes,
        };
        Ok((summary, baseline))
    }
}

struct RefreshAgentStorageIncremental {
    baseline: AgentStorageBaseline,
}

impl Query for RefreshAgentStorageIncremental {
    type Output = Option<(AgentStorageSummary, AgentStorageBaseline)>;

    fn execute(self, conn: &Connection) -> Result<Self::Output, StoreError> {
        let mut baseline = self.baseline;
        if baseline.version != BASELINE_VERSION {
            return Ok(None);
        }

        let sentinels = read_fast_sentinels(conn)?;
        // Any deletion, retirement, recompression, content release drain, or large backlog
        // invalidates the append-only assumption and triggers a fresh dense full scan.
        let content_deleted = baseline.max_content_id > 0
            && (sentinels.max_content_id < baseline.max_content_id
                || sentinels.min_content_id > baseline.min_content_id);
        let recompressed = sentinels.recompression_cursor != baseline.recompression_cursor;
        let retired_changed = sentinels.retirement_count != baseline.retirement_count;
        let releases_drained = sentinels.pending_releases_count < baseline.pending_releases_count;
        let tables_changed = sentinels.artifacts_count < baseline.artifacts_count
            || sentinels.snapshots_count != baseline.snapshots_count
            || sentinels.package_files_count != baseline.package_files_count;
        let delta_too_large = sentinels
            .max_content_id
            .saturating_sub(baseline.max_content_id)
            > MAX_INCREMENTAL_CONTENT_DELTA;

        if content_deleted
            || recompressed
            || retired_changed
            || releases_drained
            || tables_changed
            || delta_too_large
        {
            return Ok(None);
        }

        let working_sessions = load_working_sessions(conn)?;
        let raw_sessions = load_visible_sessions(conn)?;

        // Verify no session from the baseline vanished (e.g. direct DELETE from session_control).
        let live_set: HashSet<&str> = raw_sessions.iter().map(|s| s.id.as_str()).collect();
        if baseline
            .baseline_session_ids
            .iter()
            .any(|id| !live_set.contains(id.as_str()))
        {
            return Ok(None);
        }

        // Advance baseline strictly over disjoint new content IDs `> baseline.max_content_id`.
        if sentinels.max_content_id > baseline.max_content_id {
            let delta = scan_content_window(
                conn,
                baseline.max_content_id,
                sentinels.max_content_id,
                &raw_sessions,
            )?;
            for (sid, d) in delta.session_accounting {
                let entry = baseline.session_accounting.entry(sid).or_default();
                entry.referenced_bytes = entry.referenced_bytes.saturating_add(d.referenced_bytes);
                entry.reclaimable_bytes =
                    entry.reclaimable_bytes.saturating_add(d.reclaimable_bytes);
                entry.artifact_bytes = entry.artifact_bytes.saturating_add(d.artifact_bytes);
                entry.artifact_count = entry.artifact_count.saturating_add(d.artifact_count);
                entry.imported |= d.imported;
            }
            baseline.total_session_unique_bytes = baseline
                .total_session_unique_bytes
                .saturating_add(delta.total_session_unique_bytes);
            baseline.shared_content_bytes = baseline
                .shared_content_bytes
                .saturating_add(delta.shared_content_bytes);
            baseline.artifact_unique_bytes = baseline
                .artifact_unique_bytes
                .saturating_add(delta.artifact_unique_bytes);
            baseline.imported_snapshot_unique_bytes = baseline
                .imported_snapshot_unique_bytes
                .saturating_add(delta.imported_snapshot_unique_bytes);
            baseline.max_content_id = sentinels.max_content_id;
            if baseline.min_content_id == 0 {
                baseline.min_content_id = sentinels.min_content_id;
            }
        }

        baseline.pending_releases_count = sentinels.pending_releases_count;
        baseline.artifacts_count = sentinels.artifacts_count;
        baseline.snapshots_count = sentinels.snapshots_count;
        baseline.package_files_count = sentinels.package_files_count;
        baseline.baseline_session_ids = raw_sessions.iter().map(|s| s.id.clone()).collect();

        let sessions = assemble_session_entries(
            raw_sessions,
            &working_sessions,
            &baseline.session_accounting,
        );
        let memory_entry_count: u64 = conn.query_row(
            "SELECT COUNT(*) FROM agent_memory_versions WHERE disposition = 'current'",
            [],
            |row| row.get::<_, i64>(0),
        )? as u64;
        let worktree_usage = load_worktree_usage(conn)?;

        let summary = AgentStorageSummary {
            sessions,
            total_session_unique_bytes: baseline.total_session_unique_bytes,
            shared_content_bytes: baseline.shared_content_bytes,
            artifact_unique_bytes: baseline.artifact_unique_bytes,
            imported_snapshot_unique_bytes: baseline.imported_snapshot_unique_bytes,
            memory_entry_count,
            worktree_usage,
        };
        Ok(Some((summary, baseline)))
    }
}

/// Match `plugins/agent/state/src/store/session.rs` effective revision semantics:
/// `BindingRef::session_revision` combines local session revision with workspace
/// binding `metadata_epoch` so `changeSession` CAS succeeds after relocation.
fn effective_session_revision(
    local_revision: u64,
    config: &Value,
    metadata_epoch: Option<u64>,
) -> u64 {
    match (config.get("workspace"), metadata_epoch) {
        (Some(value), Some(epoch)) => serde_json::from_value::<BindingRef>(value.clone())
            .ok()
            .and_then(|reference| reference.session_revision(local_revision, epoch).ok())
            .unwrap_or(local_revision),
        _ => local_revision,
    }
}

fn extract_worktree_dir_id_from_workspace(ws: &Value) -> Option<String> {
    let wt = ws.get("worktree")?;
    if let Some(id) = wt.get("id").and_then(Value::as_str)
        && !id.is_empty()
    {
        return Some(id.to_owned());
    }
    if let Some(dir) = wt.get("directory").and_then(Value::as_str)
        && let Some(name) = Path::new(dir)
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
        && !name.is_empty()
    {
        return Some(name.to_owned());
    }
    if let Some(path) = ws.get("path").and_then(Value::as_str) {
        let mut iter = Path::new(path).components();
        while let Some(comp) = iter.next() {
            if comp.as_os_str() == "subagent-worktrees"
                && let Some(next) = iter.next()
            {
                let id = next.as_os_str().to_string_lossy().into_owned();
                if !id.is_empty() {
                    return Some(id);
                }
            }
        }
    }
    None
}

fn load_worktree_usage(conn: &Connection) -> Result<WorktreeUsageReport, StoreError> {
    let mut working_sessions: HashSet<String> = HashSet::new();
    {
        let mut stmt = conn.prepare(
            "SELECT DISTINCT session FROM agent_runs WHERE terminal IS NULL
             UNION
             SELECT session_id FROM session_retirements WHERE remove_session = 1 AND completed = 0",
        )?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        for row in rows {
            working_sessions.insert(row?);
        }
    }

    let mut all_control_sessions: HashSet<String> = HashSet::new();
    {
        let mut stmt = conn.prepare("SELECT id FROM session_control")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        for row in rows {
            all_control_sessions.insert(row?);
        }
    }

    let mut session_meta: HashMap<String, (String, bool, bool)> = HashMap::new();
    let mut dir_live_sessions: HashMap<String, Vec<WorktreeSessionUser>> = HashMap::new();
    {
        let mut stmt = conn.prepare(
            "SELECT s.id, s.archived, s.configuration, b.workspace_json
             FROM session_control s
             LEFT JOIN workspace_bindings b
               ON b.id = json_extract(s.configuration, '$.workspace.id')
             WHERE NOT EXISTS (
                 SELECT 1 FROM session_retirements r
                 WHERE r.session_id = s.id AND r.remove_session = 1 AND r.completed = 1
             )",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)? != 0,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })?;
        for row in rows {
            let (id, archived, config_str, binding_ws_json) = row?;
            let config = serde_json::from_str::<Value>(&config_str).unwrap_or(Value::Null);
            let title = config
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let working = working_sessions.contains(&id);
            session_meta.insert(id.clone(), (title.clone(), archived, working));

            // Check workspace binding (authoritative) and inline workspace config for worktree references.
            let dir_id = binding_ws_json
                .as_deref()
                .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                .and_then(|ws| extract_worktree_dir_id_from_workspace(&ws))
                .or_else(|| {
                    config
                        .get("workspace")
                        .and_then(extract_worktree_dir_id_from_workspace)
                });
            if let Some(dir_id) = dir_id {
                dir_live_sessions
                    .entry(dir_id)
                    .or_default()
                    .push(WorktreeSessionUser {
                        session_id: id,
                        title,
                        archived,
                        working,
                    });
            }
        }
    }

    let mut allocations = Vec::new();
    let mut stmt = conn.prepare(
        "SELECT key, value_json FROM plugin_data
         WHERE package_id = ?1 AND key LIKE '%:worktree' AND value_json IS NOT NULL",
    )?;
    let rows = stmt.query_map([AGENT_WORKTREE_NAMESPACE_PACKAGE], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    for row in rows {
        let (key, val_str) = row?;
        let Ok(val) = serde_json::from_str::<Value>(&val_str) else {
            continue;
        };
        let session_id = val
            .get("session")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let session_in_control = all_control_sessions.contains(&session_id);
        let (session_title, session_exists, session_archived, session_working) = match session_meta
            .get(&session_id)
        {
            Some((title, archived, working)) => (Some(title.clone()), true, *archived, *working),
            None => (None, false, false, working_sessions.contains(&session_id)),
        };
        allocations.push(WorktreeAllocationRecord {
            plugin_data_key: key,
            session_id,
            session_exists,
            session_in_control,
            session_archived,
            session_working,
            session_title,
            allocation_json: val,
        });
    }

    Ok(WorktreeUsageReport {
        allocations,
        dir_live_sessions,
    })
}
