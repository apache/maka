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

//! Root-owned storage inspection, stepped database compaction, and coordinated checkpoint GC.

use super::{RootStore, gates, material};
use crate::{
    StoreError,
    checkpoints::{
        Head, LoadRequest, LoadState, LoadedCheckpoint, Manifest, ObjectRef, Publication,
        PublicationState, invalid,
        repository::{Commit, CommitReceipt, ImmutableObjectStore, Source, files::FileObjects},
        valid_digest,
        workspace::{WorkspaceEntry, read_inventory},
    },
    root,
};
use rusqlite::{Connection, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs,
    io::BufReader,
    path::Path,
    time::UNIX_EPOCH,
};

const DEFAULT_COMPACT_BATCHES: usize = 64;
const DEFAULT_COMPACT_RELEASE_LIMIT: usize = 256;
const DEFAULT_COMPACT_VACUUM_STEPS: usize = 32;
const DEFAULT_COMPACT_VACUUM_PAGES: u32 = 512;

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

/// Fast O(1)/small-table database stats (sub-millisecond on multi-GB databases).
/// Deliberately omits full-table `contents` scans and full-database `dbstat` walks.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct QuickDatabaseStorageStats {
    pub db_bytes: u64,
    pub wal_bytes: u64,
    pub shm_bytes: u64,
    pub page_size: u64,
    pub page_count: u64,
    pub freelist_count: u64,
    pub freelist_bytes: u64,
    pub pending_content_releases: u64,
    /// Global deduplicated payload bytes across all installed package files.
    pub installed_packages_unique_content_bytes: u64,
    pub installed_packages: Vec<InstalledPackageStorage>,
    pub plugin_data_by_package: Vec<PluginDataStorage>,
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
    /// Global deduplicated payload bytes across all installed package files.
    pub installed_packages_unique_content_bytes: u64,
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
    pub shared_storage: bool,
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
    /// Fast sub-millisecond database stats without `dbstat` or full `contents` scans.
    pub async fn storage_database_quick_stats(
        &self,
    ) -> Result<QuickDatabaseStorageStats, StoreError> {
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
                read_quick_database_stats(connection, db_bytes, wal_bytes, shm_bytes)
            })
            .await
    }

    /// Measure page-level SQLite storage via `dbstat` ONLY for tables/indexes matching `include`,
    /// avoiding multi-gigabyte B-tree walks over excluded tables such as `contents`.
    pub async fn storage_database_table_bytes<F>(
        &self,
        include: F,
    ) -> Result<(bool, BTreeMap<String, u64>), StoreError>
    where
        F: Fn(&str) -> bool + Send + 'static,
    {
        self.log
            .connection
            .read(move |connection| read_filtered_dbstat_table_bytes(connection, &include))
            .await
    }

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
                let quick = read_quick_database_stats(connection, db_bytes, wal_bytes, shm_bytes)?;
                let contents_total_bytes: i64 = connection.query_row(
                    "SELECT COALESCE(SUM(payload_bytes), 0) FROM content_payload_sizes",
                    [],
                    |row| row.get(0),
                )?;
                let operation_content_bytes: i64 = connection.query_row(
                    "SELECT COALESCE(SUM(c.payload_bytes), 0)
                     FROM content_payload_sizes c
                     WHERE c.id IN (
                         SELECT DISTINCT outcome_content_id
                         FROM application_operations
                         WHERE outcome_content_id IS NOT NULL
                     )",
                    [],
                    |row| row.get(0),
                )?;

                let (dbstat_available, table_bytes) = read_dbstat_table_bytes(connection);

                Ok(DatabaseStorageStats {
                    db_bytes: quick.db_bytes,
                    wal_bytes: quick.wal_bytes,
                    shm_bytes: quick.shm_bytes,
                    page_size: quick.page_size,
                    page_count: quick.page_count,
                    freelist_count: quick.freelist_count,
                    freelist_bytes: quick.freelist_bytes,
                    pending_content_releases: quick.pending_content_releases,
                    contents_total_bytes: contents_total_bytes.max(0) as u64,
                    operation_content_bytes: operation_content_bytes.max(0) as u64,
                    installed_packages_unique_content_bytes: quick
                        .installed_packages_unique_content_bytes,
                    dbstat_available,
                    table_bytes,
                    installed_packages: quick.installed_packages,
                    plugin_data_by_package: quick.plugin_data_by_package,
                })
            })
            .await
    }

    /// Reclaim database space in bounded writer-yielding steps so concurrent
    /// sessions are not starved behind a single long SQLite writer transaction.
    pub async fn compact_storage(&self) -> Result<StorageCompactionReport, StoreError> {
        let owner = self.owned_root()?;
        let root_path = owner.canonical_path().to_owned();
        let bytes_before = runtime_db_total_bytes(&root_path).await?;

        let mut released_content_rows = 0u64;
        for _ in 0..DEFAULT_COMPACT_BATCHES {
            let deleted = self
                .log
                .connection
                .run(|connection| {
                    let tx =
                        Transaction::new_unchecked(connection, TransactionBehavior::Immediate)?;
                    let count = tx.execute(
                        "WITH batch AS MATERIALIZED (
                             SELECT content_id
                             FROM pending_content_releases
                             ORDER BY content_id
                             LIMIT ?1
                         )
                         DELETE FROM pending_content_releases
                         WHERE content_id IN (SELECT content_id FROM batch)",
                        [DEFAULT_COMPACT_RELEASE_LIMIT as i64],
                    )?;
                    tx.commit().map_err(StoreError::CommitUnknown)?;
                    Ok(count as u64)
                })
                .await?;
            if deleted == 0 {
                break;
            }
            released_content_rows = released_content_rows.saturating_add(deleted);
        }

        let mut vacuumed_pages = 0u64;
        for _ in 0..DEFAULT_COMPACT_VACUUM_STEPS {
            let reclaimed = self
                .log
                .connection
                .run(|connection| {
                    let mode: i64 =
                        connection.query_row("PRAGMA auto_vacuum", [], |row| row.get(0))?;
                    if mode != 2 {
                        return Ok(0u64);
                    }
                    let free_before: i64 =
                        connection.query_row("PRAGMA freelist_count", [], |row| row.get(0))?;
                    if free_before <= 0 {
                        return Ok(0u64);
                    }
                    material::incremental_vacuum(connection, DEFAULT_COMPACT_VACUUM_PAGES)?;
                    let free_after: i64 =
                        connection.query_row("PRAGMA freelist_count", [], |row| row.get(0))?;
                    Ok((free_before - free_after).max(0) as u64)
                })
                .await?;
            if reclaimed == 0 {
                break;
            }
            vacuumed_pages = vacuumed_pages.saturating_add(reclaimed);
        }

        let (remaining_freelist_bytes, remaining_pending_releases) = self
            .log
            .connection
            .run(|connection| {
                let _ = connection.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
                let page_size: i64 =
                    connection.query_row("PRAGMA page_size", [], |row| row.get(0))?;
                let remaining_free: i64 =
                    connection.query_row("PRAGMA freelist_count", [], |row| row.get(0))?;
                let remaining_pending: i64 = connection.query_row(
                    "SELECT COUNT(*) FROM pending_content_releases",
                    [],
                    |row| row.get(0),
                )?;
                Ok((
                    (remaining_free.max(0) as u64).saturating_mul(page_size.max(0) as u64),
                    remaining_pending.max(0) as u64,
                ))
            })
            .await?;

        if released_content_rows > 0 || remaining_pending_releases > 0 {
            self.log.commits.notice().material_released();
        }

        let remaining_wal_bytes = tokio::task::spawn_blocking({
            let path = root_path.clone();
            move || file_bytes(&path.join(format!("{}-wal", root::ROOT_DATABASE)))
        })
        .await
        .map_err(|err| StoreError::Io(std::io::Error::other(err)))?;
        let bytes_after = runtime_db_total_bytes(&root_path).await?;

        Ok(StorageCompactionReport {
            bytes_before,
            bytes_after,
            reclaimed_bytes: bytes_before.saturating_sub(bytes_after),
            released_content_rows,
            vacuumed_pages,
            remaining_freelist_bytes,
            remaining_wal_bytes,
            remaining_pending_releases,
        })
    }

    /// Returns true when history checkpoints are backed by a shared external repository
    /// rather than local root-owned object storage.
    pub fn is_shared_checkpoint_storage(&self) -> bool {
        self.log
            .checkpoint
            .as_ref()
            .and_then(|authority| authority.storage())
            .is_some()
    }

    /// Inspect local `history-checkpoints/` storage usage, orphan objects, and per-session breakdown.
    pub async fn inspect_checkpoints_storage(
        &self,
    ) -> Result<CheckpointStorageOverview, StoreError> {
        let owner = self.owned_root()?;
        let root_path = owner.canonical_path().to_owned();
        let root_id = owner.root_id().to_owned();
        let shared_storage = self.is_shared_checkpoint_storage();
        let db_snapshot = self
            .log
            .connection
            .read(|connection| read_checkpoint_snapshot(connection))
            .await?;

        tokio::task::spawn_blocking(move || {
            build_checkpoint_overview(&root_path, &root_id, shared_storage, db_snapshot)
        })
        .await
        .map_err(|err| StoreError::Io(std::io::Error::other(err)))?
    }

    /// Remove checkpoint metadata for permanently removed sessions and sweep unreferenced
    /// object files under the checkpoint storage exclusive gate.
    pub async fn gc_orphan_checkpoints(&self) -> Result<CheckpointCleanupReport, StoreError> {
        if self.is_shared_checkpoint_storage() {
            return Err(invalid(
                "local checkpoint GC is unavailable when using shared checkpoint storage",
            ));
        }
        let owner = self.owned_root()?;
        let root_path = owner.canonical_path().to_owned();
        let root_id = owner.root_id().to_owned();
        let Some(_storage_gate) = self.gates.try_write([gates::Key::CheckpointStorage])? else {
            return Err(StoreError::SessionBusy);
        };

        let plan = self
            .log
            .connection
            .run(|connection| plan_orphan_checkpoint_gc(connection))
            .await?;

        let report = tokio::task::spawn_blocking(move || {
            execute_checkpoint_sweep(&root_path, &root_id, plan, true)
        })
        .await
        .map_err(|err| StoreError::Io(std::io::Error::other(err)))??;

        drop(_storage_gate);
        Ok(report)
    }

    /// Remove checkpoint history for specific live sessions (preserving the conversation itself)
    /// and sweep newly unreferenced object files under the checkpoint storage exclusive gate.
    pub async fn purge_session_checkpoints(
        &self,
        session_ids: &[String],
    ) -> Result<CheckpointCleanupReport, StoreError> {
        if self.is_shared_checkpoint_storage() {
            return Err(invalid(
                "local checkpoint purge is unavailable when using shared checkpoint storage",
            ));
        }
        let owner = self.owned_root()?;
        let root_path = owner.canonical_path().to_owned();
        let root_id = owner.root_id().to_owned();
        let requested: BTreeSet<String> = session_ids.iter().cloned().collect();
        if requested.is_empty() {
            return Ok(CheckpointCleanupReport::default());
        }

        let Some(_storage_gate) = self.gates.try_write([gates::Key::CheckpointStorage])? else {
            return Err(StoreError::SessionBusy);
        };

        let plan = self
            .log
            .connection
            .run(move |connection| plan_session_checkpoint_purge(connection, &requested))
            .await?;

        let report = tokio::task::spawn_blocking(move || {
            execute_checkpoint_sweep(&root_path, &root_id, plan, false)
        })
        .await
        .map_err(|err| StoreError::Io(std::io::Error::other(err)))??;

        drop(_storage_gate);
        Ok(report)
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

fn read_quick_database_stats(
    connection: &Connection,
    db_bytes: u64,
    wal_bytes: u64,
    shm_bytes: u64,
) -> Result<QuickDatabaseStorageStats, StoreError> {
    let page_size: i64 = connection.query_row("PRAGMA page_size", [], |row| row.get(0))?;
    let page_count: i64 = connection.query_row("PRAGMA page_count", [], |row| row.get(0))?;
    let freelist_count: i64 =
        connection.query_row("PRAGMA freelist_count", [], |row| row.get(0))?;
    let pending_content_releases: i64 =
        connection.query_row("SELECT COUNT(*) FROM pending_content_releases", [], |row| {
            row.get(0)
        })?;
    let installed_packages_unique_content_bytes: i64 = connection.query_row(
        "SELECT COALESCE(SUM(c.payload_bytes), 0)
         FROM content_payload_sizes c
         WHERE c.id IN (
             SELECT DISTINCT content_id
             FROM application_package_files
         )",
        [],
        |row| row.get(0),
    )?;
    let installed_packages = read_installed_packages(connection)?;
    let plugin_data_by_package = read_plugin_data_storage(connection)?;

    let page_size_u = page_size.max(0) as u64;
    let freelist_u = freelist_count.max(0) as u64;
    Ok(QuickDatabaseStorageStats {
        db_bytes,
        wal_bytes,
        shm_bytes,
        page_size: page_size_u,
        page_count: page_count.max(0) as u64,
        freelist_count: freelist_u,
        freelist_bytes: freelist_u.saturating_mul(page_size_u),
        pending_content_releases: pending_content_releases.max(0) as u64,
        installed_packages_unique_content_bytes: installed_packages_unique_content_bytes.max(0)
            as u64,
        installed_packages,
        plugin_data_by_package,
    })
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

fn is_missing_dbstat_vtab(error: &rusqlite::Error) -> bool {
    let msg = error.to_string().to_ascii_lowercase();
    msg.contains("no such table") && msg.contains("dbstat")
}

fn read_filtered_dbstat_table_bytes(
    connection: &Connection,
    include: &dyn Fn(&str) -> bool,
) -> Result<(bool, BTreeMap<String, u64>), StoreError> {
    let mut master = connection.prepare(
        "SELECT name FROM sqlite_master WHERE type IN ('table', 'index') AND rootpage > 0",
    )?;
    let mut target_names = Vec::new();
    for row in master.query_map([], |row| row.get::<_, String>(0))? {
        let name = row?;
        if include(&name) {
            target_names.push(name);
        }
    }

    let mut stmt = match connection
        .prepare("SELECT COALESCE(CAST(SUM(pgsize) AS INTEGER), 0) FROM dbstat WHERE name = ?1")
    {
        Ok(stmt) => stmt,
        Err(err) if is_missing_dbstat_vtab(&err) => return Ok((false, BTreeMap::new())),
        Err(err) => return Err(err.into()),
    };
    let mut map = BTreeMap::new();
    for name in target_names {
        let size: i64 = stmt.query_row([name.as_str()], |row| row.get(0))?;
        if size > 0 {
            map.insert(name, size as u64);
        }
    }
    Ok((true, map))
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
                 SELECT SUM(c.payload_bytes)
                 FROM content_payload_sizes c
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

#[derive(Clone, Debug, Default)]
struct CheckpointRootSet {
    /// Typed Manifest object refs that MUST expand cleanly via formal Manifest + Inventory readers.
    manifests: BTreeMap<String, u64>,
    /// Additional leaf/untyped object refs (e.g. restore/handoff opaque refs) that are always pinned.
    opaque_digests: BTreeSet<String>,
}

impl CheckpointRootSet {
    fn insert_manifest(&mut self, obj: &ObjectRef) {
        if valid_digest(&obj.digest) {
            self.manifests.insert(obj.digest.clone(), obj.bytes);
        }
    }
}

struct CheckpointDbSnapshot {
    live_sessions: HashSet<String>,
    session_roots: HashMap<String, CheckpointRootSet>,
    session_publication_counts: HashMap<String, u64>,
    active_sessions: HashSet<String>,
    global_live_roots: CheckpointRootSet,
    orphan_sessions: HashSet<String>,
    active_operation_count: u64,
}

/// Read the authoritative checkpoint reference graph from SQLite.
///
/// Session liveness obeys the `session_retirements` contract: `changeSession(remove)`
/// intentionally retains the `session_control` base row and marks
/// `session_retirements(remove_session = 1, completed = 1)`. Sessions that are
/// actively retiring (`completed = 0`) remain protected until retirement completes.
fn read_checkpoint_snapshot(connection: &Connection) -> Result<CheckpointDbSnapshot, StoreError> {
    let mut live_sessions = HashSet::new();
    {
        let mut stmt = connection.prepare(
            "SELECT s.id
             FROM session_control s
             WHERE NOT EXISTS (
                 SELECT 1
                 FROM session_retirements r
                 WHERE r.session_id = s.id
                   AND r.remove_session = 1
                   AND r.completed = 1
             )",
        )?;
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

    let mut session_roots: HashMap<String, CheckpointRootSet> = HashMap::new();
    let mut session_publication_counts: HashMap<String, u64> = HashMap::new();
    let mut active_sessions = HashSet::new();
    let mut global_live_roots = CheckpointRootSet::default();
    let mut active_operation_count = 0u64;

    // 1. Live and orphan checkpoint heads.
    {
        let mut stmt =
            connection.prepare("SELECT session_id, head_json FROM history_checkpoint_heads")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (session_id, head_json) = row?;
            bound_sessions.insert(session_id.clone());
            let head: Head = serde_json::from_str(&head_json)?;
            if live_sessions.contains(&session_id) {
                global_live_roots.insert_manifest(&head.manifest);
                session_roots
                    .entry(session_id)
                    .or_default()
                    .insert_manifest(&head.manifest);
            }
        }
    }

    // 2. Checkpoint publications (active captures/prepares + published manifests).
    {
        let mut stmt = connection
            .prepare("SELECT session_id, publication_json FROM history_checkpoint_publications")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (session_id, publication_json) = row?;
            bound_sessions.insert(session_id.clone());
            let publication: Publication = serde_json::from_str(&publication_json)?;
            let is_active = matches!(
                publication.state,
                PublicationState::Capturing | PublicationState::Prepared { .. }
            );
            if is_active {
                active_sessions.insert(session_id.clone());
                active_operation_count = active_operation_count.saturating_add(1);
            }
            let manifest_ref = match &publication.state {
                PublicationState::Prepared { manifest } => Some(manifest),
                PublicationState::Published { head } => Some(&head.manifest),
                PublicationState::Capturing
                | PublicationState::Conflict { .. }
                | PublicationState::Interrupted
                | PublicationState::Unavailable { .. } => None,
            };
            if let Some(mref) = manifest_ref
                && (live_sessions.contains(&session_id) || is_active)
            {
                global_live_roots.insert_manifest(mref);
                if live_sessions.contains(&session_id) {
                    session_roots
                        .entry(session_id.clone())
                        .or_default()
                        .insert_manifest(mref);
                }
            }
            if live_sessions.contains(&session_id)
                && matches!(publication.state, PublicationState::Published { .. })
            {
                *session_publication_counts.entry(session_id).or_insert(0) += 1;
            }
        }
    }

    // 3. Checkpoint loads (typed LoadRequest / LoadedCheckpoint).
    {
        let mut stmt =
            connection.prepare("SELECT request_json, result_json FROM history_checkpoint_loads")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (req_json, res_json) = row?;
            let req: LoadRequest = serde_json::from_str(&req_json)?;
            let loaded: LoadedCheckpoint = serde_json::from_str(&res_json)?;
            let preparing = matches!(loaded.state, LoadState::Preparing);
            if preparing {
                active_operation_count = active_operation_count.saturating_add(1);
                active_sessions.insert(req.session_id.clone());
            }
            if preparing || live_sessions.contains(&req.session_id) {
                global_live_roots.insert_manifest(&loaded.head.manifest);
            }
        }
    }

    // 4. Workspace restores (pin all referenced objects; pending rows block GC).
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
            collect_opaque_digests_from_json(&req_json, &mut global_live_roots.opaque_digests);
            collect_opaque_digests_from_json(&prepared_json, &mut global_live_roots.opaque_digests);
        }
    }

    // 5. Handoffs (pin all referenced objects; unactivated rows block GC).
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
            collect_opaque_digests_from_json(&req_json, &mut global_live_roots.opaque_digests);
            collect_opaque_digests_from_json(&prepared_json, &mut global_live_roots.opaque_digests);
        }
    }

    // 6. Local checkpoint repository sources (typed Source).
    {
        let mut stmt =
            connection.prepare("SELECT source_json FROM checkpoint_repository_sources")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        for row in rows {
            let source: Source = serde_json::from_str(&row?)?;
            bound_sessions.insert(source.session);
        }
    }

    // 7. Local checkpoint repository receipts (typed Commit & CommitReceipt).
    {
        let mut stmt = connection
            .prepare("SELECT request_json, receipt_json FROM checkpoint_repository_receipts")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (req_json, receipt_json) = row?;
            let commit: Commit = serde_json::from_str(&req_json)?;
            let receipt: CommitReceipt = serde_json::from_str(&receipt_json)?;
            let sid = &commit.binding.source.session;
            bound_sessions.insert(sid.clone());
            if live_sessions.contains(sid) || active_sessions.contains(sid) {
                global_live_roots.insert_manifest(&commit.manifest);
                if live_sessions.contains(sid) {
                    session_roots
                        .entry(sid.clone())
                        .or_default()
                        .insert_manifest(&commit.manifest);
                }
                if let CommitReceipt::Published { head } = &receipt {
                    global_live_roots.insert_manifest(&head.manifest);
                    if live_sessions.contains(sid) {
                        session_roots
                            .entry(sid.clone())
                            .or_default()
                            .insert_manifest(&head.manifest);
                    }
                }
            }
        }
    }

    let orphan_sessions: HashSet<String> = bound_sessions
        .into_iter()
        .filter(|sid| !live_sessions.contains(sid))
        .collect();

    Ok(CheckpointDbSnapshot {
        live_sessions,
        session_roots,
        session_publication_counts,
        active_sessions,
        global_live_roots,
        orphan_sessions,
        active_operation_count,
    })
}

