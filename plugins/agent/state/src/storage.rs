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
//! Uses a sparse chunked ledger (`ChunkedContentLedger`) for full scans (memory proportional
//! to live ID chunks, never historical MAX(id) span) and exact per-CID differential updates
//! driven by SQLite's writer `update_hook` (`StorageChangesSince`) so cross-session shared
//! content, payload recompression, and middle-ID deletions stay 100% exact in milliseconds.

use maka_event_log::{
    StoreError,
    connection::Query,
    root_store::{DataWriter, StorageChangesSince, StorageRefTable},
};
use maka_sandbox::workspace::BindingRef;
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::Path,
};

/// Matches `maka_agent_api::IMPLEMENTATION`, the authoritative `plugin_data` namespace
/// written by `plugins/agent/native/src/owner/worktrees.rs`.
pub const AGENT_WORKTREE_NAMESPACE_PACKAGE: &str = "maka.agent.api";

const CHUNK_SHIFT: u32 = 11;
const CHUNK_SIZE: usize = 1 << CHUNK_SHIFT;
const CHUNK_MASK: usize = CHUNK_SIZE - 1;
const MAX_DELTA_CIDS: usize = 8_192;

const OWNER_BITS: u32 = 29;
const OWNER_MASK: u32 = (1 << OWNER_BITS) - 1;
const UNOWNED: u32 = OWNER_MASK;
const SHARED: u32 = OWNER_MASK - 1;
const FLAG_EXTERNAL: u8 = 1 << 0;
const FLAG_RETAINED_SNAPSHOT: u8 = 1 << 1;
const FLAG_IMPORTED: u8 = 1 << 2;
const FLAGS_MASK: u8 = FLAG_EXTERNAL | FLAG_RETAINED_SNAPSHOT | FLAG_IMPORTED;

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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct SessionAccountingEntry {
    pub referenced_bytes: u64,
    pub reclaimable_bytes: u64,
    pub artifact_bytes: u64,
    pub artifact_count: u64,
    pub imported: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct AccountingTotals {
    pub total_session_unique_bytes: u64,
    pub shared_content_bytes: u64,
    pub artifact_unique_bytes: u64,
    pub imported_snapshot_unique_bytes: u64,
}

/// Exact ordered key set of the tiny `WITHOUT ROWID` `agent_executor_profile_contents`
/// table (typically 0-20 rows; snapshot `WITHOUT ROWID` tables are already covered by
/// `update_hook` on `agent_history_snapshots` / `agent_history_snapshot_imports`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct ExecutorProfilePins(Vec<(String, i64, i64)>);

/// In-memory ownership tracker enabling exact O(changed CIDs) differential updates
/// driven by `RootStore::storage_changes_since()`.
pub struct AgentStorageTracker {
    ledger: ChunkedContentLedger,
    sessions: SessionTable,
    session_accounting: HashMap<String, SessionAccountingEntry>,
    totals: AccountingTotals,
    /// Maps `agent_session_values.rowid -> value_content_id` so UPSERT overwrites
    /// (`store(key, value)`) recompute both old and new CIDs without a full rescan.
    session_value_cids: HashMap<i64, i64>,
    executor_profile_pins: ExecutorProfilePins,
}

pub async fn inspect(data: &DataWriter) -> Result<AgentStorageSummary, StoreError> {
    let (summary, _tracker) = inspect_with_tracker(data).await?;
    Ok(summary)
}

/// Full storage scan using a sparse chunked ledger; returns both the live summary and
/// an in-memory tracker that subsequent calls can advance differentially per changed CID.
pub async fn inspect_with_tracker(
    data: &DataWriter,
) -> Result<(AgentStorageSummary, AgentStorageTracker), StoreError> {
    data.query(InspectAgentStorageFull).await
}

/// Apply exact per-CID differential updates from `RootStore::storage_changes_since()` to
/// an in-memory tracker. Returns `Ok(None)` whenever a full rescan is required.
pub async fn refresh_tracker(
    data: &DataWriter,
    tracker: AgentStorageTracker,
    changes: StorageChangesSince,
) -> Result<Option<(AgentStorageSummary, AgentStorageTracker)>, StoreError> {
    if matches!(changes, StorageChangesSince::RequiresFullRescan { .. }) {
        return Ok(None);
    }
    data.query(RefreshAgentStorageDelta { tracker, changes })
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
                   WHERE ar.session = s.id AND ar.terminal IS NULL AND ar.realtime=0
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

fn read_executor_profile_pins(conn: &Connection) -> ExecutorProfilePins {
    let mut rows_out = Vec::new();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT profile_key, revision, content_id
         FROM agent_executor_profile_contents
         ORDER BY profile_key, revision, content_id",
    ) && let Ok(mut rows) = stmt.query([])
    {
        while let Ok(Some(row)) = rows.next() {
            if let Ok(key) = row.get::<_, String>(0)
                && let Ok(rev) = row.get::<_, i64>(1)
                && let Ok(cid) = row.get::<_, i64>(2)
            {
                rows_out.push((key, rev, cid));
            }
        }
    }
    ExecutorProfilePins(rows_out)
}

fn load_working_sessions(conn: &Connection) -> Result<HashSet<String>, StoreError> {
    let mut working_sessions = HashSet::new();
    let mut stmt = conn
        .prepare("SELECT DISTINCT session FROM agent_runs WHERE terminal IS NULL AND realtime=0")?;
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

fn load_cold_archive_bytes(conn: &Connection) -> Result<HashMap<String, u64>, StoreError> {
    let mut map = HashMap::new();
    let has_table: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='agent_session_archives')",
        [],
        |r| r.get(0),
    )?;
    if !has_table {
        return Ok(map);
    }
    let mut stmt = conn.prepare_cached(
        "SELECT session, COALESCE(SUM(compressed_bytes), 0) FROM agent_session_archives GROUP BY session",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let session: String = row.get(0)?;
        let bytes = u64::try_from(row.get::<_, i64>(1)?.max(0)).unwrap_or(0);
        if bytes > 0 {
            map.insert(session, bytes);
        }
    }
    Ok(map)
}

