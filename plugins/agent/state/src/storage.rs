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
    /// True when any session creation or Host operation is currently unsettled.
    pub has_in_flight_creation: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AgentStorageFingerprint {
    pub contents_count: i64,
    pub contents_max_id: i64,
    pub sessions_count: i64,
    pub sessions_rev_sum: i64,
    pub sessions_max_updated: i64,
    pub retirements_count: i64,
    pub live_runs_count: i64,
    pub bindings_count: i64,
    pub bindings_epoch_sum: i64,
    pub artifacts_count: i64,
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

pub async fn inspect(data: &DataWriter) -> Result<AgentStorageSummary, StoreError> {
    data.query(InspectAgentStorage).await
}

/// Fast O(1) database state fingerprint for validating cached storage summaries across pagination/search.
pub async fn fingerprint(data: &DataWriter) -> Result<AgentStorageFingerprint, StoreError> {
    data.query(ReadAgentStorageFingerprint).await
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

struct ReadAgentStorageFingerprint;
impl Query for ReadAgentStorageFingerprint {
    type Output = AgentStorageFingerprint;
    fn execute(self, conn: &Connection) -> Result<Self::Output, StoreError> {
        let (contents_count, contents_max_id): (i64, i64) = conn.query_row(
            "SELECT COUNT(*), COALESCE(MAX(id), 0) FROM contents",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let (sessions_count, sessions_rev_sum, sessions_max_updated): (i64, i64, i64) = conn
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(revision), 0), COALESCE(MAX(max(updated_at, catalog_activity_at)), 0)
                 FROM session_control",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
        let retirements_count: i64 =
            conn.query_row("SELECT COUNT(*) FROM session_retirements", [], |r| r.get(0))?;
        let live_runs_count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM agent_runs WHERE terminal IS NULL",
            [],
            |r| r.get(0),
        )?;
        let (bindings_count, bindings_epoch_sum): (i64, i64) = conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(metadata_epoch), 0) FROM workspace_bindings",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let artifacts_count: i64 =
            conn.query_row("SELECT COUNT(*) FROM agent_artifacts", [], |r| r.get(0))?;
        Ok(AgentStorageFingerprint {
            contents_count,
            contents_max_id,
            sessions_count,
            sessions_rev_sum,
            sessions_max_updated,
            retirements_count,
            live_runs_count,
            bindings_count,
            bindings_epoch_sum,
            artifacts_count,
        })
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
               )
             ORDER BY s.updated_at ASC, s.id ASC",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?.max(0) as u64,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut targets = Vec::with_capacity(rows.len());
        for (session_id, local_rev, config_str, metadata_epoch) in rows {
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

struct InspectAgentStorage;

impl Query for InspectAgentStorage {
    type Output = AgentStorageSummary;

    fn execute(self, conn: &Connection) -> Result<Self::Output, StoreError> {
        // 1. Load compressed payload sizes for all content rows (header-only length(), no decode).
        let mut content_sizes: HashMap<i64, u64> = HashMap::new();
        {
            let mut stmt = conn.prepare("SELECT id, length(payload) FROM contents")?;
            let rows = stmt.query_map([], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)? as u64))
            })?;
            for row in rows {
                let (id, len) = row?;
                content_sizes.insert(id, len);
            }
        }

        // 2. Non-session external content pins (installed packages, operations, executor profiles).
        let mut external_pins: HashSet<i64> = HashSet::new();
        for sql in [
            "SELECT DISTINCT content_id FROM application_package_files",
            "SELECT DISTINCT outcome_content_id FROM application_operations WHERE outcome_content_id IS NOT NULL",
            "SELECT DISTINCT content_id FROM agent_executor_profile_contents",
        ] {
            if let Ok(mut stmt) = conn.prepare(sql)
                && let Ok(rows) = stmt.query_map([], |row| row.get::<_, i64>(0))
            {
                for cid in rows.flatten() {
                    external_pins.insert(cid);
                }
            }
        }

        // 3. Collect live working sessions (any non-terminal run).
        let mut working_sessions: HashSet<String> = HashSet::new();
        {
            let mut stmt =
                conn.prepare("SELECT DISTINCT session FROM agent_runs WHERE terminal IS NULL")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            for row in rows {
                working_sessions.insert(row?);
            }
        }

        // 4. Load visible sessions from session_control joined with workspace_bindings
        //    so effective revisions match changeSession CAS after workspace relocation.
        struct RawSession {
            id: String,
            revision: u64,
            created_at: u64,
            updated_at: u64,
            archived: bool,
            workspace_path: Option<String>,
            config: Value,
        }
        let mut raw_sessions = Vec::new();
        {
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
                let revision = effective_session_revision(
                    local_rev,
                    &config,
                    metadata_epoch.map(|e| e.max(0) as u64),
                );
                let workspace_path = binding_ws_json
                    .as_deref()
                    .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                    .and_then(|v| v.get("path").and_then(Value::as_str).map(ToOwned::to_owned))
                    .or_else(|| {
                        config
                            .get("workspace")
                            .and_then(|ws| ws.get("path"))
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
        }

        // 5. Gather content_id references per session across all canonical agent tables.
        let mut session_contents: HashMap<String, HashSet<i64>> = HashMap::new();
        let mut session_artifact_contents: HashMap<String, HashSet<i64>> = HashMap::new();
        let mut session_artifact_counts: HashMap<String, u64> = HashMap::new();
        let mut imported_sessions: HashSet<String> = HashSet::new();
        let mut all_artifact_cids: HashSet<i64> = HashSet::new();
        let mut all_imported_cids: HashSet<i64> = HashSet::new();

        let record_ref = |map: &mut HashMap<String, HashSet<i64>>, sid: String, cid: i64| {
            map.entry(sid).or_default().insert(cid);
        };

        // Run-scoped content references via agent_run_specs.
        for sql in [
            "SELECT session, spec_content_id FROM agent_run_specs",
            "SELECT r.session, q.content_id FROM agent_request_specs q JOIN agent_run_specs r ON r.run = q.run",
            "SELECT r.session, a.content_id FROM agent_answer_parts a JOIN agent_run_specs r ON r.run = a.run",
            "SELECT r.session, f.body_content_id FROM agent_facts f JOIN agent_run_specs r ON r.run = f.run",
            "SELECT r.session, p.content_id FROM agent_content_pins p JOIN agent_run_specs r ON r.run = p.run",
            "SELECT session, body_content_id FROM agent_queue_events",
            "SELECT session, content_id FROM agent_queue_content_pins",
            "SELECT session, body_content_id FROM agent_standalone_cell_events",
            "SELECT e.session, p.content_id FROM agent_standalone_cell_pins p JOIN agent_standalone_cell_events e ON e.cell = p.cell",
            "SELECT session, value_content_id FROM agent_session_values",
            "SELECT session, content_id FROM agent_cell_notifications",
            "SELECT session, spec_content_id FROM agent_usage_aux_specs",
            "SELECT s.session, e.body_content_id FROM agent_usage_aux_events e JOIN agent_usage_aux_specs s ON s.request = e.request",
            "SELECT session, descriptor_content_id FROM agent_external_steering",
        ] {
            if let Ok(mut stmt) = conn.prepare(sql)
                && let Ok(rows) = stmt.query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
                })
            {
                for row in rows.flatten() {
                    record_ref(&mut session_contents, row.0, row.1);
                }
            }
        }

        // Artifacts & media / tool output archives.
        {
            let mut stmt = conn.prepare("SELECT session, content_id FROM agent_artifacts")?;
            let rows = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?;
            for row in rows {
                let (sid, cid) = row?;
                *session_artifact_counts.entry(sid.clone()).or_insert(0) += 1;
                all_artifact_cids.insert(cid);
                record_ref(&mut session_artifact_contents, sid.clone(), cid);
                record_ref(&mut session_contents, sid, cid);
            }
        }
        {
            let mut stmt = conn.prepare(
                "SELECT session, body_content_id, content_id, provenance_content_id
                 FROM agent_session_artifact_registrations",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                ))
            })?;
            for row in rows {
                let (sid, body_cid, cid, prov_cid) = row?;
                all_artifact_cids.insert(cid);
                record_ref(&mut session_artifact_contents, sid.clone(), cid);
                record_ref(&mut session_contents, sid.clone(), body_cid);
                record_ref(&mut session_contents, sid.clone(), cid);
                if let Some(p) = prov_cid {
                    record_ref(&mut session_contents, sid, p);
                }
            }
        }

        // History content refs (maps via agent_namespaces or directly via session if present).
        if let Ok(mut stmt) = conn.prepare(
            "SELECT DISTINCT s.session, r.content_id
             FROM agent_history_content_refs r
             JOIN agent_run_specs s ON s.run = r.run",
        ) && let Ok(rows) = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        }) {
            for (sid, cid) in rows.flatten() {
                all_artifact_cids.insert(cid);
                record_ref(&mut session_artifact_contents, sid.clone(), cid);
                record_ref(&mut session_contents, sid, cid);
            }
        }

        // Imported history snapshots.
        // Per store/removal.rs, session removal deletes adoptions while retaining
        // agent_history_snapshots, snapshot_pins, and snapshot_run_refs, so their
        // content IDs count toward referenced_bytes and imported_snapshot_bytes
        // but are pinned against reclaimable_bytes.
        let mut retained_snapshot_pins: HashSet<i64> = HashSet::new();
        for sql in [
            "SELECT session, manifest_content_id FROM agent_history_snapshots",
            "SELECT s.session, p.content_id FROM agent_history_snapshot_pins p JOIN agent_history_snapshots s ON s.snapshot = p.snapshot",
            "SELECT s.session, r.content_id FROM agent_history_snapshot_run_refs r JOIN agent_history_snapshots s ON s.snapshot = r.snapshot",
            "SELECT session, manifest_content_id FROM agent_history_snapshot_imports",
        ] {
            if let Ok(mut stmt) = conn.prepare(sql)
                && let Ok(rows) = stmt.query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
                })
            {
                for (sid, cid) in rows.flatten() {
                    imported_sessions.insert(sid.clone());
                    all_imported_cids.insert(cid);
                    retained_snapshot_pins.insert(cid);
                    record_ref(&mut session_contents, sid, cid);
                }
            }
        }

        // 6. Compute reference counts across sessions + external/retained pins.
        let mut cid_owners: HashMap<i64, usize> = HashMap::new();
        for cid in external_pins.iter().chain(retained_snapshot_pins.iter()) {
            *cid_owners.entry(*cid).or_insert(0) += 1;
        }
        let mut all_session_cids: HashSet<i64> = HashSet::new();
        for cids in session_contents.values() {
            for cid in cids {
                all_session_cids.insert(*cid);
                *cid_owners.entry(*cid).or_insert(0) += 1;
            }
        }

        // Exclude external_pins (packages/operations/executor profiles) from total_session_unique_bytes
        // so overview categories never double-count content shared with installed packages.
        let total_session_unique_bytes: u64 = all_session_cids
            .iter()
            .filter(|cid| !external_pins.contains(cid))
            .map(|cid| content_sizes.get(cid).copied().unwrap_or(0))
            .sum();
        let shared_content_bytes: u64 = all_session_cids
            .iter()
            .filter(|cid| cid_owners.get(cid).copied().unwrap_or(0) > 1)
            .map(|cid| content_sizes.get(cid).copied().unwrap_or(0))
            .sum();
        let artifact_unique_bytes: u64 = all_artifact_cids
            .iter()
            .map(|cid| content_sizes.get(cid).copied().unwrap_or(0))
            .sum();
        let imported_snapshot_unique_bytes: u64 = all_imported_cids
            .iter()
            .map(|cid| content_sizes.get(cid).copied().unwrap_or(0))
            .sum();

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
            let imported = imported_sessions.contains(&raw.id);

            let mut referenced_bytes = 0u64;
            let mut reclaimable_bytes = 0u64;
            if let Some(cids) = session_contents.get(&raw.id) {
                for cid in cids {
                    let len = content_sizes.get(cid).copied().unwrap_or(0);
                    referenced_bytes = referenced_bytes.saturating_add(len);
                    if cid_owners.get(cid).copied().unwrap_or(0) <= 1 {
                        reclaimable_bytes = reclaimable_bytes.saturating_add(len);
                    }
                }
            }
            let artifact_bytes = session_artifact_contents
                .get(&raw.id)
                .map(|cids| {
                    cids.iter()
                        .map(|cid| content_sizes.get(cid).copied().unwrap_or(0))
                        .sum()
                })
                .unwrap_or(0);
            let artifact_count = session_artifact_counts.get(&raw.id).copied().unwrap_or(0);

            sessions.push(SessionStorageEntry {
                session_id: raw.id,
                revision: raw.revision,
                title,
                kind,
                workspace_path,
                archived: raw.archived,
                pinned,
                working,
                imported,
                created_at_ms: raw.created_at,
                updated_at_ms: raw.updated_at,
                artifact_count,
                artifact_bytes,
                referenced_bytes,
                reclaimable_bytes,
            });
        }
        sessions.sort_by(|a, b| {
            b.reclaimable_bytes
                .cmp(&a.reclaimable_bytes)
                .then_with(|| b.referenced_bytes.cmp(&a.referenced_bytes))
                .then_with(|| b.updated_at_ms.cmp(&a.updated_at_ms))
        });

        // 7. Count active long-term memory entries.
        let memory_entry_count: u64 = conn.query_row(
            "SELECT COUNT(*) FROM agent_memory_versions WHERE disposition = 'current'",
            [],
            |row| row.get::<_, i64>(0),
        )? as u64;

        // 8. Load durable worktree usage across ALL live sessions & allocations.
        let worktree_usage = load_worktree_usage(conn)?;

        Ok(AgentStorageSummary {
            sessions,
            total_session_unique_bytes,
            shared_content_bytes,
            artifact_unique_bytes,
            imported_snapshot_unique_bytes,
            memory_entry_count,
            worktree_usage,
        })
    }
}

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
            && let Some(id) = Path::new(dir)
                .parent()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
            && !id.is_empty()
        {
            return Some(id);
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

    let has_in_flight_creation: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM session_creations WHERE ready = 0)
             OR EXISTS(
                 SELECT 1 FROM application_operations
                 WHERE COALESCE(json_extract(outcome_json, '$.kind'), '') NOT IN ('returned', 'not_executed')
             )",
        [],
        |row| row.get(0),
    )?;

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
        has_in_flight_creation,
    })
}