fn build_checkpoint_overview(
    root_path: &Path,
    root_id: &str,
    shared_storage: bool,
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

    let staging_bytes = directory_file_bytes(&staging_dir);
    let total_bytes = objects_bytes.saturating_add(staging_bytes);

    if shared_storage {
        let mut sessions = Vec::new();
        for (session_id, _) in snapshot.session_roots {
            if !snapshot.live_sessions.contains(&session_id) {
                continue;
            }
            let count = snapshot
                .session_publication_counts
                .get(&session_id)
                .copied()
                .unwrap_or(1)
                .max(1);
            let active = snapshot.active_sessions.contains(&session_id);
            sessions.push(SessionCheckpointStorage {
                session_id,
                checkpoint_count: count,
                referenced_bytes: 0,
                reclaimable_bytes: 0,
                latest_modified_at_ms: None,
                active,
            });
        }
        sessions.sort_by(|a, b| a.session_id.cmp(&b.session_id));
        return Ok(CheckpointStorageOverview {
            shared_storage: true,
            total_bytes,
            objects_bytes,
            staging_bytes,
            object_count: object_files.len() as u64,
            orphan_bytes: 0,
            orphan_object_count: 0,
            orphan_session_count: 0,
            active_operation_count: snapshot.active_operation_count,
            sessions,
        });
    }

    let verified_store = FileObjects::existing(objects_dir.clone(), root_id.to_owned()).ok();
    let mut manifest_cache: HashMap<String, Result<HashSet<String>, String>> = HashMap::new();
    let global_live_result = match &verified_store {
        Some(store) => {
            expand_root_set_strict(store, &snapshot.global_live_roots, &mut manifest_cache)
        }
        None if snapshot.global_live_roots.manifests.is_empty() => Ok(snapshot
            .global_live_roots
            .opaque_digests
            .iter()
            .cloned()
            .collect()),
        None => Err(invalid("local checkpoint objects directory unavailable")),
    };

    let mut session_expanded: HashMap<String, HashSet<String>> = HashMap::new();
    let mut digest_owners: HashMap<String, HashSet<String>> = HashMap::new();

    for (session_id, roots) in &snapshot.session_roots {
        if !snapshot.live_sessions.contains(session_id) {
            continue;
        }
        let expanded = match &verified_store {
            Some(store) => expand_root_set_best_effort(store, roots, &mut manifest_cache),
            None => HashSet::new(),
        };
        for digest in &expanded {
            digest_owners
                .entry(digest.clone())
                .or_default()
                .insert(session_id.clone());
        }
        session_expanded.insert(session_id.clone(), expanded);
    }

    // Fail closed on orphan reporting if the global live graph could not be expanded completely.
    let (orphan_bytes, orphan_object_count) = match &global_live_result {
        Ok(global_live) => {
            let mut bytes = 0u64;
            let mut count = 0u64;
            for (digest, (len, _)) in &object_files {
                if !global_live.contains(digest) {
                    bytes = bytes.saturating_add(*len);
                    count = count.saturating_add(1);
                }
            }
            (bytes, count)
        }
        Err(_) => (0, 0),
    };

    // Any object pinned by restores/handoffs/loads outside a single session's own manifests
    // must not be counted as exclusively reclaimable by deleting that session.
    let extra_live_roots = &snapshot.global_live_roots.opaque_digests;

    let mut sessions = Vec::new();
    for (session_id, digests) in session_expanded {
        let mut referenced_bytes = 0u64;
        let mut reclaimable_bytes = 0u64;
        let mut latest_modified_at_ms: Option<u64> = None;

        for digest in &digests {
            if let Some(&(len, mtime_ms)) = object_files.get(digest) {
                referenced_bytes = referenced_bytes.saturating_add(len);
                let exclusive_owner = digest_owners
                    .get(digest)
                    .is_some_and(|owners| owners.len() == 1 && owners.contains(&session_id));
                if exclusive_owner && !extra_live_roots.contains(digest) {
                    reclaimable_bytes = reclaimable_bytes.saturating_add(len);
                }
                if let Some(ms) = mtime_ms {
                    latest_modified_at_ms =
                        Some(latest_modified_at_ms.map_or(ms, |current| current.max(ms)));
                }
            }
        }

        let count = snapshot
            .session_publication_counts
            .get(&session_id)
            .copied()
            .unwrap_or(1)
            .max(1);
        let active = snapshot.active_sessions.contains(&session_id);
        if referenced_bytes > 0 || count > 0 {
            sessions.push(SessionCheckpointStorage {
                session_id,
                checkpoint_count: count,
                referenced_bytes,
                reclaimable_bytes: if active || global_live_result.is_err() {
                    0
                } else {
                    reclaimable_bytes
                },
                latest_modified_at_ms,
                active,
            });
        }
    }

    sessions.sort_by(|a, b| {
        b.referenced_bytes
            .cmp(&a.referenced_bytes)
            .then_with(|| a.session_id.cmp(&b.session_id))
    });

    Ok(CheckpointStorageOverview {
        shared_storage: false,
        total_bytes,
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
    deleted_roots: CheckpointRootSet,
    live_roots: CheckpointRootSet,
}

fn plan_orphan_checkpoint_gc(
    connection: &mut Connection,
) -> Result<CheckpointSweepPlan, StoreError> {
    let tx = Transaction::new_unchecked(connection, TransactionBehavior::Immediate)?;
    let snapshot = read_checkpoint_snapshot(&tx)?;
    if snapshot.active_operation_count > 0 {
        return Err(StoreError::SessionBusy);
    }

    let targets: BTreeSet<String> = snapshot.orphan_sessions.into_iter().collect();
    let mut deleted_roots = CheckpointRootSet::default();
    let deleted_sessions = delete_sessions_checkpoint_rows(&tx, &targets, &mut deleted_roots)?;

    // Re-read remaining live roots inside the same transaction so the sweep
    // snapshot is strictly consistent with the committed database state.
    let remaining = read_checkpoint_snapshot(&tx)?;
    if remaining.active_operation_count > 0 {
        return Err(StoreError::SessionBusy);
    }
    tx.commit().map_err(StoreError::CommitUnknown)?;

    Ok(CheckpointSweepPlan {
        deleted_sessions,
        skipped_active: 0,
        deleted_roots,
        live_roots: remaining.global_live_roots,
    })
}

fn plan_session_checkpoint_purge(
    connection: &mut Connection,
    requested: &BTreeSet<String>,
) -> Result<CheckpointSweepPlan, StoreError> {
    let tx = Transaction::new_unchecked(connection, TransactionBehavior::Immediate)?;
    let snapshot = read_checkpoint_snapshot(&tx)?;
    if snapshot.active_operation_count > 0 {
        return Err(StoreError::SessionBusy);
    }

    let mut deleted_roots = CheckpointRootSet::default();
    let deleted_sessions = delete_sessions_checkpoint_rows(&tx, requested, &mut deleted_roots)?;

    let remaining = read_checkpoint_snapshot(&tx)?;
    if remaining.active_operation_count > 0 {
        return Err(StoreError::SessionBusy);
    }
    tx.commit().map_err(StoreError::CommitUnknown)?;

    Ok(CheckpointSweepPlan {
        deleted_sessions,
        skipped_active: 0,
        deleted_roots,
        live_roots: remaining.global_live_roots,
    })
}

fn delete_sessions_checkpoint_rows(
    tx: &Transaction<'_>,
    targets: &BTreeSet<String>,
    deleted_roots: &mut CheckpointRootSet,
) -> Result<u64, StoreError> {
    if targets.is_empty() {
        return Ok(0);
    }
    let mut touched_sessions: HashSet<String> = HashSet::new();
    for session_id in targets {
        {
            let mut stmt = tx.prepare_cached(
                "SELECT head_json FROM history_checkpoint_heads WHERE session_id = ?1",
            )?;
            let rows = stmt.query_map([session_id], |row| row.get::<_, String>(0))?;
            for row in rows {
                let head: Head = serde_json::from_str(&row?)?;
                deleted_roots.insert_manifest(&head.manifest);
            }
        }
        {
            let mut stmt = tx.prepare_cached(
                "SELECT publication_json FROM history_checkpoint_publications WHERE session_id = ?1",
            )?;
            let rows = stmt.query_map([session_id], |row| row.get::<_, String>(0))?;
            for row in rows {
                let publication: Publication = serde_json::from_str(&row?)?;
                match &publication.state {
                    PublicationState::Prepared { manifest } => {
                        deleted_roots.insert_manifest(manifest);
                    }
                    PublicationState::Published { head } => {
                        deleted_roots.insert_manifest(&head.manifest);
                    }
                    _ => {}
                }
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
        if pubs + heads + bindings > 0 {
            touched_sessions.insert(session_id.clone());
        }
    }

    let mut load_keys_to_delete = Vec::new();
    {
        let mut stmt =
            tx.prepare("SELECT load_key, request_json, result_json FROM history_checkpoint_loads")?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            let (load_key, req_json, res_json) = row?;
            let req: LoadRequest = serde_json::from_str(&req_json)?;
            if targets.contains(&req.session_id) {
                let loaded: LoadedCheckpoint = serde_json::from_str(&res_json)?;
                if !matches!(loaded.state, LoadState::Preparing) {
                    deleted_roots.insert_manifest(&loaded.head.manifest);
                    load_keys_to_delete.push(load_key);
                    touched_sessions.insert(req.session_id);
                }
            }
        }
    }
    for key in load_keys_to_delete {
        tx.execute(
            "DELETE FROM history_checkpoint_loads WHERE load_key = ?1",
            [&key],
        )?;
    }

    let mut receipt_keys_to_delete = Vec::new();
    {
        let mut stmt = tx.prepare(
            "SELECT operation_key, request_json, receipt_json FROM checkpoint_repository_receipts",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            let (op_key, req_json, receipt_json) = row?;
            let commit: Commit = serde_json::from_str(&req_json)?;
            if targets.contains(&commit.binding.source.session) {
                deleted_roots.insert_manifest(&commit.manifest);
                if let Ok(CommitReceipt::Published { head }) =
                    serde_json::from_str::<CommitReceipt>(&receipt_json)
                {
                    deleted_roots.insert_manifest(&head.manifest);
                }
                receipt_keys_to_delete.push(op_key);
                touched_sessions.insert(commit.binding.source.session);
            }
        }
    }
    for key in receipt_keys_to_delete {
        tx.execute(
            "DELETE FROM checkpoint_repository_receipts WHERE operation_key = ?1",
            [&key],
        )?;
    }

    let mut source_keys_to_delete = Vec::new();
    let mut repo_session_ids = BTreeSet::new();
    {
        let mut stmt = tx.prepare(
            "SELECT source_key, source_json, session_id FROM checkpoint_repository_sources",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            let (source_key, source_json, repo_sid) = row?;
            let source: Source = serde_json::from_str(&source_json)?;
            if targets.contains(&source.session) {
                source_keys_to_delete.push(source_key);
                repo_session_ids.insert(repo_sid);
                touched_sessions.insert(source.session);
            }
        }
    }
    for key in source_keys_to_delete {
        tx.execute(
            "DELETE FROM checkpoint_repository_sources WHERE source_key = ?1",
            [&key],
        )?;
    }
    for repo_sid in repo_session_ids {
        let remaining_sources: i64 = tx.query_row(
            "SELECT COUNT(*) FROM checkpoint_repository_sources WHERE session_id = ?1",
            [&repo_sid],
            |row| row.get(0),
        )?;
        if remaining_sources == 0 {
            tx.execute(
                "DELETE FROM checkpoint_repository_sessions WHERE session_id = ?1",
                [&repo_sid],
            )?;
        }
    }

    Ok(touched_sessions.len() as u64)
}

fn execute_checkpoint_sweep(
    root_path: &Path,
    root_id: &str,
    plan: CheckpointSweepPlan,
    sweep_loose_orphans: bool,
) -> Result<CheckpointCleanupReport, StoreError> {
    let checkpoint_dir = root_path.join("history-checkpoints");
    let objects_dir = checkpoint_dir.join("objects");
    let staging_dir = checkpoint_dir.join("staging");

    let verified_store = match FileObjects::existing(objects_dir.clone(), root_id.to_owned()) {
        Ok(store) => store,
        Err(_) if plan.live_roots.manifests.is_empty() && !objects_dir.exists() => {
            return Ok(CheckpointCleanupReport {
                deleted_sessions: plan.deleted_sessions,
                deleted_objects: 0,
                reclaimed_bytes: 0,
                skipped_active: plan.skipped_active,
            });
        }
        Err(err) => return Err(err),
    };

    let mut manifest_cache: HashMap<String, Result<HashSet<String>, String>> = HashMap::new();

    // FAIL CLOSED: every live manifest and its workspace inventory MUST verify SHA-256 digest,
    // exact byte length, and valid structure via FileObjects::read before unlinking ANY file.
    let live_expanded =
        expand_root_set_strict(&verified_store, &plan.live_roots, &mut manifest_cache)?;

    let deleted_expanded =
        expand_root_set_best_effort(&verified_store, &plan.deleted_roots, &mut manifest_cache);

    let mut deleted_objects = 0u64;
    let mut reclaimed_bytes = 0u64;

    // 1. Delete objects belonging to explicitly deleted/purged sessions that are not live.
    for digest in &deleted_expanded {
        if live_expanded.contains(digest) {
            continue;
        }
        let path = objects_dir.join(digest);
        if let Some(len) = remove_regular_file(&path) {
            deleted_objects = deleted_objects.saturating_add(1);
            reclaimed_bytes = reclaimed_bytes.saturating_add(len);
        }
    }

    // 2. When running orphan GC under the exclusive storage gate, also sweep any loose
    //    unreferenced object files and leftover staging files (since zero checkpoint
    //    workers or active operations are running).
    if sweep_loose_orphans {
        if let Ok(entries) = fs::read_dir(&objects_dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if live_expanded.contains(&name) || deleted_expanded.contains(&name) {
                    continue;
                }
                if let Some(len) = remove_regular_file(&entry.path()) {
                    deleted_objects = deleted_objects.saturating_add(1);
                    reclaimed_bytes = reclaimed_bytes.saturating_add(len);
                }
            }
        }
        if let Ok(entries) = fs::read_dir(&staging_dir) {
            for entry in entries.flatten() {
                if let Some(len) = remove_regular_file(&entry.path()) {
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

fn expand_root_set_strict(
    objects: &FileObjects,
    roots: &CheckpointRootSet,
    cache: &mut HashMap<String, Result<HashSet<String>, String>>,
) -> Result<HashSet<String>, StoreError> {
    let mut out = HashSet::new();
    for digest in &roots.opaque_digests {
        out.insert(digest.clone());
    }
    for (digest, expected_bytes) in &roots.manifests {
        out.insert(digest.clone());
        let expanded = cache
            .entry(digest.clone())
            .or_insert_with(|| expand_manifest_strict(objects, digest, *expected_bytes));
        match expanded {
            Ok(children) => out.extend(children.iter().cloned()),
            Err(reason) => return Err(invalid(reason.clone())),
        }
    }
    Ok(out)
}

fn expand_root_set_best_effort(
    objects: &FileObjects,
    roots: &CheckpointRootSet,
    cache: &mut HashMap<String, Result<HashSet<String>, String>>,
) -> HashSet<String> {
    let mut out = HashSet::new();
    for digest in &roots.opaque_digests {
        out.insert(digest.clone());
    }
    for (digest, expected_bytes) in &roots.manifests {
        out.insert(digest.clone());
        let expanded = cache
            .entry(digest.clone())
            .or_insert_with(|| expand_manifest_strict(objects, digest, *expected_bytes));
        if let Ok(children) = expanded {
            out.extend(children.iter().cloned());
        }
    }
    out
}

/// Strictly expand a Manifest object and its workspace inventory using the official
/// `FileObjects::read` (full SHA-256 + byte-length verification) and `read_inventory`.
fn expand_manifest_strict(
    objects: &FileObjects,
    digest: &str,
    expected_bytes: u64,
) -> Result<HashSet<String>, String> {
    if !valid_digest(digest) {
        return Err(format!("invalid live checkpoint manifest digest: {digest}"));
    }
    let manifest_ref = ObjectRef {
        digest: digest.to_owned(),
        bytes: expected_bytes,
    };
    let file = objects
        .read(&manifest_ref)
        .map_err(|err| format!("live checkpoint manifest {digest} verification failed: {err}"))?;
    let manifest: Manifest = serde_json::from_reader(BufReader::new(file))
        .map_err(|err| format!("failed to parse live checkpoint manifest {digest}: {err}"))?;

    let mut expanded = HashSet::new();
    if !valid_digest(&manifest.history.object.digest) {
        return Err(format!(
            "live checkpoint manifest {digest} has invalid history object digest"
        ));
    }
    expanded.insert(manifest.history.object.digest);

    if let Some(ws) = manifest.workspace {
        if !valid_digest(&ws.inventory.digest) {
            return Err(format!(
                "live checkpoint manifest {digest} has invalid inventory digest"
            ));
        }
        expanded.insert(ws.inventory.digest.clone());
        let inv_file = objects.read(&ws.inventory).map_err(|err| {
            format!(
                "live checkpoint inventory {} verification failed: {err}",
                ws.inventory.digest
            )
        })?;
        let entries = read_inventory(BufReader::new(inv_file)).map_err(|err| {
            format!(
                "failed to parse live checkpoint inventory {}: {err}",
                ws.inventory.digest
            )
        })?;
        for entry in entries {
            if let WorkspaceEntry::File { object, .. } = entry {
                if !valid_digest(&object.digest) {
                    return Err(format!(
                        "live checkpoint inventory {} has invalid file digest",
                        ws.inventory.digest
                    ));
                }
                expanded.insert(object.digest);
            }
        }
    }

    Ok(expanded)
}

fn json_session_id(json: &str) -> Option<String> {
    let value: Value = serde_json::from_str(json).ok()?;
    value
        .get("session_id")
        .or_else(|| value.get("sessionId"))
        .or_else(|| value.get("session"))
        .or_else(|| {
            value
                .get("binding")
                .and_then(|b| b.get("source"))
                .and_then(|s| s.get("session"))
        })
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
}

fn collect_opaque_digests_from_json(raw: &str, out: &mut BTreeSet<String>) {
    if let Ok(value) = serde_json::from_str::<Value>(raw) {
        collect_digests_from_value(&value, out);
    }
}

fn collect_digests_from_value(value: &Value, out: &mut BTreeSet<String>) {
    match value {
        Value::Object(map) => {
            if let Some(Value::String(digest)) = map.get("digest")
                && valid_digest(digest)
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

fn remove_regular_file(path: &Path) -> Option<u64> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() {
        return None;
    }
    let len = meta.len();
    fs::remove_file(path).ok()?;
    Some(len)
}

fn directory_file_bytes(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_file() {
            total = total.saturating_add(meta.len());
        } else if meta.file_type().is_dir() {
            total = total.saturating_add(directory_file_bytes(&path));
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ROOT_MIGRATIONS;
    use crate::checkpoints::{
        HistorySnapshot, PublicationRequest, Scope, WorkspaceCapture, WorkspaceConsistency,
        digest as sha256_hex,
    };
    use crate::root::{RootNamespaces, RootOwner};
    use maka_plugin_core::composition::InstanceId;
    use std::io::Write;
    use std::sync::Arc;
    use tempfile::TempDir;
    use uuid::Uuid;

    fn test_scope() -> Scope {
        Scope {
            state_domain: "a".repeat(64),
            deployment: Uuid::from_u128(1),
            namespace: InstanceId(vec![Uuid::from_u128(2)]),
        }
    }

    async fn open_store(base: &Path) -> RootStore {
        let namespaces = RootNamespaces {
            ownership: base.join("ownership"),
            control: base.join("control"),
        };
        let owner = Arc::new(RootOwner::create(&base.join("root"), &namespaces).unwrap());
        RootStore::open(owner, ROOT_MIGRATIONS).await.unwrap()
    }

    fn write_snapshot_file(dir: &Path, name: &str, bytes: &[u8]) -> (std::fs::File, ObjectRef) {
        let path = dir.join(name);
        let mut f = fs::File::create(&path).unwrap();
        f.write_all(bytes).unwrap();
        f.sync_all().unwrap();
        let obj = ObjectRef {
            digest: sha256_hex(bytes),
            bytes: bytes.len() as u64,
        };
        (fs::File::open(&path).unwrap(), obj)
    }

    #[tokio::test]
    async fn database_stats_reports_dbstat_and_compact_reclaims_freelist() {
        let temp = TempDir::new().unwrap();
        let store = open_store(temp.path()).await;

        let payload = vec![b'x'; 256 * 1024];
        store
            .log
            .connection
            .run(move |conn| {
                let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
                for i in 0..8 {
                    let mut p = payload.clone();
                    p[0] = i as u8;
                    tx.execute(
                        "INSERT INTO contents(content_sha256, payload) VALUES (?1, ?2)",
                        rusqlite::params![format!("sha-{i}"), p],
                    )?;
                }
                tx.commit().map_err(StoreError::CommitUnknown)?;
                let tx2 = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
                tx2.execute("DELETE FROM contents", [])?;
                tx2.commit().map_err(StoreError::CommitUnknown)?;
                Ok(())
            })
            .await
            .unwrap();

        let stats_before = store.storage_database_stats().await.unwrap();
        assert!(
            stats_before.dbstat_available,
            "dbstat vtab should be enabled"
        );
        assert!(!stats_before.table_bytes.is_empty());
        assert!(
            stats_before.freelist_bytes > 0,
            "deleting 2 MiB of contents should produce freelist pages"
        );

        let report = store.compact_storage().await.unwrap();
        assert_eq!(report.remaining_freelist_bytes, 0);
        assert_eq!(report.remaining_pending_releases, 0);
        assert_eq!(report.remaining_wal_bytes, 0);

        let stats_after = store.storage_database_stats().await.unwrap();
        assert_eq!(stats_after.freelist_bytes, 0);
        // The 2 MiB of deleted contents must be physically returned to the OS.
        assert!(
            stats_after.db_bytes < 1024 * 1024,
            "expected compacted db < 1 MiB, got {}",
            stats_after.db_bytes
        );

        // An interrupted dbstat query must propagate an error rather than masquerading as
        // `(false, {})` (missing dbstat vtab), and a subsequent clean read must succeed.
        store
            .log
            .connection
            .read(|conn| {
                conn.progress_handler(1, Some(|| true))?;
                let interrupted = read_filtered_dbstat_table_bytes(conn, &|_| true);
                conn.progress_handler(0, None::<fn() -> bool>)?;
                assert!(
                    interrupted.is_err(),
                    "interrupted dbstat query must return Err instead of Ok((false, {{}}))"
                );
                let (avail, map) = read_filtered_dbstat_table_bytes(conn, &|_| true)?;
                assert!(avail);
                assert!(!map.is_empty());
                let mismatched: i64 = conn.query_row(
                    "SELECT COUNT(*) FROM contents c
                     LEFT JOIN content_payload_sizes s ON s.id = c.id
                     WHERE s.payload_bytes IS NULL OR s.payload_bytes != length(c.payload)",
                    [],
                    |row| row.get(0),
                )?;
                let extra: i64 = conn.query_row(
                    "SELECT COUNT(*) FROM content_payload_sizes s
                     LEFT JOIN contents c ON c.id = s.id
                     WHERE c.id IS NULL",
                    [],
                    |row| row.get(0),
                )?;
                assert_eq!(mismatched, 0, "content_payload_sizes must match contents");
                assert_eq!(
                    extra, 0,
                    "content_payload_sizes must not retain deleted rows"
                );
                Ok(())
            })
            .await
            .unwrap();

        store.close().await.unwrap();
    }

    #[tokio::test]
    async fn checkpoint_real_publish_purge_and_shared_object_preservation() {
        let temp = TempDir::new().unwrap();
        let ws_a = temp.path().join("ws-a");
        let ws_b = temp.path().join("ws-b");
        fs::create_dir_all(&ws_a).unwrap();
        fs::create_dir_all(&ws_b).unwrap();

        let shared_body = vec![b'S'; 16 * 1024];
        let unique_a_body = vec![b'A'; 20 * 1024];
        let unique_b_body = vec![b'B'; 12 * 1024];
        fs::write(ws_a.join("shared.bin"), &shared_body).unwrap();
        fs::write(ws_a.join("only-a.bin"), &unique_a_body).unwrap();
        fs::write(ws_b.join("shared.bin"), &shared_body).unwrap();
        fs::write(ws_b.join("only-b.bin"), &unique_b_body).unwrap();

        let store = open_store(temp.path()).await;
        let scope = test_scope();

        store
            .create_session("session-a", "create-a", &serde_json::json!({}), 1)
            .await
            .unwrap();
        store
            .create_session("session-b", "create-b", &serde_json::json!({}), 2)
            .await
            .unwrap();

        let hc_a = store
            .history_checkpoints("session-a", scope.clone())
            .await
            .unwrap();
        let hc_b = store
            .history_checkpoints("session-b", scope.clone())
            .await
            .unwrap();

        let (snap_a_file, snap_a_ref) =
            write_snapshot_file(temp.path(), "snap-a.json", b"history-payload-session-a");
        let (snap_b_file, snap_b_ref) =
            write_snapshot_file(temp.path(), "snap-b.json", b"history-payload-session-b");

        let rw_a = store
            .workspace(
                cap_std::fs::Dir::open_ambient_dir(&ws_a, cap_std::ambient_authority()).unwrap(),
            )
            .await
            .unwrap();
        let rw_b = store
            .workspace(
                cap_std::fs::Dir::open_ambient_dir(&ws_b, cap_std::ambient_authority()).unwrap(),
            )
            .await
            .unwrap();
        let fence_a = store.fence_workspace(&rw_a).await.unwrap();
        let fence_b = store.fence_workspace(&rw_b).await.unwrap();

        let pub_a = hc_a
            .publish_fenced(
                PublicationRequest {
                    operation: Uuid::new_v4(),
                    fingerprint: "1".repeat(64),
                    expected_revision: None,
                    confirmed_subtree_digest: "c".repeat(64),
                    history: HistorySnapshot {
                        object: snap_a_ref.clone(),
                        inventory: vec![],
                        cut: vec![],
                    },
                    workspace: Some(WorkspaceCapture {
                        root: ws_a.clone(),
                        consistency: WorkspaceConsistency::CallerConfirmedQuiescent,
                    }),
                },
                snap_a_file,
                &fence_a,
            )
            .await
            .unwrap();
        assert!(matches!(pub_a.state, PublicationState::Published { .. }));

        let pub_b = hc_b
            .publish_fenced(
                PublicationRequest {
                    operation: Uuid::new_v4(),
                    fingerprint: "2".repeat(64),
                    expected_revision: None,
                    confirmed_subtree_digest: "d".repeat(64),
                    history: HistorySnapshot {
                        object: snap_b_ref.clone(),
                        inventory: vec![],
                        cut: vec![],
                    },
                    workspace: Some(WorkspaceCapture {
                        root: ws_b.clone(),
                        consistency: WorkspaceConsistency::CallerConfirmedQuiescent,
                    }),
                },
                snap_b_file,
                &fence_b,
            )
            .await
            .unwrap();
        assert!(matches!(pub_b.state, PublicationState::Published { .. }));

        let shared_digest = sha256_hex(&shared_body);
        let unique_a_digest = sha256_hex(&unique_a_body);
        let unique_b_digest = sha256_hex(&unique_b_body);
        let objects_dir = store
            .owned_root()
            .unwrap()
            .canonical_path()
            .join("history-checkpoints/objects");

        assert!(objects_dir.join(&shared_digest).exists());
        assert!(objects_dir.join(&unique_a_digest).exists());
        assert!(objects_dir.join(&unique_b_digest).exists());

        // Inspect must attribute both sessions and exclude shared_body from exclusive reclaimable_bytes.
        let overview = store.inspect_checkpoints_storage().await.unwrap();
        assert_eq!(overview.sessions.len(), 2);
        assert_eq!(overview.orphan_bytes, 0);

        // Purge session A: its repository receipt & sources MUST be removed and unique objects deleted,
        // while shared_body and session B's objects MUST survive intact!
        let purged = store
            .purge_session_checkpoints(&["session-a".to_owned()])
            .await
            .unwrap();
        assert_eq!(purged.deleted_sessions, 1);
        assert!(
            purged.deleted_objects >= 3,
            "expected manifest + inventory + unique files deleted, got {}",
            purged.deleted_objects
        );
        assert!(!objects_dir.join(&unique_a_digest).exists());
        assert!(!objects_dir.join(&snap_a_ref.digest).exists());
        assert!(objects_dir.join(&shared_digest).exists());
        assert!(objects_dir.join(&unique_b_digest).exists());
        assert!(objects_dir.join(&snap_b_ref.digest).exists());
        assert!(hc_a.read_head().await.unwrap().is_none());
        assert!(hc_b.read_head().await.unwrap().is_some());

        store.close().await.unwrap();
    }

    #[tokio::test]
    async fn checkpoint_orphan_gc_follows_session_retirements_contract() {
        let temp = TempDir::new().unwrap();
        let store = open_store(temp.path()).await;
        let scope = test_scope();

        let created = store
            .create_session("session-retire", "create-retire", &serde_json::json!({}), 1)
            .await
            .unwrap();
        let sid = created.id().to_owned();
        let rev = 1u64;
        let hc = store.history_checkpoints(&sid, scope).await.unwrap();

        let (snap_file, snap_ref) = write_snapshot_file(
            temp.path(),
            "retire-snap.json",
            b"retired-session-history-blob",
        );
        let published = hc
            .publish(
                PublicationRequest {
                    operation: Uuid::new_v4(),
                    fingerprint: "3".repeat(64),
                    expected_revision: None,
                    confirmed_subtree_digest: "e".repeat(64),
                    history: HistorySnapshot {
                        object: snap_ref.clone(),
                        inventory: vec![],
                        cut: vec![],
                    },
                    workspace: None,
                },
                snap_file,
            )
            .await
            .unwrap();
        assert!(matches!(
            published.state,
            PublicationState::Published { .. }
        ));

        let objects_dir = store
            .owned_root()
            .unwrap()
            .canonical_path()
            .join("history-checkpoints/objects");
        assert!(objects_dir.join(&snap_ref.digest).exists());

        // Real session removal keeps session_control base row and marks session_retirements.completed = 1.
        drop(hc);
        store.remove_session_family(&sid, rev).await.unwrap();

        // While retirement is pending (completed = 0), session must STILL be treated as live/protected.
        let while_retiring = store.inspect_checkpoints_storage().await.unwrap();
        assert_eq!(while_retiring.orphan_session_count, 0);
        assert_eq!(while_retiring.orphan_bytes, 0);

        store.finish_session_retirement(&sid).await.unwrap();

        // Now session_control still has the base row, but session_retirements.completed = 1!
        let after_retire = store.inspect_checkpoints_storage().await.unwrap();
        assert_eq!(after_retire.orphan_session_count, 1);
        assert!(after_retire.orphan_bytes >= snap_ref.bytes);

        let gc = store.gc_orphan_checkpoints().await.unwrap();
        assert_eq!(gc.deleted_sessions, 1);
        assert!(gc.deleted_objects >= 2);
        assert!(!objects_dir.join(&snap_ref.digest).exists());

        store.close().await.unwrap();
    }

    #[tokio::test]
    async fn checkpoint_gc_fails_closed_on_corrupted_live_manifest_and_respects_gate() {
        let temp = TempDir::new().unwrap();
        let store = open_store(temp.path()).await;
        let scope = test_scope();

        store
            .create_session("session-live", "create-live", &serde_json::json!({}), 1)
            .await
            .unwrap();
        let hc = store
            .history_checkpoints("session-live", scope)
            .await
            .unwrap();
        let (snap_file, snap_ref) =
            write_snapshot_file(temp.path(), "live-snap.json", b"live-history-blob");
        let published = hc
            .publish(
                PublicationRequest {
                    operation: Uuid::new_v4(),
                    fingerprint: "4".repeat(64),
                    expected_revision: None,
                    confirmed_subtree_digest: "f".repeat(64),
                    history: HistorySnapshot {
                        object: snap_ref.clone(),
                        inventory: vec![],
                        cut: vec![],
                    },
                    workspace: None,
                },
                snap_file,
            )
            .await
            .unwrap();
        let head_manifest = match published.state {
            PublicationState::Published { head } => head.manifest,
            other => panic!("expected published, got {other:?}"),
        };

        let objects_dir = store
            .owned_root()
            .unwrap()
            .canonical_path()
            .join("history-checkpoints/objects");
        let loose_orphan = objects_dir.join("e".repeat(64));
        fs::write(&loose_orphan, b"loose-orphan-bytes").unwrap();

        // 1. Holding CheckpointStorage read pin (simulating active capture/load) MUST block GC.
        {
            let _pin = store
                .gates
                .read([gates::Key::CheckpointStorage])
                .await
                .unwrap();
            let err = store.gc_orphan_checkpoints().await.unwrap_err();
            assert!(matches!(err, StoreError::SessionBusy));
            assert!(loose_orphan.exists());
        }

        // 2. Corrupting the live manifest MUST fail closed and delete ZERO files (even loose orphans!).
        fs::write(objects_dir.join(&head_manifest.digest), b"not-valid-json").unwrap();
        let err = store.gc_orphan_checkpoints().await.unwrap_err();
        assert!(!matches!(err, StoreError::SessionBusy));
        assert!(
            loose_orphan.exists(),
            "fail-closed GC must not delete any files when live graph expansion fails"
        );
        assert!(objects_dir.join(&snap_ref.digest).exists());

        store.close().await.unwrap();
    }

    #[tokio::test]
    async fn checkpoint_gc_fails_closed_on_same_length_valid_json_digest_mismatch() {
        let temp = TempDir::new().unwrap();
        let ws = temp.path().join("ws");
        fs::create_dir_all(&ws).unwrap();
        let live_file_body = vec![b'L'; 8192];
        fs::write(ws.join("important.bin"), &live_file_body).unwrap();
        let live_file_digest = sha256_hex(&live_file_body);

        let store = open_store(temp.path()).await;
        let scope = test_scope();
        store
            .create_session("session-inv", "create-inv", &serde_json::json!({}), 1)
            .await
            .unwrap();
        let hc = store
            .history_checkpoints("session-inv", scope)
            .await
            .unwrap();
        let (snap_file, snap_ref) =
            write_snapshot_file(temp.path(), "inv-snap.json", b"inv-history");
        let rw = store
            .workspace(
                cap_std::fs::Dir::open_ambient_dir(&ws, cap_std::ambient_authority()).unwrap(),
            )
            .await
            .unwrap();
        let fence = store.fence_workspace(&rw).await.unwrap();
        let published = hc
            .publish_fenced(
                PublicationRequest {
                    operation: Uuid::new_v4(),
                    fingerprint: "5".repeat(64),
                    expected_revision: None,
                    confirmed_subtree_digest: "a".repeat(64),
                    history: HistorySnapshot {
                        object: snap_ref,
                        inventory: vec![],
                        cut: vec![],
                    },
                    workspace: Some(WorkspaceCapture {
                        root: ws.clone(),
                        consistency: WorkspaceConsistency::CallerConfirmedQuiescent,
                    }),
                },
                snap_file,
                &fence,
            )
            .await
            .unwrap();
        let head_manifest = match published.state {
            PublicationState::Published { head } => head.manifest,
            other => panic!("expected published, got {other:?}"),
        };

        let objects_dir = store
            .owned_root()
            .unwrap()
            .canonical_path()
            .join("history-checkpoints/objects");
        let manifest: Manifest =
            serde_json::from_slice(&fs::read(objects_dir.join(&head_manifest.digest)).unwrap())
                .unwrap();
        let inv_digest = manifest.workspace.unwrap().inventory.digest;
        let inv_path = objects_dir.join(&inv_digest);
        let original_inv = fs::read_to_string(&inv_path).unwrap();

        // Flip ONE hex character in live_file_digest inside the inventory JSON:
        // exact same byte length, still 100% valid JSON, but SHA-256 no longer matches inv_digest!
        let flipped_first = if live_file_digest.starts_with('0') {
            '1'
        } else {
            '0'
        };
        let corrupted_file_digest = format!("{flipped_first}{}", &live_file_digest[1..]);
        let corrupted_inv = original_inv.replacen(&live_file_digest, &corrupted_file_digest, 1);
        assert_eq!(corrupted_inv.len(), original_inv.len());
        assert!(serde_json::from_str::<serde_json::Value>(&corrupted_inv).is_ok());
        fs::write(&inv_path, &corrupted_inv).unwrap();

        let loose_orphan = objects_dir.join("9".repeat(64));
        fs::write(&loose_orphan, b"loose-orphan").unwrap();

        // Verified FileObjects::read MUST detect the digest mismatch and fail closed!
        let err = store.gc_orphan_checkpoints().await.unwrap_err();
        assert!(!matches!(err, StoreError::SessionBusy));
        assert!(
            objects_dir.join(&live_file_digest).exists(),
            "live file object must NOT be unlinked when inventory digest is corrupted"
        );
        assert!(
            loose_orphan.exists(),
            "fail-closed GC must not unlink even loose orphans when live verification fails"
        );

        store.close().await.unwrap();
    }

    #[tokio::test]
    async fn shared_checkpoint_storage_rejects_local_purge_and_gc_without_modifying_state() {
        use crate::checkpoints::repository::files::FileRepository;

        let temp = TempDir::new().unwrap();
        let shared_dir = temp.path().join("shared-repo");
        let repo = FileRepository::open(&shared_dir).unwrap();
        let storage = repo.storage(Uuid::new_v4()).unwrap();

        let namespaces = RootNamespaces {
            ownership: temp.path().join("ownership"),
            control: temp.path().join("control"),
        };
        let owner = Arc::new(RootOwner::create(&temp.path().join("root"), &namespaces).unwrap());
        let store = RootStore::open_with_checkpoint_storage(owner, ROOT_MIGRATIONS, Some(storage))
            .await
            .unwrap();
        assert!(store.is_shared_checkpoint_storage());

        let scope = test_scope();
        store
            .create_session("session-shared", "create-shared", &serde_json::json!({}), 1)
            .await
            .unwrap();
        let hc = store
            .history_checkpoints("session-shared", scope)
            .await
            .unwrap();
        let (snap_file, snap_ref) =
            write_snapshot_file(temp.path(), "shared-snap.json", b"shared-history-body");
        let published = hc
            .publish(
                PublicationRequest {
                    operation: Uuid::new_v4(),
                    fingerprint: "6".repeat(64),
                    expected_revision: None,
                    confirmed_subtree_digest: "b".repeat(64),
                    history: HistorySnapshot {
                        object: snap_ref,
                        inventory: vec![],
                        cut: vec![],
                    },
                    workspace: None,
                },
                snap_file,
            )
            .await
            .unwrap();
        assert!(matches!(
            published.state,
            PublicationState::Published { .. }
        ));

        let overview = store.inspect_checkpoints_storage().await.unwrap();
        assert!(overview.shared_storage);
        assert_eq!(overview.orphan_bytes, 0);

        // Both local purge and local orphan GC MUST be rejected before touching any DB rows or remote heads.
        assert!(
            store
                .purge_session_checkpoints(&["session-shared".to_owned()])
                .await
                .is_err()
        );
        assert!(store.gc_orphan_checkpoints().await.is_err());
        assert!(
            hc.read_head().await.unwrap().is_some(),
            "remote shared head must remain completely intact"
        );

        store.close().await.unwrap();
    }
}