fn assemble_session_entries(
    raw_sessions: Vec<RawSession>,
    working_sessions: &HashSet<String>,
    accounting: &HashMap<String, SessionAccountingEntry>,
    archive_bytes: &HashMap<String, u64>,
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
        let archived_extra = archive_bytes.get(&raw.id).copied().unwrap_or(0);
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
            referenced_bytes: acc
                .map_or(0, |a| a.referenced_bytes)
                .saturating_add(archived_extra),
            reclaimable_bytes: acc
                .map_or(0, |a| a.reclaimable_bytes)
                .saturating_add(archived_extra),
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

#[derive(Clone, Copy, PartialEq, Eq)]
struct OwnerSlot(u32);

impl OwnerSlot {
    const EMPTY: Self = Self(UNOWNED);

    #[inline]
    fn owner(self) -> u32 {
        self.0 & OWNER_MASK
    }

    #[inline]
    fn flags(self) -> u8 {
        (self.0 >> OWNER_BITS) as u8
    }

    #[inline]
    fn set_owner(&mut self, owner: u32) {
        debug_assert!(owner <= OWNER_MASK);
        self.0 = (self.0 & !OWNER_MASK) | (owner & OWNER_MASK);
    }

    #[inline]
    fn add_flags(&mut self, flags: u8) {
        debug_assert!(flags & !FLAGS_MASK == 0);
        self.0 |= ((flags & FLAGS_MASK) as u32) << OWNER_BITS;
    }

    #[inline]
    fn is_empty(self) -> bool {
        self.0 == UNOWNED
    }
}

enum ArtifactOwner {
    Single(u32),
    Shared(Vec<u32>),
}

// Exact 16 KiB power-of-two chunk avoids macOS xzone_malloc 16 KiB-quantum rounding waste.
struct LedgerChunk {
    sizes: [u32; CHUNK_SIZE],
    owners: [OwnerSlot; CHUNK_SIZE],
}

const _: () = assert!(std::mem::size_of::<LedgerChunk>() == 16 * 1024);

impl LedgerChunk {
    fn new_boxed() -> Box<Self> {
        Box::new(Self {
            sizes: [0u32; CHUNK_SIZE],
            owners: [OwnerSlot::EMPTY; CHUNK_SIZE],
        })
    }
}

#[derive(Default)]
struct ChunkedContentLedger {
    chunks: HashMap<u64, Box<LedgerChunk>>,
    large_sizes: HashMap<i64, u64>,
    shared_sessions: HashMap<i64, Vec<u32>>,
    artifact_owners: HashMap<i64, ArtifactOwner>,
}

impl ChunkedContentLedger {
    #[inline]
    fn split(cid: i64) -> Option<(u64, usize)> {
        if cid < 0 {
            return None;
        }
        let u = cid as u64;
        Some((u >> CHUNK_SHIFT, (u as usize) & CHUNK_MASK))
    }

    #[inline]
    fn chunk_mut(&mut self, chunk_key: u64) -> &mut LedgerChunk {
        self.chunks
            .entry(chunk_key)
            .or_insert_with(LedgerChunk::new_boxed)
    }

    #[inline]
    fn set_size(&mut self, cid: i64, len: u64) {
        let Some((ck, slot)) = Self::split(cid) else {
            return;
        };
        let chunk = self.chunk_mut(ck);
        if let Ok(small) = u32::try_from(len) {
            chunk.sizes[slot] = small;
            if small != u32::MAX {
                self.large_sizes.remove(&cid);
            }
        } else {
            chunk.sizes[slot] = u32::MAX;
            self.large_sizes.insert(cid, len);
        }
    }

    #[inline]
    fn size_of_slot(&self, cid: i64, raw_size: u32) -> u64 {
        if raw_size == u32::MAX {
            self.large_sizes
                .get(&cid)
                .copied()
                .unwrap_or(u32::MAX as u64)
        } else {
            raw_size as u64
        }
    }

    #[inline]
    fn size_of_cid(&self, cid: i64) -> u64 {
        let Some((ck, slot)) = Self::split(cid) else {
            return 0;
        };
        let Some(chunk) = self.chunks.get(&ck) else {
            return 0;
        };
        self.size_of_slot(cid, chunk.sizes[slot])
    }

    #[inline]
    fn mark_flag(&mut self, cid: i64, flag: u8) {
        let Some((ck, slot)) = Self::split(cid) else {
            return;
        };
        self.chunk_mut(ck).owners[slot].add_flags(flag);
    }

    #[inline]
    fn record_session_ref(&mut self, sid_idx: u32, cid: i64) {
        let Some((ck, slot)) = Self::split(cid) else {
            return;
        };
        let owner_slot = &mut self.chunk_mut(ck).owners[slot];
        let cur = owner_slot.owner();
        if cur == UNOWNED {
            owner_slot.set_owner(sid_idx);
        } else if cur == sid_idx {
            // Fast path: duplicate reference within the same session.
        } else if cur != SHARED {
            owner_slot.set_owner(SHARED);
            self.shared_sessions.insert(cid, vec![cur, sid_idx]);
        } else if let Some(list) = self.shared_sessions.get_mut(&cid)
            && !list.contains(&sid_idx)
        {
            list.push(sid_idx);
        }
    }

    #[inline]
    fn record_artifact_ref(&mut self, sid_idx: u32, cid: i64) {
        if cid < 0 {
            return;
        }
        match self.artifact_owners.entry(cid) {
            std::collections::hash_map::Entry::Vacant(slot) => {
                slot.insert(ArtifactOwner::Single(sid_idx));
            }
            std::collections::hash_map::Entry::Occupied(mut slot) => match slot.get_mut() {
                ArtifactOwner::Single(existing) if *existing == sid_idx => {}
                ArtifactOwner::Single(existing) => {
                    let first = *existing;
                    *slot.get_mut() = ArtifactOwner::Shared(vec![first, sid_idx]);
                }
                ArtifactOwner::Shared(list) => {
                    if !list.contains(&sid_idx) {
                        list.push(sid_idx);
                    }
                }
            },
        }
    }

    /// Subtract the current contribution of `cid` from `accounting` and `totals` and clear its slot.
    fn clear_and_subtract_cid(
        &mut self,
        cid: i64,
        sessions: &SessionTable,
        accounting: &mut HashMap<String, SessionAccountingEntry>,
        totals: &mut AccountingTotals,
    ) {
        let prev_art = self.artifact_owners.remove(&cid);
        let Some((ck, slot)) = Self::split(cid) else {
            return;
        };
        let Some(chunk) = self.chunks.get_mut(&ck) else {
            return;
        };
        let raw_size = chunk.sizes[slot];
        let owner_slot = chunk.owners[slot];
        let owner = owner_slot.owner();
        let flag = owner_slot.flags();
        let len = if raw_size == u32::MAX {
            self.large_sizes.remove(&cid).unwrap_or(u32::MAX as u64)
        } else {
            raw_size as u64
        };
        let prev_shared = self.shared_sessions.remove(&cid);

        chunk.sizes[slot] = 0;
        chunk.owners[slot] = OwnerSlot::EMPTY;

        if owner != UNOWNED {
            let is_external = (flag & FLAG_EXTERNAL) != 0;
            let is_retained = (flag & FLAG_RETAINED_SNAPSHOT) != 0;
            if !is_external {
                totals.total_session_unique_bytes =
                    totals.total_session_unique_bytes.saturating_sub(len);
            }
            if owner != SHARED {
                if let Some(sid) = sessions.ids.get(owner as usize)
                    && let Some(entry) = accounting.get_mut(sid)
                {
                    entry.referenced_bytes = entry.referenced_bytes.saturating_sub(len);
                    if !is_external && !is_retained {
                        entry.reclaimable_bytes = entry.reclaimable_bytes.saturating_sub(len);
                    }
                }
                if is_external || is_retained {
                    totals.shared_content_bytes = totals.shared_content_bytes.saturating_sub(len);
                }
            } else {
                totals.shared_content_bytes = totals.shared_content_bytes.saturating_sub(len);
                if let Some(list) = prev_shared {
                    for s in list {
                        if let Some(sid) = sessions.ids.get(s as usize)
                            && let Some(entry) = accounting.get_mut(sid)
                        {
                            entry.referenced_bytes = entry.referenced_bytes.saturating_sub(len);
                        }
                    }
                }
            }
        }

        if let Some(art_owner) = prev_art {
            totals.artifact_unique_bytes = totals.artifact_unique_bytes.saturating_sub(len);
            match art_owner {
                ArtifactOwner::Single(s) => {
                    if let Some(sid) = sessions.ids.get(s as usize)
                        && let Some(entry) = accounting.get_mut(sid)
                    {
                        entry.artifact_bytes = entry.artifact_bytes.saturating_sub(len);
                    }
                }
                ArtifactOwner::Shared(list) => {
                    for s in list {
                        if let Some(sid) = sessions.ids.get(s as usize)
                            && let Some(entry) = accounting.get_mut(sid)
                        {
                            entry.artifact_bytes = entry.artifact_bytes.saturating_sub(len);
                        }
                    }
                }
            }
        }

        if (flag & FLAG_IMPORTED) != 0 {
            totals.imported_snapshot_unique_bytes =
                totals.imported_snapshot_unique_bytes.saturating_sub(len);
        }
    }

    /// Add the contribution of `cid` (already written into its slot) into `accounting` and `totals`.
    fn add_cid_contribution(
        &self,
        cid: i64,
        sessions: &SessionTable,
        accounting: &mut HashMap<String, SessionAccountingEntry>,
        totals: &mut AccountingTotals,
    ) {
        let Some((ck, slot)) = Self::split(cid) else {
            return;
        };
        let Some(chunk) = self.chunks.get(&ck) else {
            return;
        };
        let len = self.size_of_slot(cid, chunk.sizes[slot]);
        let owner_slot = chunk.owners[slot];
        let owner = owner_slot.owner();
        let flag = owner_slot.flags();

        if owner != UNOWNED {
            let is_external = (flag & FLAG_EXTERNAL) != 0;
            let is_retained = (flag & FLAG_RETAINED_SNAPSHOT) != 0;
            if !is_external {
                totals.total_session_unique_bytes =
                    totals.total_session_unique_bytes.saturating_add(len);
            }
            if owner != SHARED {
                if let Some(sid) = sessions.ids.get(owner as usize) {
                    let entry = accounting.entry(sid.clone()).or_default();
                    entry.referenced_bytes = entry.referenced_bytes.saturating_add(len);
                    if !is_external && !is_retained {
                        entry.reclaimable_bytes = entry.reclaimable_bytes.saturating_add(len);
                    }
                }
                if is_external || is_retained {
                    totals.shared_content_bytes = totals.shared_content_bytes.saturating_add(len);
                }
            } else {
                totals.shared_content_bytes = totals.shared_content_bytes.saturating_add(len);
                if let Some(list) = self.shared_sessions.get(&cid) {
                    for &s in list {
                        if let Some(sid) = sessions.ids.get(s as usize) {
                            let entry = accounting.entry(sid.clone()).or_default();
                            entry.referenced_bytes = entry.referenced_bytes.saturating_add(len);
                        }
                    }
                }
            }
        }

        if let Some(art_owner) = self.artifact_owners.get(&cid) {
            totals.artifact_unique_bytes = totals.artifact_unique_bytes.saturating_add(len);
            match art_owner {
                ArtifactOwner::Single(s) => {
                    if let Some(sid) = sessions.ids.get(*s as usize) {
                        let entry = accounting.entry(sid.clone()).or_default();
                        entry.artifact_bytes = entry.artifact_bytes.saturating_add(len);
                    }
                }
                ArtifactOwner::Shared(list) => {
                    for &s in list {
                        if let Some(sid) = sessions.ids.get(s as usize) {
                            let entry = accounting.entry(sid.clone()).or_default();
                            entry.artifact_bytes = entry.artifact_bytes.saturating_add(len);
                        }
                    }
                }
            }
        }

        if (flag & FLAG_IMPORTED) != 0 {
            totals.imported_snapshot_unique_bytes =
                totals.imported_snapshot_unique_bytes.saturating_add(len);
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
            assert!(
                idx < SHARED,
                "session table index exceeded 29-bit owner slot capacity"
            );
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
        assert!(
            idx < SHARED,
            "session table index exceeded 29-bit owner slot capacity"
        );
        let owned = sid.to_owned();
        self.ids.push(owned.clone());
        self.index.insert(owned, idx);
        idx
    }
}

fn finalize_chunked_ledger(
    ledger: &ChunkedContentLedger,
    sessions: &SessionTable,
    artifact_counts: &[u64],
    imported_flags: &[bool],
) -> (HashMap<String, SessionAccountingEntry>, AccountingTotals) {
    let n = sessions.ids.len();
    let mut referenced = vec![0u64; n];
    let mut reclaimable = vec![0u64; n];
    let mut artifact_bytes = vec![0u64; n];
    let mut totals = AccountingTotals::default();

    for (&ck, chunk) in &ledger.chunks {
        let base_cid = (ck << CHUNK_SHIFT) as i64;
        for slot in 0..CHUNK_SIZE {
            let owner_slot = chunk.owners[slot];
            if owner_slot.is_empty() {
                continue;
            }
            let owner = owner_slot.owner();
            let flag = owner_slot.flags();
            let cid = base_cid + slot as i64;
            let len = ledger.size_of_slot(cid, chunk.sizes[slot]);

            if owner != UNOWNED {
                let is_external = (flag & FLAG_EXTERNAL) != 0;
                let is_retained = (flag & FLAG_RETAINED_SNAPSHOT) != 0;
                if !is_external {
                    totals.total_session_unique_bytes =
                        totals.total_session_unique_bytes.saturating_add(len);
                }
                if owner != SHARED {
                    let s = owner as usize;
                    referenced[s] = referenced[s].saturating_add(len);
                    if !is_external && !is_retained {
                        reclaimable[s] = reclaimable[s].saturating_add(len);
                    } else {
                        totals.shared_content_bytes =
                            totals.shared_content_bytes.saturating_add(len);
                    }
                } else {
                    totals.shared_content_bytes = totals.shared_content_bytes.saturating_add(len);
                    if let Some(list) = ledger.shared_sessions.get(&cid) {
                        for &s in list {
                            let s = s as usize;
                            referenced[s] = referenced[s].saturating_add(len);
                        }
                    }
                }
            }

            if (flag & FLAG_IMPORTED) != 0 {
                totals.imported_snapshot_unique_bytes =
                    totals.imported_snapshot_unique_bytes.saturating_add(len);
            }
        }
    }

    for (&cid, art_owner) in &ledger.artifact_owners {
        let len = ledger.size_of_cid(cid);
        totals.artifact_unique_bytes = totals.artifact_unique_bytes.saturating_add(len);
        match art_owner {
            ArtifactOwner::Single(s) => {
                let s = *s as usize;
                artifact_bytes[s] = artifact_bytes[s].saturating_add(len);
            }
            ArtifactOwner::Shared(list) => {
                for &s in list {
                    let s = s as usize;
                    artifact_bytes[s] = artifact_bytes[s].saturating_add(len);
                }
            }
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

    (session_accounting, totals)
}

struct InspectAgentStorageFull;

impl Query for InspectAgentStorageFull {
    type Output = (AgentStorageSummary, AgentStorageTracker);

    fn execute(self, conn: &Connection) -> Result<Self::Output, StoreError> {
        let executor_profile_pins = read_executor_profile_pins(conn);
        let working_sessions = load_working_sessions(conn)?;
        let raw_sessions = load_visible_sessions(conn)?;
        let mut sessions = SessionTable::new(&raw_sessions);
        let mut ledger = ChunkedContentLedger::default();

        // 1. Load compressed payload sizes from the compact side table (~10 B/row, id-ordered)
        //    into sparse 2048-ID chunks.
        {
            let mut stmt = conn.prepare("SELECT id, payload_bytes FROM content_payload_sizes")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let id: i64 = row.get(0)?;
                let len: i64 = row.get(1)?;
                ledger.set_size(id, len.max(0) as u64);
            }
        }

        // 2. Non-session external content pins (packages, operations, executor profiles).
        for sql in [
            "SELECT content_id FROM application_package_files",
            "SELECT outcome_content_id FROM application_operations WHERE outcome_content_id IS NOT NULL",
            "SELECT content_id FROM agent_executor_profile_contents",
        ] {
            if let Ok(mut stmt) = conn.prepare(sql)
                && let Ok(mut rows) = stmt.query([])
            {
                while let Ok(Some(row)) = rows.next() {
                    if let Ok(cid) = row.get::<_, i64>(0) {
                        ledger.mark_flag(cid, FLAG_EXTERNAL);
                    }
                }
            }
        }

        // 3. Build compact run -> session_idx lookup once (avoids 8M-row SQL JOINs & String clones).
        let mut run_to_session: HashMap<String, u32> = HashMap::new();
        {
            let mut stmt =
                conn.prepare("SELECT run, session, spec_content_id FROM agent_run_specs")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let run: String = row.get(0)?;
                let sid_str = row.get_ref(1)?.as_str().unwrap_or_default();
                let cid: i64 = row.get(2)?;
                let s_idx = sessions.intern_str(sid_str);
                run_to_session.insert(run, s_idx);
                ledger.record_session_ref(s_idx, cid);
            }
        }

        // 4. Run-scoped large tables: single-table scans with zero-copy &str run lookup.
        for (sql, is_artifact) in [
            ("SELECT run, content_id FROM agent_request_specs", false),
            ("SELECT run, content_id FROM agent_answer_parts", false),
            ("SELECT run, body_content_id FROM agent_facts", false),
            ("SELECT run, content_id FROM agent_content_pins", false),
            (
                "SELECT run, content_id FROM agent_history_content_refs",
                true,
            ),
            (
                "SELECT run, descriptor_content_id FROM agent_external_steering",
                false,
            ),
        ] {
            if let Ok(mut stmt) = conn.prepare(sql)
                && let Ok(mut rows) = stmt.query([])
            {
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

        // 5. Session-scoped tables (plus cell -> session map for standalone cell pins).
        let mut cell_to_session: HashMap<String, u32> = HashMap::new();
        if let Ok(mut stmt) =
            conn.prepare("SELECT cell, session, body_content_id FROM agent_standalone_cell_events")
            && let Ok(mut rows) = stmt.query([])
        {
            while let Ok(Some(row)) = rows.next() {
                let Ok(cell) = row.get::<_, String>(0) else {
                    continue;
                };
                let Ok(sid_str) = row.get_ref(1).and_then(|v| Ok(v.as_str()?)) else {
                    continue;
                };
                let Ok(cid) = row.get::<_, i64>(2) else {
                    continue;
                };
                let s_idx = sessions.intern_str(sid_str);
                cell_to_session.insert(cell, s_idx);
                ledger.record_session_ref(s_idx, cid);
            }
        }
        if !cell_to_session.is_empty()
            && let Ok(mut stmt) =
                conn.prepare("SELECT cell, content_id FROM agent_standalone_cell_pins")
            && let Ok(mut rows) = stmt.query([])
        {
            while let Ok(Some(row)) = rows.next() {
                let Ok(cell_str) = row.get_ref(0).and_then(|v| Ok(v.as_str()?)) else {
                    continue;
                };
                let Ok(cid) = row.get::<_, i64>(1) else {
                    continue;
                };
                if let Some(&s_idx) = cell_to_session.get(cell_str) {
                    ledger.record_session_ref(s_idx, cid);
                }
            }
        }

        let mut session_value_cids: HashMap<i64, i64> = HashMap::new();
        if let Ok(mut stmt) =
            conn.prepare("SELECT rowid, session, value_content_id FROM agent_session_values")
            && let Ok(mut rows) = stmt.query([])
        {
            while let Ok(Some(row)) = rows.next() {
                if let Ok(rowid) = row.get::<_, i64>(0)
                    && let Ok(sid_str) = row.get_ref(1).and_then(|v| Ok(v.as_str()?))
                    && let Ok(cid) = row.get::<_, i64>(2)
                {
                    let s_idx = sessions.intern_str(sid_str);
                    session_value_cids.insert(rowid, cid);
                    ledger.record_session_ref(s_idx, cid);
                }
            }
        }

        for sql in [
            "SELECT session, body_content_id FROM agent_queue_events",
            "SELECT a.session,p.content_id FROM agent_archive_content_pins p JOIN agent_session_archives a USING(namespace_id)",
            "SELECT session, content_id FROM agent_queue_content_pins",
            "SELECT session, content_id FROM agent_cell_notifications",
            "SELECT session, spec_content_id FROM agent_usage_aux_specs",
            "SELECT s.session, e.body_content_id FROM agent_usage_aux_events e JOIN agent_usage_aux_specs s ON s.request = e.request",
        ] {
            if let Ok(mut stmt) = conn.prepare(sql)
                && let Ok(mut rows) = stmt.query([])
            {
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

        // 6. Artifacts & artifact registrations.
        let mut artifact_counts: Vec<u64> = vec![0; sessions.ids.len()];
        {
            let mut stmt = conn.prepare("SELECT session, content_id FROM agent_artifacts")?;
            let mut rows = stmt.query([])?;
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
            let mut stmt = conn.prepare(
                "SELECT session, body_content_id, content_id, provenance_content_id
                 FROM agent_session_artifact_registrations",
            )?;
            let mut rows = stmt.query([])?;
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
        for sql in [
            "SELECT session, manifest_content_id FROM agent_history_snapshots",
            "SELECT s.session, p.content_id FROM agent_history_snapshot_pins p JOIN agent_history_snapshots s ON s.snapshot = p.snapshot",
            "SELECT s.session, r.content_id FROM agent_history_snapshot_run_refs r JOIN agent_history_snapshots s ON s.snapshot = r.snapshot",
            "SELECT session, manifest_content_id FROM agent_history_snapshot_imports",
        ] {
            if let Ok(mut stmt) = conn.prepare(sql)
                && let Ok(mut rows) = stmt.query([])
            {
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

        let (session_accounting, totals) =
            finalize_chunked_ledger(&ledger, &sessions, &artifact_counts, &imported_flags);
        let archive_bytes = load_cold_archive_bytes(conn)?;
        let archive_total: u64 = archive_bytes.values().copied().sum();
        let session_entries = assemble_session_entries(
            raw_sessions,
            &working_sessions,
            &session_accounting,
            &archive_bytes,
        );
        let memory_entry_count: u64 =
            conn.query_row("SELECT COUNT(*) FROM baka_memories", [], |row| {
                row.get::<_, i64>(0)
            })? as u64;
        let worktree_usage = load_worktree_usage(conn)?;

        let summary = AgentStorageSummary {
            sessions: session_entries,
            total_session_unique_bytes: totals
                .total_session_unique_bytes
                .saturating_add(archive_total),
            shared_content_bytes: totals.shared_content_bytes,
            artifact_unique_bytes: totals.artifact_unique_bytes,
            imported_snapshot_unique_bytes: totals.imported_snapshot_unique_bytes,
            memory_entry_count,
            worktree_usage,
        };
        let tracker = AgentStorageTracker {
            ledger,
            sessions,
            session_accounting,
            totals,
            session_value_cids,
            executor_profile_pins,
        };
        Ok((summary, tracker))
    }
}

/// Resolve newly inserted reference rowids to their exact `content_id`(s) via O(log N) rowid lookups.
fn resolve_inserted_ref_cids(
    conn: &Connection,
    table: StorageRefTable,
    rowid: i64,
    session_value_cids: &mut HashMap<i64, i64>,
    affected_cids: &mut BTreeSet<i64>,
    affected_artifact_sessions: &mut HashSet<String>,
    affected_imported_sessions: &mut HashSet<String>,
) {
    let single_cid = |sql: &str, out: &mut BTreeSet<i64>| {
        if let Ok(Some(cid)) = conn
            .query_row(sql, [rowid], |r| r.get::<_, Option<i64>>(0))
            .optional()
            && let Some(cid) = cid
        {
            out.insert(cid);
        }
    };
    match table {
        StorageRefTable::AgentRunSpecs => {
            single_cid("SELECT spec_content_id FROM agent_run_specs WHERE rowid = ?1", affected_cids);
        }
        StorageRefTable::AgentRequestSpecs => {
            single_cid("SELECT content_id FROM agent_request_specs WHERE rowid = ?1", affected_cids);
        }
        StorageRefTable::AgentAnswerParts => {
            single_cid("SELECT content_id FROM agent_answer_parts WHERE rowid = ?1", affected_cids);
        }
        StorageRefTable::AgentFacts => {
            single_cid("SELECT body_content_id FROM agent_facts WHERE rowid = ?1", affected_cids);
        }
        StorageRefTable::AgentContentPins => {
            single_cid("SELECT content_id FROM agent_content_pins WHERE rowid = ?1", affected_cids);
        }
        StorageRefTable::AgentHistoryContentRefs => {
            single_cid("SELECT content_id FROM agent_history_content_refs WHERE rowid = ?1", affected_cids);
        }
        StorageRefTable::AgentQueueEvents => {
            single_cid("SELECT body_content_id FROM agent_queue_events WHERE rowid = ?1", affected_cids);
        }
        StorageRefTable::AgentArchiveContentPins => {
            single_cid("SELECT content_id FROM agent_archive_content_pins WHERE rowid = ?1", affected_cids);
        }
        StorageRefTable::AgentQueueContentPins => {
            single_cid("SELECT content_id FROM agent_queue_content_pins WHERE rowid = ?1", affected_cids);
        }
        StorageRefTable::AgentStandaloneCellEvents => {
            single_cid("SELECT body_content_id FROM agent_standalone_cell_events WHERE rowid = ?1", affected_cids);
        }
        StorageRefTable::AgentStandaloneCellPins => {
            single_cid("SELECT content_id FROM agent_standalone_cell_pins WHERE rowid = ?1", affected_cids);
        }
        StorageRefTable::AgentSessionValues => {
            if let Some(old_cid) = session_value_cids.get(&rowid).copied() {
                affected_cids.insert(old_cid);
            }
            if let Ok(Some(new_cid)) = conn
                .query_row(
                    "SELECT value_content_id FROM agent_session_values WHERE rowid = ?1",
                    [rowid],
                    |r| r.get::<_, i64>(0),
                )
                .optional()
            {
                session_value_cids.insert(rowid, new_cid);
                affected_cids.insert(new_cid);
            }
        }
        StorageRefTable::AgentCellNotifications => {
            single_cid("SELECT content_id FROM agent_cell_notifications WHERE rowid = ?1", affected_cids);
        }
        StorageRefTable::AgentUsageAuxSpecs => {
            single_cid("SELECT spec_content_id FROM agent_usage_aux_specs WHERE rowid = ?1", affected_cids);
        }
        StorageRefTable::AgentUsageAuxEvents => {
            single_cid("SELECT body_content_id FROM agent_usage_aux_events WHERE rowid = ?1", affected_cids);
        }
        StorageRefTable::AgentExternalSteering => {
            single_cid("SELECT descriptor_content_id FROM agent_external_steering WHERE rowid = ?1", affected_cids);
        }
        StorageRefTable::AgentArtifacts => {
            if let Ok(Some((sid, cid))) = conn
                .query_row(
                    "SELECT session, content_id FROM agent_artifacts WHERE rowid = ?1",
                    [rowid],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
                )
                .optional()
            {
                affected_cids.insert(cid);
                affected_artifact_sessions.insert(sid);
            }
        }
        StorageRefTable::AgentSessionArtifactRegistrations => {
            if let Ok(Some((body_cid, cid, prov_cid))) = conn
                .query_row(
                    "SELECT body_content_id, content_id, provenance_content_id
                     FROM agent_session_artifact_registrations WHERE rowid = ?1",
                    [rowid],
                    |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, Option<i64>>(2)?)),
                )
                .optional()
            {
                affected_cids.insert(body_cid);
                affected_cids.insert(cid);
                if let Some(p) = prov_cid {
                    affected_cids.insert(p);
                }
            }
        }
        StorageRefTable::AgentHistorySnapshots => {
            if let Ok(Some((sid, cid))) = conn
                .query_row(
                    "SELECT session, manifest_content_id FROM agent_history_snapshots WHERE rowid = ?1",
                    [rowid],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
                )
                .optional()
            {
                affected_cids.insert(cid);
                affected_imported_sessions.insert(sid);
            }
        }
        StorageRefTable::AgentHistorySnapshotImports => {
            if let Ok(Some((sid, cid))) = conn
                .query_row(
                    "SELECT session, manifest_content_id FROM agent_history_snapshot_imports WHERE rowid = ?1",
                    [rowid],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
                )
                .optional()
            {
                affected_cids.insert(cid);
                affected_imported_sessions.insert(sid);
            }
        }
        StorageRefTable::ApplicationPackageFiles => {
            single_cid("SELECT content_id FROM application_package_files WHERE rowid = ?1", affected_cids);
        }
        StorageRefTable::ApplicationOperations => {
            single_cid(
                "SELECT outcome_content_id FROM application_operations WHERE rowid = ?1",
                affected_cids,
            );
        }
    }
}

/// Recompute the exact authoritative ownership & size of a single `cid` using indexed
/// `WHERE content_id = ?1` point lookups (zero full-table scans).
fn recompute_single_cid(
    conn: &Connection,
    cid: i64,
    tracker: &mut AgentStorageTracker,
) -> Result<(), StoreError> {
    tracker.ledger.clear_and_subtract_cid(
        cid,
        &tracker.sessions,
        &mut tracker.session_accounting,
        &mut tracker.totals,
    );

    let Some(payload_len) = conn
        .query_row(
            "SELECT payload_bytes FROM content_payload_sizes WHERE id = ?1",
            [cid],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
    else {
        // Content row was deleted: old contribution already subtracted above.
        return Ok(());
    };
    let len = payload_len.max(0) as u64;
    tracker.ledger.set_size(cid, len);

    // 1. External pins (all indexed on content_id).
    for sql in [
        "SELECT 1 FROM application_package_files WHERE content_id = ?1 LIMIT 1",
        "SELECT 1 FROM application_operations WHERE outcome_content_id = ?1 LIMIT 1",
        "SELECT 1 FROM agent_executor_profile_contents WHERE content_id = ?1 LIMIT 1",
    ] {
        if conn
            .query_row(sql, [cid], |r| r.get::<_, i64>(0))
            .optional()
            .ok()
            .flatten()
            .is_some()
        {
            tracker.ledger.mark_flag(cid, FLAG_EXTERNAL);
            break;
        }
    }

    // 2. Run-scoped tables: lookup by content_id index, resolve session via PK on agent_run_specs.
    for (sql, is_artifact) in [
        (
            "SELECT session FROM agent_run_specs WHERE spec_content_id = ?1",
            false,
        ),
        (
            "SELECT r.session FROM agent_request_specs t JOIN agent_run_specs r ON r.run = t.run WHERE t.content_id = ?1",
            false,
        ),
        (
            "SELECT r.session FROM agent_answer_parts t JOIN agent_run_specs r ON r.run = t.run WHERE t.content_id = ?1",
            false,
        ),
        (
            "SELECT r.session FROM agent_facts t JOIN agent_run_specs r ON r.run = t.run WHERE t.body_content_id = ?1",
            false,
        ),
        (
            "SELECT r.session FROM agent_content_pins t JOIN agent_run_specs r ON r.run = t.run WHERE t.content_id = ?1",
            false,
        ),
        (
            "SELECT r.session FROM agent_history_content_refs t JOIN agent_run_specs r ON r.run = t.run WHERE t.content_id = ?1",
            true,
        ),
        (
            "SELECT r.session FROM agent_external_steering t JOIN agent_run_specs r ON r.run = t.run WHERE t.descriptor_content_id = ?1",
            false,
        ),
    ] {
        if let Ok(mut stmt) = conn.prepare(sql)
            && let Ok(mut rows) = stmt.query([cid])
        {
            while let Ok(Some(row)) = rows.next() {
                if let Ok(sid_str) = row.get_ref(0).and_then(|v| Ok(v.as_str()?)) {
                    let s_idx = tracker.sessions.intern_str(sid_str);
                    tracker.ledger.record_session_ref(s_idx, cid);
                    if is_artifact {
                        tracker.ledger.record_artifact_ref(s_idx, cid);
                    }
                }
            }
        }
    }

    // 3. Session-scoped tables (all indexed on content_id).
    for sql in [
        "SELECT session FROM agent_queue_events WHERE body_content_id = ?1",
        "SELECT a.session FROM agent_archive_content_pins p JOIN agent_session_archives a USING(namespace_id) WHERE p.content_id=?1",
        "SELECT session FROM agent_queue_content_pins WHERE content_id = ?1",
        "SELECT session FROM agent_standalone_cell_events WHERE body_content_id = ?1",
        "SELECT session FROM agent_session_values WHERE value_content_id = ?1",
        "SELECT session FROM agent_cell_notifications WHERE content_id = ?1",
        "SELECT session FROM agent_usage_aux_specs WHERE spec_content_id = ?1",
        "SELECT s.session FROM agent_usage_aux_events e JOIN agent_usage_aux_specs s ON s.request = e.request WHERE e.body_content_id = ?1",
    ] {
        if let Ok(mut stmt) = conn.prepare(sql)
            && let Ok(mut rows) = stmt.query([cid])
        {
            while let Ok(Some(row)) = rows.next() {
                if let Ok(sid_str) = row.get_ref(0).and_then(|v| Ok(v.as_str()?)) {
                    let s_idx = tracker.sessions.intern_str(sid_str);
                    tracker.ledger.record_session_ref(s_idx, cid);
                }
            }
        }
    }

    // Resolve standalone cell pin owners via agent_cells(cell PRIMARY KEY, session)
    // in O(log N) instead of scanning agent_standalone_cell_events.
    if let Ok(mut pin_stmt) = conn.prepare(
        "SELECT c.session
         FROM agent_standalone_cell_pins p
         JOIN agent_cells c ON c.cell = p.cell
         WHERE p.content_id = ?1",
    ) && let Ok(mut pin_rows) = pin_stmt.query([cid])
    {
        while let Ok(Some(row)) = pin_rows.next() {
            if let Ok(sid_str) = row.get_ref(0).and_then(|v| Ok(v.as_str()?)) {
                let s_idx = tracker.sessions.intern_str(sid_str);
                tracker.ledger.record_session_ref(s_idx, cid);
            }
        }
    }

    // 4. Artifacts & registrations.
    for (sql, is_artifact) in [
        (
            "SELECT session FROM agent_artifacts WHERE content_id = ?1",
            true,
        ),
        (
            "SELECT session FROM agent_session_artifact_registrations WHERE content_id = ?1",
            true,
        ),
        (
            "SELECT session FROM agent_session_artifact_registrations WHERE body_content_id = ?1",
            false,
        ),
        (
            "SELECT session FROM agent_session_artifact_registrations WHERE provenance_content_id = ?1",
            false,
        ),
    ] {
        if let Ok(mut stmt) = conn.prepare(sql)
            && let Ok(mut rows) = stmt.query([cid])
        {
            while let Ok(Some(row)) = rows.next() {
                if let Ok(sid_str) = row.get_ref(0).and_then(|v| Ok(v.as_str()?)) {
                    let s_idx = tracker.sessions.intern_str(sid_str);
                    tracker.ledger.record_session_ref(s_idx, cid);
                    if is_artifact {
                        tracker.ledger.record_artifact_ref(s_idx, cid);
                    }
                }
            }
        }
    }

    // 5. Imported history snapshots.
    for sql in [
        "SELECT session FROM agent_history_snapshots WHERE manifest_content_id = ?1",
        "SELECT s.session FROM agent_history_snapshot_pins p JOIN agent_history_snapshots s ON s.snapshot = p.snapshot WHERE p.content_id = ?1",
        "SELECT s.session FROM agent_history_snapshot_run_refs r JOIN agent_history_snapshots s ON s.snapshot = r.snapshot WHERE r.content_id = ?1",
        "SELECT session FROM agent_history_snapshot_imports WHERE manifest_content_id = ?1",
    ] {
        if let Ok(mut stmt) = conn.prepare(sql)
            && let Ok(mut rows) = stmt.query([cid])
        {
            while let Ok(Some(row)) = rows.next() {
                if let Ok(sid_str) = row.get_ref(0).and_then(|v| Ok(v.as_str()?)) {
                    let s_idx = tracker.sessions.intern_str(sid_str);
                    tracker
                        .ledger
                        .mark_flag(cid, FLAG_IMPORTED | FLAG_RETAINED_SNAPSHOT);
                    tracker.ledger.record_session_ref(s_idx, cid);
                    tracker
                        .session_accounting
                        .entry(sid_str.to_owned())
                        .or_default()
                        .imported = true;
                }
            }
        }
    }

    tracker.ledger.add_cid_contribution(
        cid,
        &tracker.sessions,
        &mut tracker.session_accounting,
        &mut tracker.totals,
    );
    Ok(())
}

struct RefreshAgentStorageDelta {
    tracker: AgentStorageTracker,
    changes: StorageChangesSince,
}

impl Query for RefreshAgentStorageDelta {
    type Output = Option<(AgentStorageSummary, AgentStorageTracker)>;

    fn execute(self, conn: &Connection) -> Result<Self::Output, StoreError> {
        let mut tracker = self.tracker;

        // Verify the tiny WITHOUT ROWID executor profile table (0-20 rows); snapshot WITHOUT
        // ROWID tables are already invalidated by update_hook on agent_history_snapshots/imports.
        let current_executor_pins = read_executor_profile_pins(conn);
        if current_executor_pins != tracker.executor_profile_pins {
            return Ok(None);
        }

        match self.changes {
            StorageChangesSince::RequiresFullRescan { .. } => return Ok(None),
            StorageChangesSince::Unchanged { .. } => {}
            StorageChangesSince::Delta {
                dirty_cids,
                inserted_refs,
                ..
            } => {
                let mut affected_cids: BTreeSet<i64> = dirty_cids.into_iter().collect();
                let mut affected_artifact_sessions = HashSet::new();
                let mut affected_imported_sessions = HashSet::new();
                for (table, rowid) in inserted_refs {
                    resolve_inserted_ref_cids(
                        conn,
                        table,
                        rowid,
                        &mut tracker.session_value_cids,
                        &mut affected_cids,
                        &mut affected_artifact_sessions,
                        &mut affected_imported_sessions,
                    );
                }
                if affected_cids.len() > MAX_DELTA_CIDS {
                    return Ok(None);
                }
                for cid in affected_cids {
                    recompute_single_cid(conn, cid, &mut tracker)?;
                }
                for sid in affected_artifact_sessions {
                    let count: i64 = conn.query_row(
                        "SELECT COUNT(*) FROM agent_artifacts WHERE session = ?1",
                        [sid.as_str()],
                        |r| r.get(0),
                    )?;
                    tracker
                        .session_accounting
                        .entry(sid)
                        .or_default()
                        .artifact_count = count.max(0) as u64;
                }
                for sid in affected_imported_sessions {
                    tracker.session_accounting.entry(sid).or_default().imported = true;
                }
            }
        }

        let working_sessions = load_working_sessions(conn)?;
        let raw_sessions = load_visible_sessions(conn)?;
        let archive_bytes = load_cold_archive_bytes(conn)?;
        let archive_total: u64 = archive_bytes.values().copied().sum();
        let session_entries = assemble_session_entries(
            raw_sessions,
            &working_sessions,
            &tracker.session_accounting,
            &archive_bytes,
        );
        let memory_entry_count: u64 =
            conn.query_row("SELECT COUNT(*) FROM baka_memories", [], |row| {
                row.get::<_, i64>(0)
            })? as u64;
        let worktree_usage = load_worktree_usage(conn)?;

        let summary = AgentStorageSummary {
            sessions: session_entries,
            total_session_unique_bytes: tracker
                .totals
                .total_session_unique_bytes
                .saturating_add(archive_total),
            shared_content_bytes: tracker.totals.shared_content_bytes,
            artifact_unique_bytes: tracker.totals.artifact_unique_bytes,
            imported_snapshot_unique_bytes: tracker.totals.imported_snapshot_unique_bytes,
            memory_entry_count,
            worktree_usage,
        };
        Ok(Some((summary, tracker)))
    }
}

/// Match `plugins/agent/state/src/session_catalog/query.rs` effective revision semantics:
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
    if let Some(wt) = ws.get("worktree") {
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
            "SELECT DISTINCT session FROM agent_runs WHERE terminal IS NULL AND realtime=0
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunked_ledger_packed_owner_flags_and_sparse_artifacts_round_trip() {
        let mut sessions = SessionTable::new(&[]);
        let s0 = sessions.intern_str("sess-a");
        let s1 = sessions.intern_str("sess-b");

        let mut ledger = ChunkedContentLedger::default();
        // Cross the 2048-ID chunk boundary and exercise single, shared, flagged, and large (>4 GiB) slots.
        let cid_reclaimable = 5;
        let cid_shared_art = CHUNK_SIZE as i64 + 7;
        let cid_external_large = (CHUNK_SIZE as i64) * 3 + 1;
        let cid_imported = (CHUNK_SIZE as i64) * 3 + 2;
        let cid_artifact_only = (CHUNK_SIZE as i64) * 5 + 3;
        let large_bytes: u64 = (u32::MAX as u64) + 123;

        ledger.set_size(cid_reclaimable, 100);
        ledger.record_session_ref(s0, cid_reclaimable);

        ledger.set_size(cid_shared_art, 250);
        ledger.record_session_ref(s0, cid_shared_art);
        ledger.record_session_ref(s1, cid_shared_art);
        ledger.record_artifact_ref(s0, cid_shared_art);
        ledger.record_artifact_ref(s1, cid_shared_art);

        ledger.set_size(cid_external_large, large_bytes);
        ledger.record_session_ref(s0, cid_external_large);
        ledger.mark_flag(cid_external_large, FLAG_EXTERNAL);

        ledger.set_size(cid_imported, 400);
        ledger.record_session_ref(s1, cid_imported);
        ledger.mark_flag(cid_imported, FLAG_IMPORTED | FLAG_RETAINED_SNAPSHOT);
        ledger.record_artifact_ref(s1, cid_imported);
        ledger.record_artifact_ref(s1, cid_imported);

        // Artifact-only CID without session owner, plus ignored negative / unsized CIDs.
        ledger.set_size(cid_artifact_only, 75);
        ledger.record_artifact_ref(s0, cid_artifact_only);
        ledger.record_artifact_ref(s0, -1);
        ledger.record_artifact_ref(s0, 999_999);

        let (mut accounting, mut totals) =
            finalize_chunked_ledger(&ledger, &sessions, &[2, 2], &[false, true]);
        assert_eq!(totals.total_session_unique_bytes, 100 + 250 + 400);
        assert_eq!(totals.shared_content_bytes, 250 + large_bytes + 400);
        assert_eq!(totals.artifact_unique_bytes, 250 + 400 + 75);
        assert_eq!(totals.imported_snapshot_unique_bytes, 400);
        assert_eq!(
            accounting["sess-a"].referenced_bytes,
            100 + 250 + large_bytes
        );
        assert_eq!(accounting["sess-a"].reclaimable_bytes, 100);
        assert_eq!(accounting["sess-a"].artifact_bytes, 250 + 75);
        assert_eq!(accounting["sess-b"].referenced_bytes, 250 + 400);
        assert_eq!(accounting["sess-b"].reclaimable_bytes, 0);
        assert_eq!(accounting["sess-b"].artifact_bytes, 250 + 400);

        for cid in [
            cid_reclaimable,
            cid_shared_art,
            cid_external_large,
            cid_imported,
            cid_artifact_only,
            999_999,
        ] {
            ledger.clear_and_subtract_cid(cid, &sessions, &mut accounting, &mut totals);
        }
        assert_eq!(totals, AccountingTotals::default());
        assert_eq!(accounting["sess-a"].referenced_bytes, 0);
        assert_eq!(accounting["sess-a"].reclaimable_bytes, 0);
        assert_eq!(accounting["sess-a"].artifact_bytes, 0);
        assert_eq!(accounting["sess-b"].referenced_bytes, 0);
        assert_eq!(accounting["sess-b"].artifact_bytes, 0);
        assert!(ledger.artifact_owners.is_empty());
        assert!(ledger.shared_sessions.is_empty());
        assert!(ledger.large_sizes.is_empty());

        // Re-add one artifact+session CID via delta path and confirm exact totals.
        ledger.set_size(cid_shared_art, 300);
        ledger.record_session_ref(s1, cid_shared_art);
        ledger.record_artifact_ref(s1, cid_shared_art);
        ledger.add_cid_contribution(cid_shared_art, &sessions, &mut accounting, &mut totals);
        assert_eq!(totals.total_session_unique_bytes, 300);
        assert_eq!(totals.artifact_unique_bytes, 300);
        assert_eq!(accounting["sess-b"].reclaimable_bytes, 300);
        assert_eq!(accounting["sess-b"].artifact_bytes, 300);
    }
}
