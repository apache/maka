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

//! Root-owned storage inspection, active database compaction, and checkpoint GC.

use super::{RootStore, material};
use crate::{
    StoreError,
    checkpoints::{
        Manifest, Publication, PublicationState,
        workspace::{Inventory, WorkspaceEntry},
    },
    root,
};
use rusqlite::{Connection, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs,
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const ORPHAN_FILE_SAFETY_WINDOW: Duration = Duration::from_secs(5);
const DEFAULT_COMPACT_BATCHES: usize = 64;
const DEFAULT_COMPACT_VACUUM_STEP: u32 = 512;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct InstalledPackageStorage {
    pub package_id: String,
    pub versions: u64,
    pub active: bool,
    pub file_count: u64,
    pub content_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PluginDataStorage {
    pub package_id: String,
    pub row_count: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseStorageStats {
    pub db_bytes: u64,
    pub wal_bytes: u64,
    pub shm_bytes: u64,
    pub page_size: u64,
    pub page_count: u64,
    pub freelist_count: u64,
    pub freelist_bytes: u64,
    pub pending_content_releases: u64,
    pub contents_total_bytes: u64,
    pub operation_content_bytes: u64,
    pub dbstat_available: bool,
    pub table_bytes: BTreeMap<String, u64>,
    pub installed_packages: Vec<InstalledPackageStorage>,
    pub plugin_data_by_package: Vec<PluginDataStorage>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StorageCompactionReport {
    pub bytes_before: u64,
    pub bytes_after: u64,
    pub reclaimed_bytes: u64,
    pub released_content_rows: u64,
    pub vacuumed_pages: u64,
    pub remaining_freelist_bytes: u64,
    pub remaining_wal_bytes: u64,
    pub remaining_pending_releases: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SessionCheckpointStorage {
    pub session_id: String,
    pub checkpoint_count: u64,
    pub referenced_bytes: u64,
    pub reclaimable_bytes: u64,
    pub latest_modified_at_ms: Option<u64>,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct CheckpointStorageOverview {
    pub total_bytes: u64,
    pub objects_bytes: u64,
    pub staging_bytes: u64,
    pub object_count: u64,
    pub orphan_bytes: u64,
    pub orphan_object_count: u64,
    pub orphan_session_count: u64,
    pub active_operation_count: u64,
    pub sessions: Vec<SessionCheckpointStorage>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct CheckpointCleanupReport {
    pub deleted_sessions: u64,
    pub deleted_objects: u64,
    pub reclaimed_bytes: u64,
    pub skipped_active: u64,
}

impl RootStore {
    /// Inspect runtime SQLite physical files, page-level table sizes (via dbstat),
    /// package content usage, plugin KV sizes, and reclaimable space.
    pub async fn storage_database_stats(&self) -> Result<DatabaseStorageStats, StoreError> {
        let owner = self.owned_root()?;
        let root_path = owner.canonical_path().to_owned();
        let (db_bytes, wal_bytes, shm_bytes) = tokio::task::spawn_blocking(move || {
            let db = file_bytes(&root_path.join(root::ROOT_DATABASE));
            let wal = file_bytes(&root_path.join(format!("{}-wal", root::ROOT_DATABASE)));
            let shm = file_bytes(&root_path.join(format!("{}-shm", root::ROOT_DATABASE)));
            (db, wal, shm)
        })
        .await
        .map_err(|err| StoreError::Io(std::io::Error::other(err)))?;

        self.log
            .connection
            .read(move |connection| {
                let page_size: u64 = connection
                    .query_row("PRAGMA page_size", [], |row| row.get::<_, i64>(0))?
                    as u64;
                let page_count: u64 = connection
                    .query_row("PRAGMA page_count", [], |row| row.get::<_, i64>(0))?
                    as u64;
                let freelist_count: u64 =
                    connection.query_row("PRAGMA freelist_count", [], |row| row.get::<_, i64>(0))?
                        as u64;
                let pending_content_releases: u64 = connection.query_row(
                    "SELECT COUNT(*) FROM pending_content_releases",
                    [],
                    |row| row.get::<_, i64>(0),
                )? as u64;
                let contents_total_bytes: u64 = connection.query_row(
                    "SELECT COALESCE(SUM(length(payload)), 0) FROM contents",
                    [],
                    |row| row.get::<_, i64>(0),
                )? as u64;
                let operation_content_bytes: u64 = connection.query_row(
                    "SELECT COALESCE(SUM(length(c.payload)), 0) FROM contents c
                     WHERE c.id IN (
                         SELECT DISTINCT outcome_content_id FROM application_operations
                         WHERE outcome_content_id IS NOT NULL
                     )",
                    [],
                    |row| row.get::<_, i64>(0),
                )? as u64;

                let (dbstat_available, table_bytes) = read_dbstat_table_bytes(connection);
                let installed_packages = read_installed_packages(connection)?;
                let plugin_data_by_package = read_plugin_data_storage(connection)?;

                Ok(DatabaseStorageStats {
                    db_bytes,
                    wal_bytes,
                    shm_bytes,
                    page_size,
                    page_count,
                    freelist_count,
                    freelist_bytes: freelist_count.saturating_mul(page_size),
                    pending_content_releases,
                    contents_total_bytes,
                    operation_content_bytes,
                    dbstat_available,
                    table_bytes,
                    installed_packages,
                    plugin_data_by_package,
                })
            })
            .await
    }

    /// Actively drain pending content releases, incrementally vacuum free pages back to the OS,
    /// and truncate the WAL so storage cleanups reclaim disk space immediately.
    pub async fn compact_storage(
        &self,
        max_vacuum_pages: u32,
    ) -> Result<StorageCompactionReport, StoreError> {
        let owner = self.owned_root()?;
        let root_path = owner.canonical_path().to_owned();
        let bytes_before = runtime_db_total_bytes(&root_path).await?;
        let max_pages = max_vacuum_pages.max(DEFAULT_COMPACT_VACUUM_STEP);

        let (released_content_rows, vacuumed_pages, remaining_freelist_bytes, remaining_pending) =
            self.log
                .connection
                .run(move |connection| {
                    let mut released_total = 0u64;
                    for _ in 0..DEFAULT_COMPACT_BATCHES {
                        let tx =
                            Transaction::new_unchecked(connection, TransactionBehavior::Immediate)?;
                        let deleted = tx.execute(
                            "WITH batch AS MATERIALIZED (
                                 SELECT content_id FROM pending_content_releases
                                 ORDER BY content_id LIMIT 128
                             )
                             DELETE FROM pending_content_releases
                             WHERE content_id IN (SELECT content_id FROM batch)",
                            [],
                        )? as u64;
                        tx.commit().map_err(StoreError::CommitUnknown)?;
                        released_total = released_total.saturating_add(deleted);
                        if deleted < 128 {
                            break;
                        }
                    }

                    let page_size: u64 = connection
                        .query_row("PRAGMA page_size", [], |row| row.get::<_, i64>(0))?
                        as u64;
                    let mode: i64 =
                        connection.query_row("PRAGMA auto_vacuum", [], |row| row.get(0))?;
                    let mut vacuumed_pages = 0u64;
                    if mode == 2 {
                        let mut budget = max_pages;
                        while budget > 0 {
                            let free_before: i64 =
                                connection
                                    .query_row("PRAGMA freelist_count", [], |row| row.get(0))?;
                            if free_before <= 0 {
                                break;
                            }
                            let step = budget.min(DEFAULT_COMPACT_VACUUM_STEP);
                            material::incremental_vacuum(connection, step)?;
                            let free_after: i64 =
                                connection
                                    .query_row("PRAGMA freelist_count", [], |row| row.get(0))?;
                            let freed = (free_before - free_after).max(0) as u64;
                            vacuumed_pages = vacuumed_pages.saturating_add(freed);
                            budget = budget.saturating_sub(step);
                            if freed == 0 || free_after <= 0 {
                                break;
                            }
                        }
                    }

                    let _ = connection.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
                    let _ = connection.execute_batch("PRAGMA optimize;");

                    let remaining_free: u64 =
                        connection
                            .query_row("PRAGMA freelist_count", [], |row| row.get::<_, i64>(0))?
                            as u64;
                    let remaining_pending: u64 = connection.query_row(
                        "SELECT COUNT(*) FROM pending_content_releases",
                        [],
                        |row| row.get::<_, i64>(0),
                    )? as u64;
                    Ok((
                        released_total,
                        vacuumed_pages,
                        remaining_free.saturating_mul(page_size),
                        remaining_pending,
                    ))
                })
                .await?;

        if remaining_pending > 0 || remaining_freelist_bytes > 0 {
            self.log.commits.notice().material_released();
        }

        let root_after = owner.canonical_path().to_owned();
        let (bytes_after, remaining_wal_bytes) = tokio::task::spawn_blocking(move || {
            let db = file_bytes(&root_after.join(root::ROOT_DATABASE));
            let wal = file_bytes(&root_after.join(format!("{}-wal", root::ROOT_DATABASE)));
            let shm = file_bytes(&root_after.join(format!("{}-shm", root::ROOT_DATABASE)));
            (db.saturating_add(wal).saturating_add(shm), wal)
        })
        .await
        .map_err(|err| StoreError::Io(std::io::Error::other(err)))?;

        Ok(StorageCompactionReport {
            bytes_before,
            bytes_after,
            reclaimed_bytes: bytes_before.saturating_sub(bytes_after),
            released_content_rows,
            vacuumed_pages,
            remaining_freelist_bytes,
            remaining_wal_bytes,
            remaining_pending_releases: remaining_pending,
        })
    }

    /// Inspect local `history-checkpoints/` storage usage, orphan objects, and per-session breakdown.
    pub async fn inspect_checkpoints_storage(
        &self,
    ) -> Result<CheckpointStorageOverview, StoreError> {
        let owner = self.owned_root()?;
        let root_path = owner.canonical_path().to_owned();
        let snapshot = self
            .log
            .connection
            .read(|connection| read_checkpoint_snapshot(connection))
            .await?;

        tokio::task::spawn_blocking(move || build_checkpoint_overview(&root_path, snapshot))
            .await
            .map_err(|err| StoreError::Io(std::io::Error::other(err)))?
    }

    /// Losslessly remove checkpoint metadata for deleted sessions and sweep unreferenced object files.
    pub async fn gc_orphan_checkpoints(&self) -> Result<CheckpointCleanupReport, StoreError> {
        let owner = self.owned_root()?;
        let root_path = owner.canonical_path().to_owned();
        let cutoff = SystemTime::now()
            .checked_sub(ORPHAN_FILE_SAFETY_WINDOW)
            .unwrap_or(UNIX_EPOCH);

        let plan = self
            .log
            .connection
            .run(|connection| plan_orphan_checkpoint_gc(connection))
            .await?;

        tokio::task::spawn_blocking(move || {
            execute_checkpoint_sweep(&root_path, plan, Some(cutoff))
        })
        .await
        .map_err(|err| StoreError::Io(std::io::Error::other(err)))?
    }

    /// Remove checkpoint history for specific live sessions (preserving the conversation itself)
    /// and sweep newly unreferenced object files. Active checkpoint operations are skipped safely.
    pub async fn purge_session_checkpoints(
        &self,
        session_ids: &[String],
    ) -> Result<CheckpointCleanupReport, StoreError> {
        let owner = self.owned_root()?;
        let root_path = owner.canonical_path().to_owned();
        let requested: BTreeSet<String> = session_ids.iter().cloned().collect();
        if requested.is_empty() {
            return Ok(CheckpointCleanupReport::default());
        }

        let plan = self
            .log
            .connection
            .run(move |connection| plan_session_checkpoint_purge(connection, &requested))
            .await?;

        tokio::task::spawn_blocking(move || execute_checkpoint_sweep(&root_path, plan, None))
            .await
            .map_err(|err| StoreError::Io(std::io::Error::other(err)))?
    }
}

async fn runtime_db_total_bytes(root_path: &Path) -> Result<u64, StoreError> {
    let root_path = root_path.to_owned();
    tokio::task::spawn_blocking(move || {
        let db = file_bytes(&root_path.join(root::ROOT_DATABASE));
        let wal = file_bytes(&root_path.join(format!("{}-wal", root::ROOT_DATABASE)));
        let shm = file_bytes(&root_path.join(format!("{}-shm", root::ROOT_DATABASE)));
        db.saturating_add(wal).saturating_add(shm)
    })
    .await
    .map_err(|err| StoreError::Io(std::io::Error::other(err)))
}

fn file_bytes(path: &Path) -> u64 {
    fs::symlink_metadata(path)
        .ok()
        .filter(|meta| meta.file_type().is_file())
        .map(|meta| meta.len())
        .unwrap_or(0)
}

fn read_dbstat_table_bytes(connection: &Connection) -> (bool, BTreeMap<String, u64>) {
    let Ok(mut stmt) =
        connection.prepare("SELECT name, CAST(SUM(pgsize) AS INTEGER) FROM dbstat GROUP BY name")
    else {
        return (false, BTreeMap::new());
    };
    let Ok(rows) = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    }) else {
        return (false, BTreeMap::new());
    };
    let mut map = BTreeMap::new();
    for row in rows {
        match row {
            Ok((name, size)) if size > 0 => {
                map.insert(name, size as u64);
            }
            Ok(_) => {}
            Err(_) => return (false, BTreeMap::new()),
        }
    }
    (true, map)
}

fn read_installed_packages(
    connection: &Connection,
) -> Result<Vec<InstalledPackageStorage>, StoreError> {
    let mut stmt = connection.prepare(
        "SELECT
             p.id,
             COUNT(DISTINCT p.revision) AS versions,
             EXISTS(
                 SELECT 1
                 FROM application_deployments d
                 JOIN application_source_packages sp
                   ON sp.deployment = d.id AND sp.source_revision = d.revision
                 WHERE sp.id = p.id
             ) AS active,
             (
                 SELECT COUNT(*)
                 FROM application_package_files f
                 WHERE f.id = p.id
             ) AS file_count,
             COALESCE((
                 SELECT SUM(length(c.payload))
                 FROM contents c
                 WHERE c.id IN (
                     SELECT DISTINCT f.content_id
                     FROM application_package_files f
                     WHERE f.id = p.id
                 )
             ), 0) AS content_bytes
         FROM application_packages p
         GROUP BY p.id
         ORDER BY content_bytes DESC, p.id ASC",
    )?;
    let rows = stmt
        .query_map([], |row| {
            Ok(InstalledPackageStorage {
                package_id: row.get(0)?,
                versions: row.get::<_, i64>(1)? as u64,
                active: row.get::<_, i64>(2)? != 0,
                file_count: row.get::<_, i64>(3)? as u64,
                content_bytes: row.get::<_, i64>(4)? as u64,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn read_plugin_data_storage(connection: &Connection) -> Result<Vec<PluginDataStorage>, StoreError> {
    let mut stmt = connection.prepare(
        "SELECT
             package_id,
             COUNT(*) AS row_count,
             COALESCE(SUM(length(CAST(key AS BLOB)) + COALESCE(length(CAST(value_json AS BLOB)), 0)), 0) AS bytes
         FROM plugin_data
         WHERE value_json IS NOT NULL
         GROUP BY package_id
         ORDER BY bytes DESC, package_id ASC",
    )?;
    let rows = stmt
        .query_map([], |row| {
            Ok(PluginDataStorage {
                package_id: row.get(0)?,
                row_count: row.get::<_, i64>(1)? as u64,
                bytes: row.get::<_, i64>(2)? as u64,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

struct CheckpointDbSnapshot {
    live_sessions: HashSet<String>,
    session_root_digests: HashMap<String, HashSet<String>>,
    session_publication_counts: HashMap<String, u64>,
    active_sessions: HashSet<String>,
    global_live_root_digests: HashSet<String>,
    orphan_sessions: HashSet<String>,
    active_operation_count: u64,
}

fn read_checkpoint_snapshot(connection: &Connection) -> Result<CheckpointDbSnapshot, StoreError> {
    let mut live_sessions = HashSet::new();
    {
        let mut stmt = connection.prepare("SELECT id FROM session_control")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        for row in rows {
            live_sessions.insert(row?);
        }
    }

    let mut bound_sessions = HashSet::new();
    {
        let mut stmt = connection.prepare("SELECT session_id FROM history_checkpoint_bindings")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        for row in rows {
            bound_sessions.insert(row?);
        }
    }

    let mut session_root_digests: HashMap<String, HashSet<String>> = HashMap::new();
    let mut session_publication_counts: HashMap<String, u64> = HashMap::new();
    let mut active_sessions = HashSet::new();
    let mut global_live_root_digests = HashSet::new();
    let mut active_operation_count = 0u64;

    {
        let mut stmt =
            connection.prepare("SELECT session_id, head_json FROM history_checkpoint_heads")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (session_id, head_json) = row?;
            bound_sessions.insert(session_id.clone());
            let mut digests = HashSet::new();
            collect_digests_from_json_str(&head_json, &mut digests);
            if live_sessions.contains(&session_id) {
                global_live_root_digests.extend(digests.iter().cloned());
                session_root_digests
                    .entry(session_id)
                    .or_default()
                    .extend(digests);
            }
        }
    }

    {
        let mut stmt = connection
            .prepare("SELECT session_id, publication_json FROM history_checkpoint_publications")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (session_id, publication_json) = row?;
            bound_sessions.insert(session_id.clone());
            let is_active = is_publication_active(&publication_json);
            if is_active {
                active_sessions.insert(session_id.clone());
                active_operation_count = active_operation_count.saturating_add(1);
            }
            let mut digests = HashSet::new();
            collect_digests_from_json_str(&publication_json, &mut digests);
            if live_sessions.contains(&session_id) || is_active {
                global_live_root_digests.extend(digests.iter().cloned());
                if live_sessions.contains(&session_id) {
                    *session_publication_counts
                        .entry(session_id.clone())
                        .or_insert(0) += 1;
                    session_root_digests
                        .entry(session_id)
                        .or_default()
                        .extend(digests);
                }
            }
        }
    }

    // Loads, restores, handoffs, and repository receipts can pin objects independently.
    {
        let mut stmt =
            connection.prepare("SELECT request_json, result_json FROM history_checkpoint_loads")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (req_json, res_json) = row?;
            let preparing = json_state_kind(&res_json).as_deref() == Some("preparing");
            let session_id = json_session_id(&req_json);
            if preparing {
                active_operation_count = active_operation_count.saturating_add(1);
                if let Some(ref sid) = session_id {
                    active_sessions.insert(sid.clone());
                }
            }
            let keep = preparing
                || session_id
                    .as_deref()
                    .is_some_and(|sid| live_sessions.contains(sid));
            if keep {
                collect_digests_from_json_str(&res_json, &mut global_live_root_digests);
            }
        }
    }

    {
        let mut stmt = connection.prepare(
            "SELECT request_json, prepared_json, result_json FROM checkpoint_workspace_restores",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })?;
        for row in rows {
            let (req_json, prepared_json, result_json) = row?;
            if result_json.is_none() {
                active_operation_count = active_operation_count.saturating_add(1);
                if let Some(sid) = json_session_id(&req_json) {
                    active_sessions.insert(sid);
                }
            }
            collect_digests_from_json_str(&req_json, &mut global_live_root_digests);
            collect_digests_from_json_str(&prepared_json, &mut global_live_root_digests);
        }
    }

    {
        let mut stmt = connection.prepare(
            "SELECT request_json, prepared_json, activated_operation FROM checkpoint_handoffs",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })?;
        for row in rows {
            let (req_json, prepared_json, activated) = row?;
            if activated.is_none() {
                active_operation_count = active_operation_count.saturating_add(1);
            }
            collect_digests_from_json_str(&req_json, &mut global_live_root_digests);
            collect_digests_from_json_str(&prepared_json, &mut global_live_root_digests);
        }
    }

    {
        let mut stmt = connection
            .prepare("SELECT request_json, receipt_json FROM checkpoint_repository_receipts")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (req_json, receipt_json) = row?;
            let sid = json_session_id(&req_json);
            if sid
                .as_deref()
                .is_none_or(|id| live_sessions.contains(id) || active_sessions.contains(id))
            {
                collect_digests_from_json_str(&req_json, &mut global_live_root_digests);
                collect_digests_from_json_str(&receipt_json, &mut global_live_root_digests);
            }
        }
    }

    let orphan_sessions: HashSet<String> = bound_sessions
        .into_iter()
        .filter(|sid| !live_sessions.contains(sid))
        .collect();

    Ok(CheckpointDbSnapshot {
        live_sessions,
        session_root_digests,
        session_publication_counts,
        active_sessions,
        global_live_root_digests,
        orphan_sessions,
        active_operation_count,
    })
}

fn build_checkpoint_overview(
    root_path: &Path,
    snapshot: CheckpointDbSnapshot,
) -> Result<CheckpointStorageOverview, StoreError> {
    let checkpoint_dir = root_path.join("history-checkpoints");
    let objects_dir = checkpoint_dir.join("objects");
    let staging_dir = checkpoint_dir.join("staging");

    let mut object_files: HashMap<String, (u64, Option<u64>)> = HashMap::new();
    let mut objects_bytes = 0u64;
    if let Ok(entries) = fs::read_dir(&objects_dir) {
        for entry in entries.flatten() {
            let Ok(meta) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if !meta.file_type().is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let len = meta.len();
            let mtime_ms = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as u64);
            objects_bytes = objects_bytes.saturating_add(len);
            object_files.insert(name, (len, mtime_ms));
        }
    }

    let mut staging_bytes = 0u64;
    let mut staging_files = 0u64;
    if let Ok(entries) = fs::read_dir(&staging_dir) {
        for entry in entries.flatten() {
            if let Ok(meta) = fs::symlink_metadata(entry.path())
                && meta.file_type().is_file()
            {
                staging_bytes = staging_bytes.saturating_add(meta.len());
                staging_files = staging_files.saturating_add(1);
            }
        }
    }

    let mut expansion_cache: HashMap<String, HashSet<String>> = HashMap::new();
    let global_live_expanded = expand_all_digests(
        &objects_dir,
        &snapshot.global_live_root_digests,
        &mut expansion_cache,
    );

    let mut session_expanded: HashMap<String, HashSet<String>> = HashMap::new();
    let mut digest_ref_count: HashMap<String, usize> = HashMap::new();
    // Non-session global pins (restores/handoffs/loads) count as an extra pin so they
    // are never marked as exclusively reclaimable by a single session.
    let mut non_session_roots = snapshot.global_live_root_digests.clone();
    for roots in snapshot.session_root_digests.values() {
        for d in roots {
            non_session_roots.remove(d);
        }
    }
    let non_session_expanded =
        expand_all_digests(&objects_dir, &non_session_roots, &mut expansion_cache);
    for digest in &non_session_expanded {
        *digest_ref_count.entry(digest.clone()).or_insert(0) += 1;
    }

    for (session_id, roots) in &snapshot.session_root_digests {
        let expanded = expand_all_digests(&objects_dir, roots, &mut expansion_cache);
        for digest in &expanded {
            *digest_ref_count.entry(digest.clone()).or_insert(0) += 1;
        }
        session_expanded.insert(session_id.clone(), expanded);
    }

    let mut orphan_bytes = if snapshot.active_operation_count == 0 {
        staging_bytes
    } else {
        0
    };
    let mut orphan_object_count = if snapshot.active_operation_count == 0 {
        staging_files
    } else {
        0
    };
    for (name, (len, _)) in &object_files {
        if !global_live_expanded.contains(name) {
            orphan_bytes = orphan_bytes.saturating_add(*len);
            orphan_object_count = orphan_object_count.saturating_add(1);
        }
    }

    let mut sessions = Vec::new();
    for session_id in &snapshot.live_sessions {
        let expanded = session_expanded.get(session_id);
        let count = snapshot
            .session_publication_counts
            .get(session_id)
            .copied()
            .unwrap_or(0);
        if count == 0 && expanded.is_none_or(|set| set.is_empty()) {
            continue;
        }
        let mut referenced_bytes = 0u64;
        let mut reclaimable_bytes = 0u64;
        let mut latest_modified_at_ms: Option<u64> = None;
        if let Some(digests) = expanded {
            for digest in digests {
                if let Some((len, mtime)) = object_files.get(digest) {
                    referenced_bytes = referenced_bytes.saturating_add(*len);
                    if digest_ref_count.get(digest).copied().unwrap_or(0) <= 1 {
                        reclaimable_bytes = reclaimable_bytes.saturating_add(*len);
                    }
                    if let Some(ts) = mtime {
                        latest_modified_at_ms =
                            Some(latest_modified_at_ms.map_or(*ts, |prev| prev.max(*ts)));
                    }
                }
            }
        }
        sessions.push(SessionCheckpointStorage {
            session_id: session_id.clone(),
            checkpoint_count: count.max(1),
            referenced_bytes,
            reclaimable_bytes,
            latest_modified_at_ms,
            active: snapshot.active_sessions.contains(session_id),
        });
    }
    sessions.sort_by(|a, b| {
        b.reclaimable_bytes
            .cmp(&a.reclaimable_bytes)
            .then_with(|| b.referenced_bytes.cmp(&a.referenced_bytes))
            .then_with(|| a.session_id.cmp(&b.session_id))
    });

    Ok(CheckpointStorageOverview {
        total_bytes: objects_bytes.saturating_add(staging_bytes),
        objects_bytes,
        staging_bytes,
        object_count: object_files.len() as u64,
        orphan_bytes,
        orphan_object_count,
        orphan_session_count: snapshot.orphan_sessions.len() as u64,
        active_operation_count: snapshot.active_operation_count,
        sessions,
    })
}

struct CheckpointSweepPlan {
    deleted_sessions: u64,
    skipped_active: u64,
    deleted_root_digests: HashSet<String>,
    live_root_digests: HashSet<String>,
    has_active_operation: bool,
}

fn plan_orphan_checkpoint_gc(
    connection: &mut Connection,
) -> Result<CheckpointSweepPlan, StoreError> {
    let tx = Transaction::new_unchecked(connection, TransactionBehavior::Immediate)?;
    let snapshot = read_checkpoint_snapshot(&tx)?;
    let mut deleted_sessions = 0u64;
    let mut skipped_active = 0u64;
    let mut deleted_root_digests = HashSet::new();

    for session_id in &snapshot.orphan_sessions {
        if snapshot.active_sessions.contains(session_id) {
            skipped_active = skipped_active.saturating_add(1);
            continue;
        }
        delete_session_checkpoint_rows(&tx, session_id, &mut deleted_root_digests)?;
        deleted_sessions = deleted_sessions.saturating_add(1);
    }

    // Collect remaining live root digests inside the same transaction so the sweep
    // snapshot is strictly consistent with the committed database state.
    let remaining = read_checkpoint_snapshot(&tx)?;
    tx.commit().map_err(StoreError::CommitUnknown)?;

    Ok(CheckpointSweepPlan {
        deleted_sessions,
        skipped_active,
        deleted_root_digests,
        live_root_digests: remaining.global_live_root_digests,
        has_active_operation: remaining.active_operation_count > 0,
    })
}

fn plan_session_checkpoint_purge(
    connection: &mut Connection,
    requested: &BTreeSet<String>,
) -> Result<CheckpointSweepPlan, StoreError> {
    let tx = Transaction::new_unchecked(connection, TransactionBehavior::Immediate)?;
    let snapshot = read_checkpoint_snapshot(&tx)?;
    let mut deleted_sessions = 0u64;
    let mut skipped_active = 0u64;
    let mut deleted_root_digests = HashSet::new();

    for session_id in requested {
        if snapshot.active_sessions.contains(session_id) {
            skipped_active = skipped_active.saturating_add(1);
            continue;
        }
        let had_rows = delete_session_checkpoint_rows(&tx, session_id, &mut deleted_root_digests)?;
        if had_rows {
            deleted_sessions = deleted_sessions.saturating_add(1);
        }
    }

    let remaining = read_checkpoint_snapshot(&tx)?;
    tx.commit().map_err(StoreError::CommitUnknown)?;

    Ok(CheckpointSweepPlan {
        deleted_sessions,
        skipped_active,
        deleted_root_digests,
        live_root_digests: remaining.global_live_root_digests,
        has_active_operation: remaining.active_operation_count > 0,
    })
}

fn delete_session_checkpoint_rows(
    tx: &Transaction<'_>,
    session_id: &str,
    deleted_root_digests: &mut HashSet<String>,
) -> Result<bool, StoreError> {
    {
        let mut stmt =
            tx.prepare("SELECT head_json FROM history_checkpoint_heads WHERE session_id = ?1")?;
        let rows = stmt.query_map([session_id], |row| row.get::<_, String>(0))?;
        for row in rows {
            collect_digests_from_json_str(&row?, deleted_root_digests);
        }
    }
    {
        let mut stmt = tx.prepare(
            "SELECT publication_json FROM history_checkpoint_publications WHERE session_id = ?1",
        )?;
        let rows = stmt.query_map([session_id], |row| row.get::<_, String>(0))?;
        for row in rows {
            collect_digests_from_json_str(&row?, deleted_root_digests);
        }
    }

    let pubs = tx.execute(
        "DELETE FROM history_checkpoint_publications WHERE session_id = ?1",
        [session_id],
    )?;
    let heads = tx.execute(
        "DELETE FROM history_checkpoint_heads WHERE session_id = ?1",
        [session_id],
    )?;
    let bindings = tx.execute(
        "DELETE FROM history_checkpoint_bindings WHERE session_id = ?1",
        [session_id],
    )?;
    let loads = tx.execute(
        "DELETE FROM history_checkpoint_loads
         WHERE json_extract(request_json, '$.session_id') = ?1
           AND COALESCE(json_extract(result_json, '$.state.kind'), '') <> 'preparing'",
        [session_id],
    )?;

    // Also clean local checkpoint repository metadata for this session if present.
    let mut repo_sessions = Vec::new();
    {
        let mut stmt = tx.prepare(
            "SELECT DISTINCT session_id FROM checkpoint_repository_sources
             WHERE json_extract(source_json, '$.session_id') = ?1",
        )?;
        let rows = stmt.query_map([session_id], |row| row.get::<_, String>(0))?;
        for row in rows {
            repo_sessions.push(row?);
        }
    }
    let repo_receipts = tx.execute(
        "DELETE FROM checkpoint_repository_receipts
         WHERE json_extract(request_json, '$.session_id') = ?1",
        [session_id],
    )?;
    let mut repo_removed = 0usize;
    for repo_sid in repo_sessions {
        repo_removed += tx.execute(
            "DELETE FROM checkpoint_repository_sources WHERE session_id = ?1",
            [&repo_sid],
        )?;
        repo_removed += tx.execute(
            "DELETE FROM checkpoint_repository_sessions WHERE session_id = ?1",
            [&repo_sid],
        )?;
    }

    Ok(pubs + heads + bindings + loads + repo_receipts + repo_removed > 0)
}

fn execute_checkpoint_sweep(
    root_path: &Path,
    plan: CheckpointSweepPlan,
    orphan_cutoff: Option<SystemTime>,
) -> Result<CheckpointCleanupReport, StoreError> {
    let checkpoint_dir = root_path.join("history-checkpoints");
    let objects_dir = checkpoint_dir.join("objects");
    let staging_dir = checkpoint_dir.join("staging");
    if !objects_dir.exists() && !staging_dir.exists() {
        return Ok(CheckpointCleanupReport {
            deleted_sessions: plan.deleted_sessions,
            deleted_objects: 0,
            reclaimed_bytes: 0,
            skipped_active: plan.skipped_active,
        });
    }

    let mut cache = HashMap::new();
    let live_expanded = expand_all_digests(&objects_dir, &plan.live_root_digests, &mut cache);
    let deleted_expanded = expand_all_digests(&objects_dir, &plan.deleted_root_digests, &mut cache);

    let mut deleted_objects = 0u64;
    let mut reclaimed_bytes = 0u64;

    // 1. Delete objects explicitly released by the rows we just removed.
    for digest in &deleted_expanded {
        if live_expanded.contains(digest) || !is_hex_sha256(digest) {
            continue;
        }
        let path = objects_dir.join(digest);
        if let Some(len) = remove_regular_file(&path) {
            deleted_objects = deleted_objects.saturating_add(1);
            reclaimed_bytes = reclaimed_bytes.saturating_add(len);
        }
    }

    // 2. When running orphan GC with no active capture/restore/handoff, also sweep
    //    untracked loose object and staging files older than the safety window.
    if let Some(cutoff) = orphan_cutoff
        && !plan.has_active_operation
    {
        if let Ok(entries) = fs::read_dir(&objects_dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if live_expanded.contains(&name) || deleted_expanded.contains(&name) {
                    continue;
                }
                let path = entry.path();
                if is_older_regular_file(&path, cutoff)
                    && let Some(len) = remove_regular_file(&path)
                {
                    deleted_objects = deleted_objects.saturating_add(1);
                    reclaimed_bytes = reclaimed_bytes.saturating_add(len);
                }
            }
        }
        if let Ok(entries) = fs::read_dir(&staging_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if is_older_regular_file(&path, cutoff)
                    && let Some(len) = remove_regular_file(&path)
                {
                    deleted_objects = deleted_objects.saturating_add(1);
                    reclaimed_bytes = reclaimed_bytes.saturating_add(len);
                }
            }
        }
    }

    Ok(CheckpointCleanupReport {
        deleted_sessions: plan.deleted_sessions,
        deleted_objects,
        reclaimed_bytes,
        skipped_active: plan.skipped_active,
    })
}

fn expand_all_digests(
    objects_dir: &Path,
    roots: &HashSet<String>,
    cache: &mut HashMap<String, HashSet<String>>,
) -> HashSet<String> {
    let mut out = HashSet::new();
    for root in roots {
        if !is_hex_sha256(root) {
            continue;
        }
        out.insert(root.clone());
        let children = cache
            .entry(root.clone())
            .or_insert_with(|| expand_single_root(objects_dir, root));
        out.extend(children.iter().cloned());
    }
    out
}

fn expand_single_root(objects_dir: &Path, digest: &str) -> HashSet<String> {
    let mut expanded = HashSet::new();
    let path = objects_dir.join(digest);
    let Ok(meta) = fs::symlink_metadata(&path) else {
        return expanded;
    };
    // Manifests and workspace inventories are JSON files bounded to reasonable sizes;
    // skip huge binary history blobs immediately.
    if !meta.file_type().is_file() || meta.len() > 16 * 1024 * 1024 {
        return expanded;
    }
    let Ok(bytes) = fs::read(&path) else {
        return expanded;
    };
    if let Ok(manifest) = serde_json::from_slice::<Manifest>(&bytes) {
        expanded.insert(manifest.history.object.digest);
        if let Some(ws) = manifest.workspace {
            let inv_digest = ws.inventory.digest;
            expanded.insert(inv_digest.clone());
            let inv_path = objects_dir.join(&inv_digest);
            if let Ok(inv_meta) = fs::symlink_metadata(&inv_path)
                && inv_meta.file_type().is_file()
                && inv_meta.len() <= 32 * 1024 * 1024
                && let Ok(inv_bytes) = fs::read(&inv_path)
                && let Ok(inventory) = serde_json::from_slice::<Inventory>(&inv_bytes)
            {
                for entry in inventory.entries {
                    if let WorkspaceEntry::File { object, .. } = entry {
                        expanded.insert(object.digest);
                    }
                }
            }
        }
    }
    expanded
}

fn is_publication_active(publication_json: &str) -> bool {
    match serde_json::from_str::<Publication>(publication_json) {
        Ok(publication) => matches!(
            publication.state,
            PublicationState::Capturing | PublicationState::Prepared { .. }
        ),
        Err(_) => matches!(
            json_state_kind(publication_json).as_deref(),
            Some("capturing" | "prepared")
        ),
    }
}

fn json_state_kind(json: &str) -> Option<String> {
    let value: Value = serde_json::from_str(json).ok()?;
    value
        .get("state")
        .and_then(|s| s.get("kind"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
}

fn json_session_id(json: &str) -> Option<String> {
    let value: Value = serde_json::from_str(json).ok()?;
    value
        .get("session_id")
        .or_else(|| value.get("sessionId"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
}

fn collect_digests_from_json_str(raw: &str, out: &mut HashSet<String>) {
    if let Ok(value) = serde_json::from_str::<Value>(raw) {
        collect_digests_from_value(&value, out);
    }
}

fn collect_digests_from_value(value: &Value, out: &mut HashSet<String>) {
    match value {
        Value::Object(map) => {
            if let Some(Value::String(digest)) = map.get("digest")
                && is_hex_sha256(digest)
            {
                out.insert(digest.clone());
            }
            for child in map.values() {
                collect_digests_from_value(child, out);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_digests_from_value(item, out);
            }
        }
        _ => {}
    }
}

fn is_hex_sha256(candidate: &str) -> bool {
    candidate.len() == 64
        && candidate
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_older_regular_file(path: &Path, cutoff: SystemTime) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.file_type().is_file() {
        return false;
    }
    meta.modified().ok().is_some_and(|mtime| mtime <= cutoff)
}

fn remove_regular_file(path: &Path) -> Option<u64> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() {
        return None;
    }
    let len = meta.len();
    fs::remove_file(path).ok()?;
    Some(len)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ROOT_MIGRATIONS,
        checkpoints::{
            Head, HistorySnapshot, Manifest, ObjectRef, Publication, PublicationState, Revision,
            Scope, WorkspaceConsistency, WorkspaceEntry, WorkspaceSnapshot, workspace::Inventory,
        },
        root::{RootNamespaces, RootOwner},
    };
    use maka_plugin_core::composition::InstanceId;
    use sha2::{Digest, Sha256};
    use std::sync::Arc;
    use uuid::Uuid;

    async fn open_temp_root() -> (tempfile::TempDir, RootStore) {
        let dir = tempfile::tempdir().unwrap();
        let root_path = dir.path().join("root");
        let namespaces = RootNamespaces {
            ownership: dir.path().join("owners"),
            control: dir.path().join("control"),
        };
        let owner = Arc::new(RootOwner::create(&root_path, &namespaces).unwrap());
        let store = RootStore::open(owner, ROOT_MIGRATIONS).await.unwrap();
        (dir, store)
    }

    fn write_object(objects_dir: &Path, bytes: &[u8]) -> ObjectRef {
        fs::create_dir_all(objects_dir).unwrap();
        let digest = hex::encode(Sha256::digest(bytes));
        fs::write(objects_dir.join(&digest), bytes).unwrap();
        ObjectRef {
            digest,
            bytes: bytes.len() as u64,
        }
    }

    fn make_scope() -> Scope {
        Scope {
            state_domain: "test".into(),
            deployment: Uuid::new_v4(),
            namespace: InstanceId(vec![Uuid::new_v4()]),
        }
    }

    #[tokio::test]
    async fn database_stats_reports_dbstat_and_compact_reclaims_freelist() {
        let (_dir, store) = open_temp_root().await;

        let initial = store.storage_database_stats().await.unwrap();
        assert!(
            initial.dbstat_available,
            "SQLITE_ENABLE_DBSTAT_VTAB must be active"
        );
        assert!(initial.db_bytes > 0);
        assert!(initial.table_bytes.values().sum::<u64>() > 0);

        // Insert substantial rows into plugin_data then delete them to create free pages.
        store
            .log
            .connection
            .run(|conn| {
                let payload = serde_json::to_string(&"a".repeat(32 * 1024)).unwrap();
                for i in 0..40 {
                    conn.execute(
                        "INSERT INTO plugin_data(package_id, scope_id, key, revision, value_json)
                         VALUES('pkg.test', 'profile', ?1, 1, ?2)",
                        rusqlite::params![format!("k-{i}"), &payload],
                    )?;
                }
                Ok(())
            })
            .await
            .unwrap();

        let populated = store.storage_database_stats().await.unwrap();
        let pkg_data = populated
            .plugin_data_by_package
            .iter()
            .find(|p| p.package_id == "pkg.test")
            .expect("plugin_data entry present");
        assert_eq!(pkg_data.row_count, 40);
        assert!(pkg_data.bytes > 1024 * 1024);

        store
            .log
            .connection
            .run(|conn| {
                conn.execute("DELETE FROM plugin_data WHERE package_id = 'pkg.test'", [])?;
                Ok(())
            })
            .await
            .unwrap();

        let report = store.compact_storage(65536).await.unwrap();
        assert!(report.bytes_after < report.bytes_before || report.vacuumed_pages > 0);
        assert_eq!(report.remaining_freelist_bytes, 0);

        store.close().await.unwrap();
    }

    #[tokio::test]
    async fn checkpoint_gc_reclaims_orphans_and_purges_selected_sessions_without_touching_live() {
        let (_dir, store) = open_temp_root().await;
        let root_path = store.owned_root().unwrap().canonical_path().to_owned();
        let objects_dir = root_path.join("history-checkpoints/objects");
        let root_id = store.owned_root().unwrap().root_id().to_owned();
        let scope = make_scope();

        // Shared file object referenced by both orphan and live sessions must survive orphan GC.
        let shared_file = write_object(&objects_dir, &vec![b'S'; 8192]);
        let orphan_only_file = write_object(&objects_dir, &vec![b'O'; 16384]);
        let live_only_file = write_object(&objects_dir, &vec![b'L'; 12288]);

        let orphan_history = write_object(&objects_dir, &vec![b'h'; 4096]);
        let live_history = write_object(&objects_dir, &vec![b'H'; 4096]);

        let orphan_inv = write_object(
            &objects_dir,
            &serde_json::to_vec(&Inventory {
                entries: vec![
                    WorkspaceEntry::File {
                        path: "shared.txt".into(),
                        object: shared_file.clone(),
                        executable: false,
                    },
                    WorkspaceEntry::File {
                        path: "orphan.txt".into(),
                        object: orphan_only_file.clone(),
                        executable: false,
                    },
                ],
            })
            .unwrap(),
        );
        let live_inv = write_object(
            &objects_dir,
            &serde_json::to_vec(&Inventory {
                entries: vec![
                    WorkspaceEntry::File {
                        path: "shared.txt".into(),
                        object: shared_file.clone(),
                        executable: false,
                    },
                    WorkspaceEntry::File {
                        path: "live.txt".into(),
                        object: live_only_file.clone(),
                        executable: false,
                    },
                ],
            })
            .unwrap(),
        );

        let orphan_manifest = write_object(
            &objects_dir,
            &serde_json::to_vec(&Manifest {
                root_id: root_id.clone(),
                scope: scope.clone(),
                session_id: "sess-orphan".into(),
                history: HistorySnapshot {
                    object: orphan_history.clone(),
                    inventory: vec![],
                    cut: vec![],
                },
                workspace: Some(WorkspaceSnapshot {
                    consistency: WorkspaceConsistency::CallerConfirmedQuiescent,
                    inventory: orphan_inv.clone(),
                }),
            })
            .unwrap(),
        );
        let live_manifest = write_object(
            &objects_dir,
            &serde_json::to_vec(&Manifest {
                root_id,
                scope: scope.clone(),
                session_id: "sess-live".into(),
                history: HistorySnapshot {
                    object: live_history.clone(),
                    inventory: vec![],
                    cut: vec![],
                },
                workspace: Some(WorkspaceSnapshot {
                    consistency: WorkspaceConsistency::CallerConfirmedQuiescent,
                    inventory: live_inv.clone(),
                }),
            })
            .unwrap(),
        );

        // Insert live session into session_control, but NOT orphan session.
        let scope_json = serde_json::to_string(&scope).unwrap();
        let orphan_head = serde_json::to_string(&Head {
            revision: Revision(Uuid::new_v4()),
            manifest: orphan_manifest.clone(),
        })
        .unwrap();
        let live_head = serde_json::to_string(&Head {
            revision: Revision(Uuid::new_v4()),
            manifest: live_manifest.clone(),
        })
        .unwrap();
        let live_pub = serde_json::to_string(&Publication {
            state: PublicationState::Published {
                head: serde_json::from_str(&live_head).unwrap(),
            },
            cleanup_pending: false,
            cleanup_error: None,
        })
        .unwrap();
        let orphan_pub = serde_json::to_string(&Publication {
            state: PublicationState::Published {
                head: serde_json::from_str(&orphan_head).unwrap(),
            },
            cleanup_pending: false,
            cleanup_error: None,
        })
        .unwrap();

        store
            .log
            .connection
            .run(move |conn| {
                conn.execute(
                    "INSERT INTO session_control(id, fingerprint, revision, created_at, updated_at, archived, configuration)
                     VALUES('sess-live', 'fp', 1, 1000, 1000, 0, '{}')",
                    [],
                )?;
                for (sid, head, pub_json) in [
                    ("sess-orphan", orphan_head, orphan_pub),
                    ("sess-live", live_head, live_pub),
                ] {
                    conn.execute(
                        "INSERT INTO history_checkpoint_bindings(session_id, scope_json) VALUES(?1, ?2)",
                        rusqlite::params![sid, &scope_json],
                    )?;
                    conn.execute(
                        "INSERT INTO history_checkpoint_heads(session_id, head_json) VALUES(?1, ?2)",
                        rusqlite::params![sid, &head],
                    )?;
                    conn.execute(
                        "INSERT INTO history_checkpoint_publications(request_key, session_id, request_json, publication_json)
                         VALUES(?1, ?2, '{}', ?3)",
                        rusqlite::params![format!("req-{sid}"), sid, &pub_json],
                    )?;
                }
                Ok(())
            })
            .await
            .unwrap();

        let overview = store.inspect_checkpoints_storage().await.unwrap();
        assert_eq!(overview.orphan_session_count, 1);
        assert!(overview.orphan_bytes >= orphan_only_file.bytes + orphan_history.bytes);
        assert_eq!(overview.sessions.len(), 1);
        assert_eq!(overview.sessions[0].session_id, "sess-live");
        // Shared file is pinned by live session, so live reclaimable includes live_only + live_history + live_inv + live_manifest + shared_file
        // (orphan does not count as live pin).
        assert!(overview.sessions[0].reclaimable_bytes >= live_only_file.bytes + shared_file.bytes);

        let gc = store.gc_orphan_checkpoints().await.unwrap();
        assert_eq!(gc.deleted_sessions, 1);
        assert!(gc.deleted_objects >= 4);
        assert!(!objects_dir.join(&orphan_only_file.digest).exists());
        assert!(!objects_dir.join(&orphan_history.digest).exists());
        assert!(!objects_dir.join(&orphan_manifest.digest).exists());
        assert!(
            objects_dir.join(&shared_file.digest).exists(),
            "shared object must survive"
        );
        assert!(
            objects_dir.join(&live_only_file.digest).exists(),
            "live object must survive"
        );

        // Now explicitly purge live session checkpoints and confirm session_control stays intact.
        let purged = store
            .purge_session_checkpoints(&["sess-live".into()])
            .await
            .unwrap();
        assert_eq!(purged.deleted_sessions, 1);
        assert!(purged.reclaimed_bytes >= live_only_file.bytes + shared_file.bytes);
        assert!(!objects_dir.join(&shared_file.digest).exists());
        assert!(!objects_dir.join(&live_only_file.digest).exists());

        let session_still_exists: bool = store
            .log
            .connection
            .read(|conn| {
                Ok(conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM session_control WHERE id = 'sess-live')",
                    [],
                    |row| row.get(0),
                )?)
            })
            .await
            .unwrap();
        assert!(
            session_still_exists,
            "purging checkpoints must never delete the conversation"
        );

        store.close().await.unwrap();
    }
}
