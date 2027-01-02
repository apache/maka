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
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};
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
const DEFAULT_COMPACT_RELEASE_LIMIT: usize = 1024;
const DEFAULT_COMPACT_VACUUM_STEPS: usize = 256;
const DEFAULT_COMPACT_VACUUM_PAGES: u32 = 8192;
const DEFAULT_COMPACT_PACK_STEPS: usize = 256;
/// Minimum internal B-tree slack before compact_storage runs a full VACUUM.
/// 64 MiB and >= 25% of live B-tree bytes avoids churning healthy B-trees while
/// reclaiming multi-gigabyte page slack left by in-place content_packs updates.
pub const VACUUM_MIN_SLACK_BYTES: u64 = 64 * 1024 * 1024;
pub(crate) const VACUUM_DISK_HEADROOM_BYTES: u64 = 256 * 1024 * 1024;

pub fn full_vacuum_reclaimable_bytes(total_pgsize: u64, mergeable_slack_bytes: u64) -> u64 {
    full_vacuum_reclaimable_bytes_with_min(
        total_pgsize,
        mergeable_slack_bytes,
        VACUUM_MIN_SLACK_BYTES,
    )
}

fn full_vacuum_reclaimable_bytes_with_min(
    total_pgsize: u64,
    mergeable_slack_bytes: u64,
    min_slack_bytes: u64,
) -> u64 {
    if mergeable_slack_bytes >= min_slack_bytes
        && total_pgsize > 0
        && mergeable_slack_bytes.saturating_mul(4) >= total_pgsize
    {
        mergeable_slack_bytes
    } else {
        0
    }
}

/// Available disk bytes for the filesystem containing path (returns None if unavailable).
#[cfg(unix)]
pub fn available_disk_bytes(path: &Path) -> Option<u64> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: c_path is NUL-terminated and stat is valid writable memory.
    if unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) } != 0 {
        return None;
    }
    // Some POSIX filesystems report f_frsize == 0 and place the unit size in f_bsize.
    let unit = if stat.f_frsize > 0 {
        stat.f_frsize as u64
    } else {
        stat.f_bsize as u64
    };
    Some((stat.f_bavail as u64).saturating_mul(unit))
}

/// Available disk bytes for the filesystem containing path (returns None if unavailable).
#[cfg(windows)]
pub fn available_disk_bytes(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut free_bytes: u64 = 0;
    // SAFETY: wide is NUL-terminated UTF-16 and free_bytes is a valid out pointer.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free_bytes,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(free_bytes)
}

#[cfg(unix)]
fn is_writable_dir(path: &Path) -> bool {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    if !path.is_dir() {
        return false;
    }
    let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: c_path is a NUL-terminated path passed to POSIX access(2).
    unsafe { libc::access(c_path.as_ptr(), libc::W_OK | libc::X_OK) == 0 }
}

/// Mirror bundled SQLite's `unixTempFileDir` order so VACUUM headroom checks the
/// actual mount where SQLite places its temporary database copy.
#[cfg(unix)]
fn sqlite_temp_dir() -> std::path::PathBuf {
    for var in ["SQLITE_TMPDIR", "TMPDIR"] {
        if let Some(raw) = std::env::var_os(var).filter(|v| !v.is_empty()) {
            let candidate = std::path::PathBuf::from(raw);
            if is_writable_dir(&candidate) {
                return candidate;
            }
        }
    }
    for fixed in ["/var/tmp", "/usr/tmp", "/tmp", "."] {
        let candidate = std::path::PathBuf::from(fixed);
        if is_writable_dir(&candidate) {
            return candidate;
        }
    }
    std::env::temp_dir()
}

#[cfg(windows)]
fn sqlite_temp_dir() -> std::path::PathBuf {
    std::env::temp_dir()
}

pub fn has_enough_vacuum_disk_space(db_dir: &Path, live_bytes: u64, headroom_bytes: u64) -> bool {
    let wal_and_margin = live_bytes.saturating_mul(2).saturating_add(headroom_bytes);
    let temp_and_margin = live_bytes.saturating_add(headroom_bytes);
    let Some(db_avail) = available_disk_bytes(db_dir) else {
        return false;
    };
    if db_avail < wal_and_margin {
        return false;
    }
    let tmp_dir = sqlite_temp_dir();
    available_disk_bytes(&tmp_dir).is_some_and(|tmp_avail| tmp_avail >= temp_and_margin)
}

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

    /// Measure page-level SQLite storage for tables/indexes matching `include` via
    /// per-table `dbstat` queries (`aggregate=TRUE`), skipping large unrequested tables.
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
        self.compact_storage_with_vacuum_min_slack(VACUUM_MIN_SLACK_BYTES)
            .await
    }

    async fn compact_storage_with_vacuum_min_slack(
        &self,
        min_slack_bytes: u64,
    ) -> Result<StorageCompactionReport, StoreError> {
        let _compact_guard = self.compact_lock.lock().await;
        let owner = self.owned_root()?;
        let root_path = owner.canonical_path().to_owned();
        let bytes_before = runtime_db_total_bytes(&root_path).await?;

        let mut released_content_rows = 0u64;
        let has_pending_releases = self
            .log
            .connection
            .read(|connection| {
                Ok(connection.query_row(
                    "SELECT EXISTS(SELECT 1 FROM pending_content_releases LIMIT 1)",
                    [],
                    |row| row.get::<_, bool>(0),
                )?)
            })
            .await?;
        if has_pending_releases {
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
        }

        for _ in 0..DEFAULT_COMPACT_PACK_STEPS {
            let candidates = self
                .log
                .connection
                .read(|connection| {
                    crate::content::packs::fetch_pack_candidates(
                        connection,
                        crate::content::packs::PACK_MIN_ROWS_COMPACT,
                        crate::content::packs::PACK_MIN_LOGICAL_COMPACT,
                    )
                })
                .await?;
            let Some(candidates) = candidates else {
                break;
            };
            let advance_cursor = candidates.next_cursor;
            let prepared =
                tokio::task::spawn_blocking(move || crate::content::packs::build_pack(candidates))
                    .await
                    .map_err(|err| StoreError::Io(std::io::Error::other(err.to_string())))??;
            let report = self
                .log
                .connection
                .run(move |connection| {
                    crate::content::packs::apply_pack(connection, prepared, advance_cursor)
                })
                .await?;
            if report.done {
                break;
            }
        }
        for _ in 0..DEFAULT_COMPACT_PACK_STEPS {
            let candidates = self
                .log
                .connection
                .read(|connection| crate::content::packs::fetch_app_pack_candidates(connection))
                .await?;
            let Some(candidates) = candidates else {
                break;
            };
            let prepared = tokio::task::spawn_blocking(move || {
                crate::content::packs::build_app_pack(candidates)
            })
            .await
            .map_err(|err| StoreError::Io(std::io::Error::other(err.to_string())))??;
            self.log
                .connection
                .run(move |connection| crate::content::packs::apply_app_pack(connection, prepared))
                .await?;
        }
        for _ in 0..DEFAULT_COMPACT_PACK_STEPS {
            let fetch = self
                .log
                .connection
                .read(|connection| crate::content::packs::fetch_repack_candidates(connection))
                .await?;
            match fetch {
                crate::content::packs::RepackFetch::Done { reset_cursor } => {
                    if reset_cursor {
                        self.log
                            .connection
                            .run(|connection| {
                                crate::content::packs::set_repack_cursor(connection, 0)
                            })
                            .await?;
                    }
                    break;
                }
                crate::content::packs::RepackFetch::AdvanceCursor(next_cursor) => {
                    self.log
                        .connection
                        .run(move |connection| {
                            crate::content::packs::set_repack_cursor(connection, next_cursor)
                        })
                        .await?;
                }
                crate::content::packs::RepackFetch::Ready(candidates) => {
                    let prepared = tokio::task::spawn_blocking(move || {
                        crate::content::packs::build_repack(candidates)
                    })
                    .await
                    .map_err(|err| StoreError::Io(std::io::Error::other(err.to_string())))??;
                    self.log
                        .connection
                        .run(move |connection| {
                            crate::content::packs::apply_repack(connection, prepared)
                        })
                        .await?;
                }
            }
        }
        for _ in 0..DEFAULT_COMPACT_PACK_STEPS {
            let orphan_ids = self
                .log
                .connection
                .read(|connection| crate::content::packs::list_orphan_pack_ids(connection, 256))
                .await?;
            if orphan_ids.is_empty() {
                break;
            }
            self.log.connection.wait_reader_barrier().await?;
            let deleted = self
                .log
                .connection
                .run(move |connection| {
                    crate::content::packs::delete_orphan_pack_ids(connection, &orphan_ids)
                })
                .await?;
            if deleted == 0 {
                break;
            }
        }

        let mut vacuumed_pages = 0u64;
        let can_incremental_vacuum = self
            .log
            .connection
            .read(|connection| {
                let mode: i64 = connection.query_row("PRAGMA auto_vacuum", [], |row| row.get(0))?;
                if mode != 2 {
                    return Ok(false);
                }
                let free: i64 =
                    connection.query_row("PRAGMA freelist_count", [], |row| row.get(0))?;
                Ok(free > 0)
            })
            .await?;
        if can_incremental_vacuum {
            for _ in 0..DEFAULT_COMPACT_VACUUM_STEPS {
                let reclaimed = self
                    .log
                    .connection
                    .run(|connection| {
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
        }

        // In-place pointer updates (content_packs and Recall block repacks) leave sparsely
        // populated leaf pages that PRAGMA incremental_vacuum cannot reclaim. Run a best-effort
        // physical VACUUM when any tracked table's adjacent mergeable leaf slack exceeds threshold
        // and conservative disk headroom permits.
        if let Some(live_db_bytes) = self
            .log
            .connection
            .read(move |connection| read_compact_vacuum_live_bytes(connection, min_slack_bytes))
            .await?
        {
            let enough_space = tokio::task::spawn_blocking({
                let dir = root_path.clone();
                move || {
                    has_enough_vacuum_disk_space(&dir, live_db_bytes, VACUUM_DISK_HEADROOM_BYTES)
                }
            })
            .await
            .map_err(|err| StoreError::Io(std::io::Error::other(err)))?;
            if enough_space {
                match self.log.connection.vacuum_and_reset_storage_feed().await {
                    Ok(()) => {
                        // Wait for pre-VACUUM WAL readers so wal_checkpoint(TRUNCATE) can shrink
                        // both the main database file and the WAL immediately.
                        self.log.connection.wait_reader_barrier().await?;
                    }
                    Err(err) => {
                        eprintln!(
                            "event-log compact_storage: best-effort VACUUM failed ({err}); continuing with WAL checkpoint"
                        );
                    }
                }
            }
        }

        self.log
            .connection
            .checkpoint_truncate_best_effort()
            .await?;
        self.log.connection.shrink_memory_all().await?;
        let (remaining_freelist_bytes, remaining_pending_releases) = self
            .log
            .connection
            .read(|connection| {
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

        let plan = self.log.connection.run(plan_orphan_checkpoint_gc).await?;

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
        connection.prepare("SELECT name, CAST(pgsize AS INTEGER) FROM dbstat WHERE aggregate=TRUE")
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

fn read_live_db_bytes(connection: &Connection) -> Result<u64, StoreError> {
    let page_size: i64 = connection.query_row("PRAGMA page_size", [], |row| row.get(0))?;
    let page_count: i64 = connection.query_row("PRAGMA page_count", [], |row| row.get(0))?;
    let freelist_count: i64 =
        connection.query_row("PRAGMA freelist_count", [], |row| row.get(0))?;
    Ok((page_count.max(0) as u64)
        .saturating_sub(freelist_count.max(0) as u64)
        .saturating_mul(page_size.max(0) as u64))
}

fn read_table_mergeable_slack(
    connection: &Connection,
    table_name: &str,
) -> Result<Option<(u64, u64)>, StoreError> {
    let mut stmt =
        match connection.prepare("SELECT pagetype, pgsize, unused FROM dbstat WHERE name = ?1") {
            Ok(stmt) => stmt,
            Err(err) if is_missing_dbstat_vtab(&err) => return Ok(None),
            Err(err) => return Err(err.into()),
        };
    let mut table_pgsize = 0u64;
    let mut mergeable_slack = 0u64;
    let mut acc_used: Option<u64> = None;
    let mut rows = stmt.query([table_name])?;
    while let Some(row) = rows.next()? {
        let is_leaf = matches!(row.get_ref(0)?, rusqlite::types::ValueRef::Text(b"leaf"));
        let pgsize = row.get::<_, i64>(1)?.max(0) as u64;
        let unused = row.get::<_, i64>(2)?.max(0) as u64;
        table_pgsize = table_pgsize.saturating_add(pgsize);
        if !is_leaf || pgsize == 0 {
            continue;
        }
        let used = pgsize.saturating_sub(unused);
        let max_fill = pgsize.saturating_sub(pgsize / 10);
        match acc_used {
            Some(prev) if prev.saturating_add(used) <= max_fill => {
                acc_used = Some(prev.saturating_add(used));
                mergeable_slack = mergeable_slack.saturating_add(pgsize);
            }
            _ => {
                acc_used = Some(used);
            }
        }
    }
    Ok(Some((table_pgsize, mergeable_slack)))
}

fn read_compact_vacuum_live_bytes(
    connection: &Connection,
    min_slack_bytes: u64,
) -> Result<Option<u64>, StoreError> {
    let live_db_bytes = read_live_db_bytes(connection)?;
    for table_name in ["contents", "agent_recall_messages"] {
        let Some((pgsize, slack)) = read_table_mergeable_slack(connection, table_name)? else {
            return Ok(None);
        };
        if full_vacuum_reclaimable_bytes_with_min(pgsize, slack, min_slack_bytes) > 0 {
            return Ok(Some(live_db_bytes));
        }
    }
    Ok(None)
}

/// Measure VACUUM-mergeable leaf-page slack in `contents` plus conservative live DB bytes.
/// Walks `dbstat` in B-tree DFS (rowid) order and counts only adjacent leaf pages that can
/// actually pack into a single page with 10% headroom, guaranteeing zero false triggers on
/// freshly VACUUMed tables regardless of row-size mix.
pub(crate) fn read_contents_mergeable_slack(
    connection: &Connection,
) -> Result<Option<(u64, u64, u64)>, StoreError> {
    let live_db_bytes = read_live_db_bytes(connection)?;
    let Some((contents_pgsize, mergeable_slack)) =
        read_table_mergeable_slack(connection, "contents")?
    else {
        return Ok(None);
    };
    Ok(Some((contents_pgsize, mergeable_slack, live_db_bytes)))
}

fn read_filtered_dbstat_table_bytes(
    connection: &Connection,
    include: &dyn Fn(&str) -> bool,
) -> Result<(bool, BTreeMap<String, u64>), StoreError> {
    let mut master = connection.prepare(
        "SELECT name FROM sqlite_master WHERE type IN ('table', 'index') AND name IS NOT NULL",
    )?;
    let mut target_names = Vec::new();
    for row in master.query_map([], |row| row.get::<_, String>(0))? {
        let name = row?;
        if include(&name) {
            target_names.push(name);
        }
    }

    let mut stmt = match connection.prepare(
        "SELECT COALESCE(CAST(pgsize AS INTEGER), 0) FROM dbstat WHERE name = ?1 AND aggregate=TRUE",
    ) {
        Ok(stmt) => stmt,
        Err(err) if is_missing_dbstat_vtab(&err) => return Ok((false, BTreeMap::new())),
        Err(err) => return Err(err.into()),
    };
    let mut map = BTreeMap::new();
    for name in target_names {
        let size: i64 = stmt
            .query_row([name.as_str()], |row| row.get(0))
            .optional()?
            .unwrap_or(0);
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
        let entries = read_inventory(
            BufReader::new(inv_file),
            crate::checkpoints::workspace::InventoryUse::Verify,
        )
        .map_err(|err| {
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
    use crate::{
        ROOT_MIGRATIONS,
        root::{RootNamespaces, RootOwner},
    };
    use rusqlite::params;
    use sha2::{Digest, Sha256};
    use std::sync::Arc;

    #[test]
    fn full_vacuum_reclaimable_bytes_enforces_size_and_ratio_thresholds() {
        let min = VACUUM_MIN_SLACK_BYTES;
        assert_eq!(full_vacuum_reclaimable_bytes(0, 0), 0);
        // Below 64 MiB absolute floor
        assert_eq!(full_vacuum_reclaimable_bytes(min, min - 1), 0);
        // Above 64 MiB but below 25% ratio (healthy B-tree ~15-20% slack)
        assert_eq!(full_vacuum_reclaimable_bytes(min * 5, min), 0);
        // Exactly 64 MiB and >= 25% ratio
        assert_eq!(full_vacuum_reclaimable_bytes(min * 4, min), min);
        // Production-like 12.8 GiB DB with 4.4 GiB unused (34.5%)
        let total = 12_800 * 1024 * 1024;
        let unused = 4_400 * 1024 * 1024;
        assert_eq!(full_vacuum_reclaimable_bytes(total, unused), unused);
    }

    #[tokio::test]
    async fn compact_storage_vacuums_packed_btree_slack_and_resets_tracker_and_cursor() {
        let dir = tempfile::tempdir().unwrap();
        let owner = Arc::new(
            RootOwner::create(dir.path(), &RootNamespaces::for_current_account().unwrap()).unwrap(),
        );
        let store = RootStore::open(owner, ROOT_MIGRATIONS).await.unwrap();

        // Populate contents with many packable rows so in-place 20-byte pointer updates
        // create substantial mergeable B-tree leaf slack with zero freelist.
        let mut expected_rows = Vec::new();
        let base_gen = store
            .log
            .connection
            .run(|conn| {
                let tx = conn.transaction()?;
                let mut rows = Vec::new();
                for i in 0..4000u32 {
                    let mut payload = format!("packed-row-{i:06}-").into_bytes();
                    payload.extend(std::iter::repeat_n(b'x', 220));
                    let digest = hex::encode(Sha256::digest(&payload));
                    let id: i64 = tx.query_row(
                        "INSERT INTO contents(content_sha256, payload, encoding, logical_bytes)
                         VALUES (?1, ?2, 0, NULL) RETURNING id",
                        params![digest, payload],
                        |r| r.get(0),
                    )?;
                    rows.push((id, digest, payload));
                }
                // Advance ops_cursor_rowid to a high value to verify VACUUM resets it.
                tx.execute(
                    "UPDATE content_pack_state SET ops_cursor_rowid = 999999 WHERE singleton = 1",
                    [],
                )?;
                tx.commit()?;
                Ok(rows)
            })
            .await
            .unwrap();
        expected_rows.extend(base_gen);

        // Flush WAL so bytes_before reflects the full contents B-tree on disk before
        // compact_storage packs rows in place and VACUUMs the resulting B-tree slack.
        store
            .log
            .connection
            .run(|conn| {
                let _ = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
                Ok(())
            })
            .await
            .unwrap();
        let gen_before_vacuum = store.write_generation();
        let db_path = dir.path().join(root::ROOT_DATABASE);
        let size_before = fs::metadata(&db_path).unwrap().len();

        // Trigger compact_storage with a 256 KiB test threshold (same >= 25% ratio rule).
        let report = store
            .compact_storage_with_vacuum_min_slack(256 * 1024)
            .await
            .unwrap();
        let size_after = fs::metadata(&db_path).unwrap().len();

        assert!(
            size_after + 512 * 1024 <= size_before,
            "VACUUM must collapse contents B-tree slack on disk: before={size_before}, after={size_after}, report={report:?}"
        );
        assert!(report.reclaimed_bytes > 0);
        assert_eq!(report.remaining_wal_bytes, 0);

        // Verify storage_feed requires full rescan for any pre-VACUUM generation.
        assert!(
            matches!(
                store.storage_changes_since(gen_before_vacuum),
                crate::connection::StorageChangesSince::RequiresFullRescan { .. }
            ),
            "VACUUM must force AgentStorageTracker full rescan"
        );

        // Verify ops_cursor_rowid was reset and packed contents read back identically.
        store
            .log
            .connection
            .read(move |conn| {
                let ops_cursor: i64 = conn.query_row(
                    "SELECT ops_cursor_rowid FROM content_pack_state WHERE singleton = 1",
                    [],
                    |r| r.get(0),
                )?;
                assert_eq!(ops_cursor, 0, "VACUUM must reset ops_cursor_rowid");
                for (id, _digest, expected) in expected_rows.iter().step_by(200) {
                    let actual: Vec<u8> = conn.query_row(
                        "SELECT maka_content_bytes(payload, encoding) FROM contents WHERE id = ?1",
                        [id],
                        |r| r.get(0),
                    )?;
                    assert_eq!(&actual, expected);
                }
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn compact_storage_skips_vacuum_for_unmergeable_large_raw_blobs() {
        let dir = tempfile::tempdir().unwrap();
        let owner = Arc::new(
            RootOwner::create(dir.path(), &RootNamespaces::for_current_account().unwrap()).unwrap(),
        );
        let store = RootStore::open(owner, ROOT_MIGRATIONS).await.unwrap();

        // Populate contents with both single-cell 9 KiB raw blobs and mixed ~16 KiB / ~320 B
        // raw blobs on 16 KiB pages: small pages sandwiched between near-full pages still have
        // large per-page unused bytes, yet VACUUM cannot merge adjacent leaf pages in rowid order.
        store
            .log
            .connection
            .run(|conn| {
                let tx = conn.transaction()?;
                let mut state = 0x7876_9E37_79B9_7F4Au64;
                let mut next_blob = |len: usize| -> Vec<u8> {
                    let mut payload = vec![0u8; len];
                    for chunk in payload.chunks_mut(8) {
                        state ^= state << 13;
                        state ^= state >> 7;
                        state ^= state << 17;
                        let bytes = state.to_le_bytes();
                        chunk.copy_from_slice(&bytes[..chunk.len()]);
                    }
                    payload
                };
                for i in 0..1200u32 {
                    let len = if i < 150 {
                        9 * 1024
                    } else if i % 5 == 0 {
                        15_600 + ((i as usize * 37) % 600)
                    } else {
                        260 + ((i as usize * 29) % 150)
                    };
                    let payload = next_blob(len);
                    let digest = hex::encode(Sha256::digest(&payload));
                    tx.execute(
                        "INSERT INTO contents(content_sha256, payload, encoding, logical_bytes)
                         VALUES (?1, ?2, 0, NULL)",
                        params![digest, payload],
                    )?;
                }
                tx.execute(
                    "UPDATE content_pack_state SET ops_cursor_rowid = 777777 WHERE singleton = 1",
                    [],
                )?;
                tx.commit()?;
                Ok(())
            })
            .await
            .unwrap();

        let (contents_pgsize, mergeable_slack, _live) = store
            .log
            .connection
            .read(|conn| read_contents_mergeable_slack(conn))
            .await
            .unwrap()
            .expect("bundled SQLite includes dbstat");
        assert!(contents_pgsize > 2 * 1024 * 1024);
        assert_eq!(
            mergeable_slack, 0,
            "single-cell large raw blobs must report zero mergeable leaf slack"
        );

        let gen_before = store.write_generation();
        let _report = store
            .compact_storage_with_vacuum_min_slack(64 * 1024)
            .await
            .unwrap();

        assert!(
            !matches!(
                store.storage_changes_since(gen_before),
                crate::connection::StorageChangesSince::RequiresFullRescan { .. }
            ),
            "unmergeable raw-blob tail waste must not trigger VACUUM"
        );

        let ops_cursor: i64 = store
            .log
            .connection
            .read(|conn| {
                Ok(conn.query_row(
                    "SELECT ops_cursor_rowid FROM content_pack_state WHERE singleton = 1",
                    [],
                    |r| r.get(0),
                )?)
            })
            .await
            .unwrap();
        assert_eq!(ops_cursor, 777777);

        // Even after an explicit physical VACUUM, a subsequent compact_storage must stay a no-op.
        store
            .log
            .connection
            .vacuum_and_reset_storage_feed()
            .await
            .unwrap();
        let gen_after_vacuum = store.write_generation();
        let _report2 = store
            .compact_storage_with_vacuum_min_slack(64 * 1024)
            .await
            .unwrap();
        assert!(
            !matches!(
                store.storage_changes_since(gen_after_vacuum),
                crate::connection::StorageChangesSince::RequiresFullRescan { .. }
            ),
            "compacted mixed-size raw table must not trigger repeat VACUUM"
        );
    }

    #[tokio::test]
    async fn compact_storage_vacuums_fragmented_recall_messages_btree() {
        let dir = tempfile::tempdir().unwrap();
        let owner = Arc::new(
            RootOwner::create(dir.path(), &RootNamespaces::for_current_account().unwrap()).unwrap(),
        );
        let store = RootStore::open(owner, ROOT_MIGRATIONS).await.unwrap();

        store
            .log
            .connection
            .run(|conn| {
                let tx = conn.transaction()?;
                tx.execute_batch(
                    "CREATE TABLE agent_recall_messages (
                         id INTEGER PRIMARY KEY AUTOINCREMENT,
                         body BLOB NOT NULL
                     );",
                )?;
                {
                    let mut insert =
                        tx.prepare("INSERT INTO agent_recall_messages(body) VALUES (?1)")?;
                    let big = vec![b'a'; 300];
                    for _ in 0..4_000 {
                        insert.execute([&big])?;
                    }
                }
                tx.execute("UPDATE agent_recall_messages SET body = X''", [])?;
                tx.commit()?;
                let _ = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
                Ok(())
            })
            .await
            .unwrap();

        let db_path = dir.path().join(root::ROOT_DATABASE);
        let size_before = fs::metadata(&db_path).unwrap().len();
        let gen_before = store.write_generation();

        let report = store
            .compact_storage_with_vacuum_min_slack(256 * 1024)
            .await
            .unwrap();
        let size_after = fs::metadata(&db_path).unwrap().len();

        assert!(
            size_after + 512 * 1024 <= size_before,
            "compact_storage must VACUUM fragmented agent_recall_messages B-tree: before={size_before}, after={size_after}, report={report:?}"
        );
        assert!(
            matches!(
                store.storage_changes_since(gen_before),
                crate::connection::StorageChangesSince::RequiresFullRescan { .. }
            ),
            "VACUUM must reset storage_feed generation"
        );

        let gen_after = store.write_generation();
        let _report2 = store
            .compact_storage_with_vacuum_min_slack(256 * 1024)
            .await
            .unwrap();
        assert!(
            !matches!(
                store.storage_changes_since(gen_after),
                crate::connection::StorageChangesSince::RequiresFullRescan { .. }
            ),
            "subsequent compact_storage must stay a no-op once Recall B-tree is compact"
        );
    }

    #[tokio::test]
    async fn concurrent_reads_and_repack_orphan_gc_preserve_zero_tearing_and_aba() {
        use sha2::{Digest, Sha256};
        use std::io::Read as _;
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };

        let dir = tempfile::tempdir().unwrap();
        let owner = Arc::new(
            RootOwner::create(dir.path(), &RootNamespaces::for_current_account().unwrap()).unwrap(),
        );
        let store = Arc::new(RootStore::open(owner, ROOT_MIGRATIONS).await.unwrap());

        let mut live_items: Vec<(i64, String, Vec<u8>)> = Vec::new();
        let mut dead_ids: Vec<i64> = Vec::new();

        // Populate 180 distinct compressible payloads (~4 KiB each) and pack them.
        let inserted: Vec<(i64, String, Vec<u8>, bool)> = store
            .log
            .connection
            .run(|conn| {
                let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
                let mut rows = Vec::new();
                for i in 0..180usize {
                    // Use distinct per-row patterns so compressed pack stays large enough to trigger repack savings.
                    let mut body = Vec::with_capacity(4096);
                    body.extend_from_slice(format!(r#"{{"idx":{i},"pad":""#).as_bytes());
                    let mut x =
                        (i as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ 0x517c_c1b7_2722_0a95;
                    while body.len() < 4000 {
                        x ^= x << 13;
                        x ^= x >> 7;
                        x ^= x << 17;
                        let ch = b'a' + (x % 26) as u8;
                        body.push(ch);
                        body.push(ch);
                    }
                    body.extend_from_slice(br#""}"#);
                    let sha = format!("sha256:{}", hex::encode(Sha256::digest(&body)));
                    let id = crate::content::put(&tx, &sha, &body)?;
                    let keep = i % 5 == 0;
                    rows.push((id, sha, body, keep));
                }
                tx.commit().map_err(StoreError::CommitUnknown)?;
                Ok(rows)
            })
            .await
            .unwrap();

        for (id, sha, body, keep) in inserted {
            if keep {
                live_items.push((id, sha, body));
            } else {
                dead_ids.push(id);
            }
        }

        // First compact packs rows into content_packs.
        store.compact_storage().await.unwrap();
        let old_pack_id: i64 = store
            .log
            .connection
            .read(|conn| {
                Ok(conn.query_row(
                    "SELECT COALESCE(MAX(id), 0) FROM content_packs WHERE owned_by_apps = 0",
                    [],
                    |r| r.get(0),
                )?)
            })
            .await
            .unwrap();
        assert!(
            old_pack_id > 0,
            "initial compact_storage must create a content pack"
        );

        // Delete 80% of rows so the pack becomes sparse (< 50% live) and triggers repack + orphan GC.
        let dead_count = dead_ids.len();
        store
            .log
            .connection
            .run(move |conn| {
                let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
                for id in dead_ids {
                    tx.execute("DELETE FROM contents WHERE id = ?1", [id])?;
                }
                tx.commit().map_err(StoreError::CommitUnknown)?;
                Ok(())
            })
            .await
            .unwrap();
        assert!(dead_count > 100);

        let live_shared = Arc::new(live_items);
        let done = Arc::new(AtomicBool::new(false));
        let mut readers = Vec::new();
        for worker in 0..4usize {
            let s = Arc::clone(&store);
            let items = Arc::clone(&live_shared);
            let flag = Arc::clone(&done);
            readers.push(tokio::spawn(async move {
                let mut iter = 0usize;
                while !flag.load(Ordering::Acquire) || iter < 60 {
                    let (id, sha, expected) = &items[(iter + worker * 7) % items.len()];
                    let sha_c = sha.clone();
                    let expected_c = expected.clone();
                    let id_c = *id;
                    s.log
                        .connection
                        .read(move |conn| {
                            let got = crate::content::read(conn, &sha_c)?.ok_or_else(|| {
                                StoreError::InvalidTransition("live packed row vanished".into())
                            })?;
                            assert_eq!(got, expected_c, "content::read bytes mismatch");

                            let mut r = crate::content::open_by_id(conn, id_c)?;
                            let mut buf = Vec::new();
                            r.read_to_end(&mut buf)?;
                            r.close()?;
                            assert_eq!(buf, expected_c, "content::open_by_id bytes mismatch");
                            Ok(())
                        })
                        .await
                        .unwrap();
                    iter += 1;
                }
            }));
        }

        // Concurrently run multiple compact_storage passes driving release + repack + reader barrier + orphan GC.
        for _ in 0..4 {
            store.compact_storage().await.unwrap();
        }
        done.store(true, Ordering::Release);
        for h in readers {
            h.await.unwrap();
        }

        let (old_exists, max_pack_after): (bool, i64) = store
            .log
            .connection
            .read(move |conn| {
                let exists: bool = conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM content_packs WHERE id = ?1)",
                    [old_pack_id],
                    |r| r.get(0),
                )?;
                let max_id: i64 = conn.query_row(
                    "SELECT COALESCE(MAX(id), 0) FROM content_packs WHERE owned_by_apps = 0",
                    [],
                    |r| r.get(0),
                )?;
                Ok((exists, max_id))
            })
            .await
            .unwrap();
        assert!(
            !old_exists,
            "repacked orphan pack {old_pack_id} must be deleted"
        );
        assert!(
            max_pack_after > old_pack_id,
            "live rows must relocate into a fresh pack"
        );
    }
}
