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

//! Host storage overview, drill-down inventories, and safe cleanup orchestration.

use maka_agent_state::storage::{
    AGENT_WORKTREE_NAMESPACE_PACKAGE, AgentStorageSummary, AgentStorageTracker,
    SessionStorageEntry, WorktreeAllocationRecord, WorktreeUsageReport,
};
use maka_event_log::{
    StoreError,
    root_store::{DataWriter, QuickDatabaseStorageStats, RootStore, StorageChangesSince},
};
use maka_fs_tools::worktree::{Binding, Worktrees, is_valid_id as is_valid_worktree_id};
use maka_plugin_core::{
    scope::Scope as PluginScope,
    storage::{Data, Mutation, Namespace},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

const WORKTREE_WARNING_BYTES: u64 = 512 * 1024 * 1024;
const MAX_SESSIONS_PAGE_LIMIT: usize = 100;
const WORKTREE_CLEANUP_BATCH_SIZE: usize = 64;
const WORKTREE_SCAN_MAX_THREADS: usize = 8;
const DISK_CACHE_FILE: &str = ".storage-dbstat-cache-v1.json";
const DISK_CACHE_VERSION: u32 = 1;
/// Databases <= 128 MiB run filtered `dbstat` synchronously (< 20 ms).
/// Multi-GB databases serve cached `table_bytes` immediately and refresh asynchronously.
const SYNC_DBSTAT_MAX_BYTES: u64 = 128 * 1024 * 1024;
/// Trigger background `dbstat` refresh once total/used/freelist size drifts by >= 2% or >= 64 MiB.
const DBSTAT_REFRESH_MIN_BYTES: u64 = 64 * 1024 * 1024;
/// Bound initial uncached cold-open wait for `dbstat` on multi-GB databases so UI never stalls.
const COLD_DBSTAT_WAIT_MS: u64 = 150;
/// Evict the in-memory `AgentStorageTracker` after 5 minutes without Storage Settings reads.
const TRACKER_IDLE_TTL: std::time::Duration = std::time::Duration::from_secs(300);

/// Canonical 64-character lowercase hex managed worktree identity, matching
/// `maka_fs_tools::worktree::is_valid_id`. Enforcing this type at the deletion
/// boundary prevents case-insensitive filesystem aliases from bypassing locks
/// or live-session usage lookups.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct WorktreeId(String);

impl WorktreeId {
    fn parse(raw: &str) -> Option<Self> {
        is_valid_worktree_id(raw).then(|| Self(raw.to_owned()))
    }

    fn as_str(&self) -> &str {
        &self.0
    }
}

/// On-disk cache strictly for approximate `dbstat` page breakdowns (never agent totals,
/// which are always built from authoritative SQLite reads and tracked in memory via `update_hook`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedDbstatCache {
    version: u32,
    root_id: String,
    dbstat_available: bool,
    dbstat_table_bytes: BTreeMap<String, u64>,
    dbstat_page_count: u64,
    dbstat_freelist_count: u64,
}

type DbstatWatchRx =
    tokio::sync::watch::Receiver<Option<Result<(bool, BTreeMap<String, u64>), &'static str>>>;

#[derive(Default)]
struct RootCacheState {
    invalidation_epoch: u64,
    disk_loaded: bool,
    instance_id: Option<u64>,
    write_generation: Option<u64>,
    summary: Option<Arc<AgentStorageSummary>>,
    tracker_generation: Option<u64>,
    tracker: Option<AgentStorageTracker>,
    tracker_expires_at: Option<tokio::time::Instant>,
    tracker_reaper_id: u64,
    tracker_reaper: Option<tokio::task::AbortHandle>,
    dbstat_available: bool,
    dbstat_table_bytes: Option<BTreeMap<String, u64>>,
    dbstat_page_count: u64,
    dbstat_freelist_count: u64,
    dbstat_inflight: Option<DbstatWatchRx>,
}

struct RootStorageCache {
    state: Mutex<RootCacheState>,
    agent_refresh_lock: tokio::sync::Mutex<()>,
    /// Single serialized publisher for on-disk dbstat cache writes and cleanup invalidations.
    disk_publish_lock: tokio::sync::Mutex<()>,
}

impl RootStorageCache {
    fn new() -> Self {
        Self {
            state: Mutex::new(RootCacheState::default()),
            agent_refresh_lock: tokio::sync::Mutex::new(()),
            disk_publish_lock: tokio::sync::Mutex::new(()),
        }
    }
}

static ROOT_STORAGE_CACHES: OnceLock<Mutex<HashMap<String, Arc<RootStorageCache>>>> =
    OnceLock::new();

fn cache_for_root(root_id: &str) -> Arc<RootStorageCache> {
    let map = ROOT_STORAGE_CACHES.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().expect("storage cache registry lock");
    guard
        .entry(root_id.to_owned())
        .or_insert_with(|| Arc::new(RootStorageCache::new()))
        .clone()
}

async fn run_tracker_reaper(
    cache: std::sync::Weak<RootStorageCache>,
    reaper_id: u64,
    mut sleep_until: tokio::time::Instant,
) {
    loop {
        tokio::time::sleep_until(sleep_until).await;
        let Some(cache) = cache.upgrade() else {
            return;
        };
        let evicted = {
            let Ok(mut state) = cache.state.lock() else {
                return;
            };
            if state.tracker_reaper_id != reaper_id {
                return;
            }
            if state.tracker.is_none() {
                state.tracker_reaper = None;
                return;
            }
            match state.tracker_expires_at {
                Some(deadline) if deadline > tokio::time::Instant::now() => {
                    sleep_until = deadline;
                    continue;
                }
                _ => {
                    state.tracker_generation = None;
                    state.tracker_expires_at = None;
                    state.tracker_reaper = None;
                    state.tracker.take()
                }
            }
        };
        drop(evicted);
        return;
    }
}

pub(crate) fn evict_tracker_for_root(root_id: &str, instance_id: u64) {
    let Some(map) = ROOT_STORAGE_CACHES.get() else {
        return;
    };
    let cache = map
        .lock()
        .ok()
        .and_then(|guard| guard.get(root_id).cloned());
    let Some(cache) = cache else {
        return;
    };
    let (evicted_tracker, old_reaper) = if let Ok(mut state) = cache.state.lock()
        && state.instance_id == Some(instance_id)
    {
        state.tracker_generation = None;
        state.tracker_expires_at = None;
        state.tracker_reaper_id = state.tracker_reaper_id.wrapping_add(1);
        (state.tracker.take(), state.tracker_reaper.take())
    } else {
        (None, None)
    };
    if let Some(handle) = old_reaper {
        handle.abort();
    }
    drop(evicted_tracker);
}

/// Ordered invalidation: bumps `invalidation_epoch`, clears in-memory state, and removes
/// the on-disk dbstat cache under `disk_publish_lock` so in-flight refreshes cannot clobber it.
async fn invalidate_root_cache(root_id: &str, root_path: &Path) {
    let cache = cache_for_root(root_id);
    let _pub_guard = cache.disk_publish_lock.lock().await;
    let (evicted_tracker, old_reaper) = if let Ok(mut state) = cache.state.lock() {
        state.invalidation_epoch = state.invalidation_epoch.saturating_add(1);
        state.write_generation = None;
        state.summary = None;
        state.tracker_generation = None;
        state.tracker_expires_at = None;
        state.tracker_reaper_id = state.tracker_reaper_id.wrapping_add(1);
        state.dbstat_table_bytes = None;
        state.dbstat_page_count = 0;
        state.dbstat_freelist_count = 0;
        (state.tracker.take(), state.tracker_reaper.take())
    } else {
        (None, None)
    };
    if let Some(handle) = old_reaper {
        handle.abort();
    }
    drop(evicted_tracker);
    let cache_file = root_path.join(DISK_CACHE_FILE);
    let _ = tokio::task::spawn_blocking(move || {
        let _ = fs::remove_file(cache_file);
    })
    .await;
}

fn load_dbstat_disk_cache(root_path: &Path, root_id: &str) -> Option<PersistedDbstatCache> {
    let bytes = fs::read(root_path.join(DISK_CACHE_FILE)).ok()?;
    let parsed: PersistedDbstatCache = serde_json::from_slice(&bytes).ok()?;
    if parsed.version != DISK_CACHE_VERSION || parsed.root_id != root_id {
        return None;
    }
    Some(parsed)
}

/// Single ordered disk publisher per root: persists the latest `dbstat` cache under
/// `disk_publish_lock` only if `invalidation_epoch` has not advanced.
async fn publish_dbstat_disk_cache(
    cache: &Arc<RootStorageCache>,
    root_path: &Path,
    root_id: &str,
    expected_epoch: u64,
) {
    let _pub_guard = cache.disk_publish_lock.lock().await;
    let payload = {
        let Ok(state) = cache.state.lock() else {
            return;
        };
        if state.invalidation_epoch != expected_epoch {
            return;
        }
        let Some(table_bytes) = state.dbstat_table_bytes.clone() else {
            return;
        };
        PersistedDbstatCache {
            version: DISK_CACHE_VERSION,
            root_id: root_id.to_owned(),
            dbstat_available: state.dbstat_available,
            dbstat_table_bytes: table_bytes,
            dbstat_page_count: state.dbstat_page_count,
            dbstat_freelist_count: state.dbstat_freelist_count,
        }
    };

    let path_owned = root_path.to_owned();
    let _ = tokio::task::spawn_blocking(move || {
        let Ok(bytes) = serde_json::to_vec(&payload) else {
            return;
        };
        static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = path_owned.join(format!(
            ".storage-dbstat-cache-v1.tmp.{}.{seq}",
            std::process::id()
        ));
        let dst = path_owned.join(DISK_CACHE_FILE);
        if fs::write(&tmp, bytes).is_ok() {
            if fs::rename(&tmp, &dst).is_err() {
                let _ = fs::remove_file(&tmp);
            }
        } else {
            let _ = fs::remove_file(&tmp);
        }
    })
    .await;
}

async fn ensure_dbstat_disk_loaded(cache: &Arc<RootStorageCache>, root_path: &Path, root_id: &str) {
    let already_loaded = cache.state.lock().map(|s| s.disk_loaded).unwrap_or(true);
    if already_loaded {
        return;
    }
    let path_owned = root_path.to_owned();
    let id_owned = root_id.to_owned();
    let loaded =
        tokio::task::spawn_blocking(move || load_dbstat_disk_cache(&path_owned, &id_owned))
            .await
            .ok()
            .flatten();
    if let Ok(mut state) = cache.state.lock()
        && !state.disk_loaded
    {
        state.disk_loaded = true;
        if let Some(disk) = loaded
            && state.dbstat_table_bytes.is_none()
        {
            state.dbstat_available = disk.dbstat_available;
            state.dbstat_table_bytes = Some(disk.dbstat_table_bytes);
            state.dbstat_page_count = disk.dbstat_page_count;
            state.dbstat_freelist_count = disk.dbstat_freelist_count;
        }
    }
}

/// Return an exact, up-to-date `AgentStorageSummary` via three tiers:
/// - L0 (0.01 ms): exact `RootStore::write_generation()` memory hit
/// - L1 (~2-5 ms): exact per-CID differential update driven by SQLite writer `update_hook`
/// - L2: sparse chunked full scan (memory proportional to occupied ID chunks)
///
/// Concurrent writes during a scan NEVER discard the in-memory tracker: the tracker is retained
/// at its proven read-snapshot lower bound `snapshot_lower_bound_gen` so subsequent calls replay
/// only `[lower_bound + 1 ..= latest]` idempotently instead of falling back to repeated full scans.
async fn cached_agent_summary(
    log: &RootStore,
    writer: &DataWriter,
) -> Result<Arc<AgentStorageSummary>, String> {
    let root_id = log
        .owned_root()
        .map_err(|_| "settings_storage_unavailable")?
        .root_id()
        .to_owned();
    let instance_id = log.instance_id();
    let cache = cache_for_root(&root_id);

    // L0: exact (instance_id, write_generation) fast path so reopening RootStore in-process
    // with a fresh generation counter starting at 0 can NEVER collide with a closed instance.
    let gen_before = log.write_generation();
    if let Ok(mut state) = cache.state.lock()
        && state.instance_id == Some(instance_id)
        && state.write_generation == Some(gen_before)
        && let Some(summary) = state.summary.clone()
    {
        if state.tracker.is_some() {
            let next_deadline = tokio::time::Instant::now() + TRACKER_IDLE_TTL;
            state.tracker_expires_at = Some(
                state
                    .tracker_expires_at
                    .map_or(next_deadline, |cur| cur.max(next_deadline)),
            );
        }
        return Ok(summary);
    }

    // Singleflight: coalesce concurrent overview/sessions requests for the same root.
    let _guard = cache.agent_refresh_lock.lock().await;
    let gen_locked = log.write_generation();
    let start_epoch = cache
        .state
        .lock()
        .map(|s| s.invalidation_epoch)
        .unwrap_or(0);
    if let Ok(mut state) = cache.state.lock()
        && state.instance_id == Some(instance_id)
        && state.write_generation == Some(gen_locked)
        && let Some(summary) = state.summary.clone()
    {
        if state.tracker.is_some() {
            let next_deadline = tokio::time::Instant::now() + TRACKER_IDLE_TTL;
            state.tracker_expires_at = Some(
                state
                    .tracker_expires_at
                    .map_or(next_deadline, |cur| cur.max(next_deadline)),
            );
        }
        return Ok(summary);
    }

    // Take existing in-memory tracker ONLY if it belongs to this writer instance.
    let (taken_tracker, stale_tracker, stale_reaper) = match cache.state.lock() {
        Ok(mut s) => {
            if s.instance_id != Some(instance_id) {
                let stale_tracker = s.tracker.take();
                let stale_reaper = s.tracker_reaper.take();
                s.tracker_reaper_id = s.tracker_reaper_id.wrapping_add(1);
                s.tracker_generation = None;
                s.tracker_expires_at = None;
                s.summary = None;
                s.write_generation = None;
                (None, stale_tracker, stale_reaper)
            } else {
                s.tracker_expires_at = None;
                match (s.tracker.take(), s.tracker_generation.take()) {
                    (Some(tracker), Some(t_gen)) => (Some((tracker, t_gen)), None, None),
                    (stale, _) => (None, stale, None),
                }
            }
        }
        Err(_) => (None, None, None),
    };
    if let Some(handle) = stale_reaper {
        handle.abort();
    }
    drop(stale_tracker);

    let (summary, updated_tracker, snapshot_lower_bound_gen) = if let Some((tracker, tracker_gen)) =
        taken_tracker
    {
        let changes = log.storage_changes_since(tracker_gen);
        let current_gen = match &changes {
            StorageChangesSince::Unchanged { current_generation }
            | StorageChangesSince::Delta {
                current_generation, ..
            }
            | StorageChangesSince::RequiresFullRescan { current_generation } => *current_generation,
        };
        match maka_agent_state::storage::refresh_tracker(writer, tracker, changes)
            .await
            .map_err(|_| "settings_storage_unavailable")?
        {
            Some((summary, next_tracker)) => (Arc::new(summary), next_tracker, current_gen),
            None => {
                let gen_scan = log.write_generation();
                let (summary, rebuilt) = maka_agent_state::storage::inspect_with_tracker(writer)
                    .await
                    .map_err(|_| "settings_storage_unavailable")?;
                (Arc::new(summary), rebuilt, gen_scan)
            }
        }
    } else {
        let gen_scan = log.write_generation();
        let (summary, rebuilt) = maka_agent_state::storage::inspect_with_tracker(writer)
            .await
            .map_err(|_| "settings_storage_unavailable")?;
        (Arc::new(summary), rebuilt, gen_scan)
    };

    let gen_after = log.write_generation();
    let mut deferred_drop: Option<AgentStorageTracker> = Some(updated_tracker);
    if let Ok(mut state) = cache.state.lock()
        && state.invalidation_epoch == start_epoch
    {
        state.instance_id = Some(instance_id);
        let next_tracker = deferred_drop.take().expect("tracker present");
        deferred_drop = state.tracker.replace(next_tracker);
        state.tracker_generation = Some(snapshot_lower_bound_gen);
        let deadline = tokio::time::Instant::now() + TRACKER_IDLE_TTL;
        let next_deadline = state
            .tracker_expires_at
            .map_or(deadline, |cur| cur.max(deadline));
        state.tracker_expires_at = Some(next_deadline);
        if state.tracker_reaper.is_none() {
            state.tracker_reaper_id = state.tracker_reaper_id.wrapping_add(1);
            let reaper_id = state.tracker_reaper_id;
            let weak = Arc::downgrade(&cache);
            let handle =
                tokio::spawn(run_tracker_reaper(weak, reaper_id, next_deadline)).abort_handle();
            state.tracker_reaper = Some(handle);
        }
        if gen_after == snapshot_lower_bound_gen {
            state.write_generation = Some(snapshot_lower_bound_gen);
            state.summary = Some(summary.clone());
        } else {
            state.write_generation = None;
            state.summary = None;
        }
    }
    drop(deferred_drop);

    Ok(summary)
}

fn is_contents_storage_object(name: &str) -> bool {
    name == "contents"
        || name.starts_with("sqlite_autoindex_contents")
        || name == "content_payload_sizes"
        || name == "content_packs"
        || name == "content_packs_gc"
        || name == "contents_pack_id"
        || name == "content_pack_state"
        || name == "loose_contents"
        || name == "contents_loose_id"
}

fn should_measure_dbstat_table(name: &str) -> bool {
    if is_contents_storage_object(name) {
        return false;
    }
    is_search_index_table(name)
        || is_memory_table(name)
        || is_plugin_table(name)
        || is_checkpoint_table(name)
        || is_conversation_table(name)
}

/// Bidirectional drift predicate for `dbstat` cache freshness.
/// Detects total page growth/shrinkage, freelist growth/shrinkage (e.g. bulk deletes before
/// VACUUM), and used-page changes so stale table breakdowns never persist indefinitely.
fn dbstat_needs_refresh(
    cached_pages: u64,
    cached_freelist: u64,
    cur_pages: u64,
    cur_freelist: u64,
    page_size: u64,
) -> bool {
    let min_page_delta = DBSTAT_REFRESH_MIN_BYTES
        .checked_div(page_size.max(1))
        .unwrap_or(16_384)
        .max(1);
    let threshold = (cached_pages / 50).max(min_page_delta);
    let page_delta = cur_pages.abs_diff(cached_pages);
    let cached_used = cached_pages.saturating_sub(cached_freelist);
    let cur_used = cur_pages.saturating_sub(cur_freelist);
    let used_delta = cur_used.abs_diff(cached_used);
    let freelist_delta = cur_freelist.abs_diff(cached_freelist);
    page_delta >= threshold
        || used_delta >= threshold
        || freelist_delta >= threshold
        || (cached_freelist > 0 && cur_freelist == 0)
}

struct ClearDbstatInflight {
    cache: Arc<RootStorageCache>,
}

impl Drop for ClearDbstatInflight {
    fn drop(&mut self) {
        if let Ok(mut state) = self.cache.state.lock() {
            state.dbstat_inflight = None;
        }
    }
}

/// True singleflight for `dbstat`: at most ONE refresh task runs per root at a time;
/// concurrent callers join the same watch channel.
fn start_or_join_dbstat_refresh(
    log: Arc<RootStore>,
    root_path: PathBuf,
    root_id: String,
    cache: Arc<RootStorageCache>,
    page_count: u64,
    freelist_count: u64,
) -> DbstatWatchRx {
    let (tx, rx, epoch) = {
        let mut state = cache.state.lock().expect("dbstat singleflight lock");
        if let Some(existing) = state.dbstat_inflight.as_ref() {
            return existing.clone();
        }
        let (tx, rx) = tokio::sync::watch::channel(None);
        state.dbstat_inflight = Some(rx.clone());
        (tx, rx, state.invalidation_epoch)
    };

    tokio::spawn(async move {
        let clear_guard = ClearDbstatInflight {
            cache: cache.clone(),
        };
        let (available, table_bytes) = match log
            .storage_database_table_bytes(should_measure_dbstat_table)
            .await
        {
            Ok(result) => result,
            Err(_) => {
                // Clear inflight before waking waiters so an immediate retry starts fresh.
                drop(clear_guard);
                let _ = tx.send(Some(Err("settings_storage_unavailable")));
                return;
            }
        };
        let mut should_publish = false;
        if let Ok(mut state) = cache.state.lock()
            && state.invalidation_epoch == epoch
        {
            state.dbstat_available = available;
            state.dbstat_table_bytes = Some(table_bytes.clone());
            state.dbstat_page_count = page_count;
            state.dbstat_freelist_count = freelist_count;
            should_publish = true;
        }
        if should_publish {
            publish_dbstat_disk_cache(&cache, &root_path, &root_id, epoch).await;
        }
        drop(clear_guard);
        let _ = tx.send(Some(Ok((available, table_bytes))));
    });

    rx
}

/// Returns `Ok((dbstat_available, dbstat_pending, table_bytes))`.
/// Propagates SQLite query failures instead of caching/persisting an empty breakdown.
async fn cached_dbstat_table_bytes(
    log: &RootStore,
    bg_log: Option<&Arc<RootStore>>,
    root_path: &Path,
    quick: &QuickDatabaseStorageStats,
    wait_for_dbstat: bool,
) -> Result<(bool, bool, BTreeMap<String, u64>), String> {
    let owner = log
        .owned_root()
        .map_err(|_| "settings_storage_unavailable".to_owned())?;
    let root_id = owner.root_id().to_owned();
    let cache = cache_for_root(&root_id);
    ensure_dbstat_disk_loaded(&cache, root_path, &root_id).await;

    // Small databases (<= 128 MiB): synchronous filtered dbstat is < 20 ms and exact.
    if quick.page_count.saturating_mul(quick.page_size) <= SYNC_DBSTAT_MAX_BYTES {
        if let Ok(state) = cache.state.lock()
            && state.dbstat_page_count == quick.page_count
            && state.dbstat_freelist_count == quick.freelist_count
            && let Some(ref map) = state.dbstat_table_bytes
        {
            return Ok((state.dbstat_available, false, map.clone()));
        }
        let epoch = cache
            .state
            .lock()
            .map(|s| s.invalidation_epoch)
            .unwrap_or(0);
        let (available, table_bytes) = log
            .storage_database_table_bytes(should_measure_dbstat_table)
            .await
            .map_err(|_| "settings_storage_unavailable".to_owned())?;
        let mut should_publish = false;
        if let Ok(mut state) = cache.state.lock()
            && state.invalidation_epoch == epoch
        {
            state.dbstat_available = available;
            state.dbstat_table_bytes = Some(table_bytes.clone());
            state.dbstat_page_count = quick.page_count;
            state.dbstat_freelist_count = quick.freelist_count;
            should_publish = true;
        }
        if should_publish {
            publish_dbstat_disk_cache(&cache, root_path, &root_id, epoch).await;
        }
        return Ok((available, false, table_bytes));
    }

    // Multi-GB databases: serve cached table_bytes immediately and refresh via true singleflight
    // when total, used, or freelist pages drift significantly.
    let cached = cache.state.lock().ok().and_then(|state| {
        state.dbstat_table_bytes.as_ref().map(|map| {
            let stale = dbstat_needs_refresh(
                state.dbstat_page_count,
                state.dbstat_freelist_count,
                quick.page_count,
                quick.freelist_count,
                quick.page_size,
            );
            (state.dbstat_available, map.clone(), stale)
        })
    });

    let stale_fallback = if let Some((available, map, stale)) = cached {
        if !stale || bg_log.is_none() {
            return Ok((available, false, map));
        }
        Some((available, map))
    } else {
        None
    };

    let Some(arc_log) = bg_log else {
        let (available, table_bytes) = log
            .storage_database_table_bytes(should_measure_dbstat_table)
            .await
            .map_err(|_| "settings_storage_unavailable".to_owned())?;
        return Ok((available, false, table_bytes));
    };

    let mut rx = start_or_join_dbstat_refresh(
        Arc::clone(arc_log),
        root_path.to_owned(),
        root_id,
        cache,
        quick.page_count,
        quick.freelist_count,
    );
    if let Some(res) = rx.borrow().clone() {
        return res
            .map(|(available, map)| (available, false, map))
            .map_err(str::to_owned);
    }
    if !wait_for_dbstat && let Some((available, map)) = stale_fallback {
        return Ok((available, true, map));
    }
    let await_result = async {
        while rx.changed().await.is_ok() {
            if let Some(res) = rx.borrow().clone() {
                return Some(res);
            }
        }
        None
    };
    if wait_for_dbstat {
        match await_result.await {
            Some(Ok((available, map))) => Ok((available, false, map)),
            Some(Err(code)) => Err(code.to_owned()),
            None => Err("settings_storage_unavailable".to_owned()),
        }
    } else {
        match tokio::time::timeout(
            std::time::Duration::from_millis(COLD_DBSTAT_WAIT_MS),
            await_result,
        )
        .await
        {
            Ok(Some(Ok((available, map)))) => Ok((available, false, map)),
            Ok(Some(Err(code))) => Err(code.to_owned()),
            Ok(None) => Err("settings_storage_unavailable".to_owned()),
            Err(_) => Ok((true, true, BTreeMap::new())),
        }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsStorageOverviewRead")]
pub struct OverviewRead {
    #[serde(default)]
    pub wait_for_dbstat: bool,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "SettingsStorageCategoryId")]
pub enum CategoryId {
    Conversations,
    Worktrees,
    Checkpoints,
    SearchMemory,
    Plugins,
    System,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsStorageCategory")]
pub struct CategorySummary {
    pub id: CategoryId,
    pub bytes: u64,
    pub reclaimable_bytes: u64,
    pub item_count: u64,
    pub secondary_count: u64,
    pub warning: bool,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsStoragePluginItem")]
pub struct PluginStorageItem {
    pub package_id: String,
    pub installed: bool,
    pub active: bool,
    pub versions: u64,
    pub package_bytes: u64,
    pub kv_bytes: u64,
    pub dir_bytes: u64,
    pub total_bytes: u64,
    pub orphaned: bool,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<String>")]
    pub dir_name: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsStorageOverviewDetails")]
pub struct OverviewDetails {
    pub artifact_bytes: u64,
    pub imported_snapshot_bytes: u64,
    pub shared_content_bytes: u64,
    pub search_index_bytes: u64,
    pub memory_bytes: u64,
    pub memory_entry_count: u64,
    pub database_bytes: u64,
    pub database_core_bytes: u64,
    pub database_wal_bytes: u64,
    pub database_freelist_bytes: u64,
    pub pending_content_releases: u64,
    pub dbstat_available: bool,
    pub dbstat_pending: bool,
    pub config_bytes: u64,
    pub client_state_bytes: u64,
    pub updates_cache_bytes: u64,
    pub updates_cache_files: u64,
    pub host_logs_bytes: u64,
    pub host_logs_files: u64,
    pub checkpoint_orphan_bytes: u64,
    pub checkpoint_orphan_objects: u64,
    pub checkpoint_orphan_sessions: u64,
    pub checkpoint_active_operations: u64,
    pub worktree_orphan_count: u64,
    pub plugins: Vec<PluginStorageItem>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsStorageOverview")]
pub struct StorageOverview {
    pub state_root_path: String,
    pub total_bytes: u64,
    pub reclaimable_safe_bytes: u64,
    pub categories: Vec<CategorySummary>,
    pub details: OverviewDetails,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "SettingsStorageSessionFilter")]
pub enum SessionFilter {
    #[default]
    All,
    Archived,
    Media,
    Imported,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsStorageSessionsRead")]
pub struct SessionsRead {
    #[serde(default)]
    pub filter: SessionFilter,
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub offset: usize,
    #[serde(default)]
    pub limit: usize,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsStorageSessionItem")]
pub struct SessionItem {
    pub session_id: String,
    pub revision: u64,
    pub title: String,
    pub kind: String,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<String>")]
    pub workspace_path: Option<String>,
    pub archived: bool,
    pub pinned: bool,
    pub working: bool,
    pub imported: bool,
    pub updated_at_ms: u64,
    pub artifact_count: u64,
    pub artifact_bytes: u64,
    pub referenced_bytes: u64,
    pub reclaimable_bytes: u64,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsStorageSessionsPage")]
pub struct SessionsPage {
    pub total_count: u64,
    pub filtered_count: u64,
    pub archived_count: u64,
    pub archived_reclaimable_bytes: u64,
    pub items: Vec<SessionItem>,
    pub has_more: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsStorageWorktreesRead")]
pub struct WorktreesRead {}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsStorageArchivedSessionsRead")]
pub struct ArchivedSessionsRead {}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsStorageArchivedSessionRef")]
pub struct ArchivedSessionRef {
    pub session_id: String,
    pub revision: u64,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsStorageArchivedSessionsOutput")]
pub struct ArchivedSessionsOutput {
    pub items: Vec<ArchivedSessionRef>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "SettingsStorageWorktreeStatus")]
pub enum WorktreeStatus {
    Working,
    Idle,
    Orphan,
    Retired,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "SettingsStorageWorktreeGitState")]
pub enum WorktreeGitState {
    Clean,
    Dirty,
    Unknown,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsStorageWorktreeItem")]
pub struct WorktreeItem {
    pub id: String,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<String>")]
    pub session_id: Option<String>,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<String>")]
    pub session_title: Option<String>,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<String>")]
    pub source_path: Option<String>,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<String>")]
    pub branch: Option<String>,
    pub bytes: u64,
    pub status: WorktreeStatus,
    pub git_state: WorktreeGitState,
    pub dirty: bool,
    pub locked: bool,
    pub removable: bool,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsStorageWorktreesPage")]
pub struct WorktreesPage {
    pub total_bytes: u64,
    pub clean_reclaimable_bytes: u64,
    pub items: Vec<WorktreeItem>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsStorageCheckpointsRead")]
pub struct CheckpointsRead {}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsStorageCheckpointSessionItem")]
pub struct CheckpointSessionItem {
    pub session_id: String,
    pub session_title: String,
    pub archived: bool,
    pub checkpoint_count: u64,
    pub referenced_bytes: u64,
    pub reclaimable_bytes: u64,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<u64>")]
    pub latest_modified_at_ms: Option<u64>,
    pub active: bool,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsStorageCheckpointsPage")]
pub struct CheckpointsPage {
    pub shared_storage: bool,
    pub total_bytes: u64,
    pub orphan_bytes: u64,
    pub orphan_object_count: u64,
    pub orphan_session_count: u64,
    pub active_operation_count: u64,
    pub sessions: Vec<CheckpointSessionItem>,
}

#[derive(Clone, Copy, Debug, Hash, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "SettingsStorageSafeTarget")]
pub enum SafeReclaimTarget {
    Database,
    UpdatesCache,
    HostLogs,
    OrphanCheckpoints,
    CleanWorktrees,
    OrphanPluginData,
}

#[derive(Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "SettingsStorageCleanupAction")]
pub enum CleanupAction {
    CompactDatabase,
    ReclaimSafe {
        targets: Vec<SafeReclaimTarget>,
    },
    RemoveWorktrees {
        ids: Vec<String>,
        #[serde(default)]
        allow_dirty_ids: Vec<String>,
    },
    PurgeCheckpoints {
        session_ids: Vec<String>,
    },
    RemoveOrphanPluginDir {
        dir_name: String,
    },
    ApplyStorageLifecycle {
        #[serde(default)]
        policy: Option<maka_agent_facts::configuration::policy::StorageLifecyclePolicy>,
        #[serde(default)]
        dry_run: bool,
        #[serde(default)]
        max_sessions: Option<usize>,
    },
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsStorageCleanupInput")]
pub struct CleanupInput {
    pub action: CleanupAction,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsStorageCleanupResult")]
pub struct CleanupResult {
    pub reclaimed_bytes: u64,
    pub removed_items: u64,
    pub skipped_items: u64,
}

#[derive(Deserialize)]
struct StoredWorktreeAllocation {
    session: String,
    #[allow(dead_code)]
    fingerprint: String,
    path: String,
    #[allow(dead_code)]
    identity: Value,
    binding: Binding,
}

pub async fn overview(log: &RootStore, input: Value) -> Result<Value, String> {
    overview_inner(log, None, input).await
}

pub async fn overview_arc(log: &Arc<RootStore>, input: Value) -> Result<Value, String> {
    overview_inner(log.as_ref(), Some(Arc::clone(log)), input).await
}

async fn overview_inner(
    log: &RootStore,
    bg_log: Option<Arc<RootStore>>,
    input: Value,
) -> Result<Value, String> {
    let req: OverviewRead =
        serde_json::from_value(input).map_err(|_| "settings_storage_input_invalid")?;
    let owner = log
        .owned_root()
        .map_err(|_| "settings_storage_unavailable")?;
    let root_path = owner.canonical_path().to_owned();
    let writer = log
        .data_writer()
        .map_err(|_| "settings_storage_unavailable")?;

    let root_for_fs = root_path.clone();
    let owner_for_fs = Arc::clone(&owner);
    // Run all 4 independent probes truly in parallel (quick stats ~2 ms, checkpoints ~1 ms,
    // incremental agent summary ~2-5 ms, parallel filesystem/worktree scan ~35 ms).
    let (quick_stats, ckpt_overview, agent_summary, raw_fs) = tokio::try_join!(
        async {
            log.storage_database_quick_stats()
                .await
                .map_err(|_| "settings_storage_unavailable".to_owned())
        },
        async {
            log.inspect_checkpoints_storage()
                .await
                .map_err(|_| "settings_storage_unavailable".to_owned())
        },
        async { cached_agent_summary(log, &writer).await },
        async {
            tokio::task::spawn_blocking(move || scan_filesystem_raw(&root_for_fs, &owner_for_fs))
                .await
                .map_err(|_| "settings_storage_unavailable".to_owned())
        }
    )?;

    let (dbstat_available, dbstat_pending, table_bytes) = cached_dbstat_table_bytes(
        log,
        bg_log.as_ref(),
        &root_path,
        &quick_stats,
        req.wait_for_dbstat,
    )
    .await?;

    let pinned_worktrees: HashSet<String> = raw_fs
        .worktree_dirs
        .iter()
        .filter(|entry| WorktreeId::parse(&entry.id).is_some() && log.is_worktree_pinned(&entry.id))
        .map(|entry| entry.id.clone())
        .collect();
    let root_for_orphan_git = root_path.clone();
    let usage_for_finalize = agent_summary.worktree_usage.clone();
    let fs_scan = tokio::task::spawn_blocking(move || {
        finalize_filesystem_scan(
            &root_for_orphan_git,
            raw_fs,
            &usage_for_finalize,
            &pinned_worktrees,
        )
    })
    .await
    .map_err(|_| "settings_storage_unavailable")?;

    let overview = assemble_overview(
        &root_path,
        &quick_stats,
        dbstat_available,
        dbstat_pending,
        &table_bytes,
        &ckpt_overview,
        &agent_summary,
        &fs_scan,
    );
    serde_json::to_value(overview).map_err(|_| "settings_storage_encode_failed".into())
}

pub async fn sessions(log: &RootStore, input: Value) -> Result<Value, String> {
    let req: SessionsRead =
        serde_json::from_value(input).map_err(|_| "settings_storage_input_invalid")?;
    let writer = log
        .data_writer()
        .map_err(|_| "settings_storage_unavailable")?;
    let summary = cached_agent_summary(log, &writer).await?;

    let total_count = summary.sessions.len() as u64;
    let archived_count = summary.sessions.iter().filter(|s| s.archived).count() as u64;
    let archived_reclaimable_bytes: u64 = summary
        .sessions
        .iter()
        .filter(|s| s.archived && !s.working)
        .map(|s| s.reclaimable_bytes)
        .sum();

    let needle = req.query.trim().to_lowercase();
    let filtered: Vec<&SessionStorageEntry> = summary
        .sessions
        .iter()
        .filter(|s| match req.filter {
            SessionFilter::All => true,
            SessionFilter::Archived => s.archived,
            SessionFilter::Media => s.artifact_count > 0 || s.artifact_bytes > 0,
            SessionFilter::Imported => s.imported,
        })
        .filter(|s| {
            if needle.is_empty() {
                return true;
            }
            s.title.to_lowercase().contains(&needle)
                || s.session_id.to_lowercase().contains(&needle)
                || s.workspace_path
                    .as_deref()
                    .is_some_and(|p| p.to_lowercase().contains(&needle))
        })
        .collect();

    let filtered_count = filtered.len() as u64;
    let limit = if req.limit == 0 {
        50
    } else {
        req.limit.min(MAX_SESSIONS_PAGE_LIMIT)
    };
    let start = req.offset.min(filtered.len());
    let end = start.saturating_add(limit).min(filtered.len());
    let has_more = end < filtered.len();

    let items = filtered[start..end]
        .iter()
        .map(|s| SessionItem {
            session_id: s.session_id.clone(),
            revision: s.revision,
            title: s.title.clone(),
            kind: s.kind.clone(),
            workspace_path: s.workspace_path.clone(),
            archived: s.archived,
            pinned: s.pinned,
            working: s.working,
            imported: s.imported,
            updated_at_ms: s.updated_at_ms,
            artifact_count: s.artifact_count,
            artifact_bytes: s.artifact_bytes,
            referenced_bytes: s.referenced_bytes,
            reclaimable_bytes: s.reclaimable_bytes,
        })
        .collect();

    serde_json::to_value(SessionsPage {
        total_count,
        filtered_count,
        archived_count,
        archived_reclaimable_bytes,
        items,
        has_more,
    })
    .map_err(|_| "settings_storage_encode_failed".into())
}

pub async fn archived_sessions(log: &RootStore, input: Value) -> Result<Value, String> {
    let _: ArchivedSessionsRead =
        serde_json::from_value(input).map_err(|_| "settings_storage_input_invalid")?;
    let writer = log
        .data_writer()
        .map_err(|_| "settings_storage_unavailable")?;
    let targets = maka_agent_state::storage::list_archived_removable_sessions(&writer)
        .await
        .map_err(|_| "settings_storage_unavailable")?;
    let items = targets
        .into_iter()
        .map(|t| ArchivedSessionRef {
            session_id: t.session_id,
            revision: t.revision,
        })
        .collect();
    serde_json::to_value(ArchivedSessionsOutput { items })
        .map_err(|_| "settings_storage_encode_failed".into())
}

pub async fn worktrees(log: &RootStore, input: Value) -> Result<Value, String> {
    let _: WorktreesRead =
        serde_json::from_value(input).map_err(|_| "settings_storage_input_invalid")?;
    let owner = log
        .owned_root()
        .map_err(|_| "settings_storage_unavailable")?;
    let root_path = owner.canonical_path().to_owned();
    let writer = log
        .data_writer()
        .map_err(|_| "settings_storage_unavailable")?;
    let usage = maka_agent_state::storage::inspect_worktree_usage(&writer)
        .await
        .map_err(|_| "settings_storage_unavailable")?;
    let pinned_worktrees = collect_pinned_worktrees(log, &root_path).await;

    let page = tokio::task::spawn_blocking(move || {
        inspect_worktrees(&root_path, &usage, &pinned_worktrees)
    })
    .await
    .map_err(|_| "settings_storage_unavailable")?;

    serde_json::to_value(page).map_err(|_| "settings_storage_encode_failed".into())
}

pub async fn checkpoints(log: &RootStore, input: Value) -> Result<Value, String> {
    let _: CheckpointsRead =
        serde_json::from_value(input).map_err(|_| "settings_storage_input_invalid")?;
    let writer = log
        .data_writer()
        .map_err(|_| "settings_storage_unavailable")?;
    let (ckpt, session_lookup) = tokio::try_join!(
        async {
            log.inspect_checkpoints_storage()
                .await
                .map_err(|_| "settings_storage_unavailable".to_owned())
        },
        async {
            maka_agent_state::storage::list_session_labels(&writer)
                .await
                .map_err(|_| "settings_storage_unavailable".to_owned())
        }
    )?;

    let sessions = ckpt
        .sessions
        .into_iter()
        .map(|entry| {
            let (title, archived) = session_lookup
                .get(entry.session_id.as_str())
                .map(|(t, a)| (t.as_str(), *a))
                .unwrap_or(("", false));
            CheckpointSessionItem {
                session_id: entry.session_id,
                session_title: title.to_owned(),
                archived,
                checkpoint_count: entry.checkpoint_count,
                referenced_bytes: entry.referenced_bytes,
                reclaimable_bytes: entry.reclaimable_bytes,
                latest_modified_at_ms: entry.latest_modified_at_ms,
                active: entry.active,
            }
        })
        .collect();

    serde_json::to_value(CheckpointsPage {
        shared_storage: ckpt.shared_storage,
        total_bytes: ckpt.total_bytes,
        orphan_bytes: ckpt.orphan_bytes,
        orphan_object_count: ckpt.orphan_object_count,
        orphan_session_count: ckpt.orphan_session_count,
        active_operation_count: ckpt.active_operation_count,
        sessions,
    })
    .map_err(|_| "settings_storage_encode_failed".into())
}

pub async fn cleanup(
    log: &RootStore,
    store: &maka_config::ConfigurationStore,
    input: Value,
) -> Result<Value, String> {
    let req: CleanupInput =
        serde_json::from_value(input).map_err(|_| "settings_storage_input_invalid")?;
    let owner = log
        .owned_root()
        .map_err(|_| "settings_storage_unavailable")?;
    let root_path = owner.canonical_path().to_owned();

    let result = match req.action {
        CleanupAction::CompactDatabase => {
            let report = log
                .compact_storage()
                .await
                .map_err(|_| "settings_storage_cleanup_failed")?;
            CleanupResult {
                reclaimed_bytes: report.reclaimed_bytes,
                removed_items: report.released_content_rows,
                skipped_items: 0,
            }
        }
        CleanupAction::ReclaimSafe { targets } => {
            let set: HashSet<SafeReclaimTarget> = targets.into_iter().collect();
            let mut reclaimed_bytes = 0u64;
            let mut removed_items = 0u64;
            let mut skipped_items = 0u64;

            if set.contains(&SafeReclaimTarget::UpdatesCache) {
                let (bytes, files) = tokio::task::spawn_blocking(clean_updates_cache)
                    .await
                    .map_err(|_| "settings_storage_cleanup_failed")?;
                reclaimed_bytes = reclaimed_bytes.saturating_add(bytes);
                removed_items = removed_items.saturating_add(files);
            }

            if set.contains(&SafeReclaimTarget::HostLogs) {
                let owner_clone = Arc::clone(&owner);
                let (bytes, items, skipped) =
                    tokio::task::spawn_blocking(move || clean_host_logs(&owner_clone))
                        .await
                        .map_err(|_| "settings_storage_cleanup_failed")?
                        .map_err(|_| "settings_storage_cleanup_failed")?;
                reclaimed_bytes = reclaimed_bytes.saturating_add(bytes);
                removed_items = removed_items.saturating_add(items);
                skipped_items = skipped_items.saturating_add(skipped);
            }

            if set.contains(&SafeReclaimTarget::OrphanCheckpoints)
                && !log.is_shared_checkpoint_storage()
            {
                match log.gc_orphan_checkpoints().await {
                    Ok(report) => {
                        reclaimed_bytes = reclaimed_bytes.saturating_add(report.reclaimed_bytes);
                        removed_items = removed_items.saturating_add(report.deleted_objects);
                        skipped_items = skipped_items.saturating_add(report.skipped_active);
                    }
                    Err(StoreError::SessionBusy) => {
                        // A busy checkpoint worker must not abort independent cleanup targets.
                        skipped_items = skipped_items.saturating_add(1);
                    }
                    Err(_) => return Err("settings_storage_cleanup_failed".into()),
                }
            }

            if set.contains(&SafeReclaimTarget::CleanWorktrees) {
                let writer = log
                    .data_writer()
                    .map_err(|_| "settings_storage_cleanup_failed")?;
                let usage = maka_agent_state::storage::inspect_worktree_usage(&writer)
                    .await
                    .map_err(|_| "settings_storage_cleanup_failed")?;
                let pinned_worktrees = collect_pinned_worktrees(log, &root_path).await;
                let root_clone = root_path.clone();
                let page = tokio::task::spawn_blocking(move || {
                    inspect_worktrees(&root_clone, &usage, &pinned_worktrees)
                })
                .await
                .map_err(|_| "settings_storage_cleanup_failed")?;
                // Automatic safe reclaim ONLY deletes Orphan/Retired worktrees proven Clean.
                let clean_ids: Vec<String> = page
                    .items
                    .into_iter()
                    .filter(|w| w.removable && w.git_state == WorktreeGitState::Clean)
                    .map(|w| w.id)
                    .collect();
                if !clean_ids.is_empty() {
                    let wt_res = remove_worktrees(log, &root_path, &clean_ids, &[]).await?;
                    reclaimed_bytes = reclaimed_bytes.saturating_add(wt_res.reclaimed_bytes);
                    removed_items = removed_items.saturating_add(wt_res.removed_items);
                    skipped_items = skipped_items.saturating_add(wt_res.skipped_items);
                }
            }

            if set.contains(&SafeReclaimTarget::OrphanPluginData) {
                let db_stats = log
                    .storage_database_quick_stats()
                    .await
                    .map_err(|_| "settings_storage_cleanup_failed")?;
                let orphan_dirs = find_orphan_plugin_dirs(&root_path, &db_stats).await?;
                let root_clone = root_path.clone();
                let (bytes, count) = tokio::task::spawn_blocking(move || {
                    let mut total_bytes = 0u64;
                    let mut total_count = 0u64;
                    for dir_name in orphan_dirs {
                        if let Some(removed) = remove_plugin_data_subdir(&root_clone, &dir_name) {
                            total_bytes = total_bytes.saturating_add(removed);
                            total_count = total_count.saturating_add(1);
                        }
                    }
                    (total_bytes, total_count)
                })
                .await
                .map_err(|_| "settings_storage_cleanup_failed")?;
                reclaimed_bytes = reclaimed_bytes.saturating_add(bytes);
                removed_items = removed_items.saturating_add(count);
            }

            if set.contains(&SafeReclaimTarget::Database) {
                let report = log
                    .compact_storage()
                    .await
                    .map_err(|_| "settings_storage_cleanup_failed")?;
                reclaimed_bytes = reclaimed_bytes.saturating_add(report.reclaimed_bytes);
                removed_items = removed_items.saturating_add(report.released_content_rows);
            }

            CleanupResult {
                reclaimed_bytes,
                removed_items,
                skipped_items,
            }
        }
        CleanupAction::RemoveWorktrees {
            ids,
            allow_dirty_ids,
        } => remove_worktrees(log, &root_path, &ids, &allow_dirty_ids).await?,
        CleanupAction::PurgeCheckpoints { session_ids } => {
            if log.is_shared_checkpoint_storage() {
                return Err("settings_storage_shared_checkpoints_readonly".into());
            }
            let report =
                log.purge_session_checkpoints(&session_ids)
                    .await
                    .map_err(|err| match err {
                        StoreError::SessionBusy => "settings_storage_busy",
                        _ => "settings_storage_cleanup_failed",
                    })?;
            CleanupResult {
                reclaimed_bytes: report.reclaimed_bytes,
                removed_items: report.deleted_sessions,
                skipped_items: report.skipped_active,
            }
        }
        CleanupAction::RemoveOrphanPluginDir { dir_name } => {
            if !is_safe_single_component(&dir_name) {
                return Err("settings_storage_input_invalid".into());
            }
            let db_stats = log
                .storage_database_quick_stats()
                .await
                .map_err(|_| "settings_storage_cleanup_failed")?;
            let orphans = find_orphan_plugin_dirs(&root_path, &db_stats).await?;
            if !orphans.contains(&dir_name) {
                return Err("settings_storage_protected".into());
            }
            let root_clone = root_path.clone();
            let removed = tokio::task::spawn_blocking(move || {
                remove_plugin_data_subdir(&root_clone, &dir_name)
            })
            .await
            .map_err(|_| "settings_storage_cleanup_failed")?;
            CleanupResult {
                reclaimed_bytes: removed.unwrap_or(0),
                removed_items: u64::from(removed.is_some()),
                skipped_items: u64::from(removed.is_none()),
            }
        }
        CleanupAction::ApplyStorageLifecycle {
            policy,
            dry_run,
            max_sessions,
        } => {
            let effective = match policy {
                Some(p) => {
                    p.validate().map_err(|_| "settings_storage_input_invalid")?;
                    p
                }
                None => {
                    store
                        .runtime_policy()
                        .await
                        .map_err(|_| "settings_storage_cleanup_failed")?
                        .policy
                        .storage_lifecycle
                }
            };
            let writer = log
                .data_writer()
                .map_err(|_| "settings_storage_cleanup_failed")?;
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
                .unwrap_or(0);
            let before_disk_bytes = if dry_run {
                0
            } else {
                let path = root_path.clone();
                tokio::task::spawn_blocking(move || {
                    let db = maka_event_log::root::ROOT_DATABASE;
                    regular_file_bytes(&path.join(db))
                        .saturating_add(regular_file_bytes(&path.join(format!("{db}-wal"))))
                        .saturating_add(regular_file_bytes(&path.join(format!("{db}-shm"))))
                })
                .await
                .map_err(|_| "settings_storage_cleanup_failed")?
            };
            let sweep = maka_agent_state::cold_archive::apply_storage_lifecycle(
                &writer,
                effective,
                now_ms,
                dry_run,
                max_sessions,
            )
            .await
            .map_err(|_| "settings_storage_cleanup_failed")?;
            if dry_run {
                let preview = CleanupResult {
                    reclaimed_bytes: sweep.estimated_reclaimable_bytes,
                    removed_items: sweep
                        .eligible_to_freeze
                        .saturating_add(sweep.eligible_to_prune),
                    skipped_items: sweep.skipped_busy.saturating_add(sweep.deferred_recall),
                };
                return serde_json::to_value(preview)
                    .map_err(|_| "settings_storage_encode_failed".into());
            } else {
                let reclaimed_bytes = if sweep.frozen_sessions > 0 || sweep.pruned_sessions > 0 {
                    let compact = log
                        .compact_storage()
                        .await
                        .map_err(|_| "settings_storage_cleanup_failed")?;
                    before_disk_bytes.saturating_sub(compact.bytes_after)
                } else {
                    0
                };
                CleanupResult {
                    reclaimed_bytes,
                    removed_items: sweep.frozen_sessions.saturating_add(sweep.pruned_sessions),
                    skipped_items: sweep.skipped_busy.saturating_add(sweep.deferred_recall),
                }
            }
        }
    };

    invalidate_root_cache(owner.root_id(), &root_path).await;
    serde_json::to_value(result).map_err(|_| "settings_storage_encode_failed".into())
}

struct FilesystemScan {
    config_bytes: u64,
    client_state_bytes: u64,
    updates_cache_bytes: u64,
    updates_cache_files: u64,
    host_logs_bytes: u64,
    host_logs_files: u64,
    worktrees_total_bytes: u64,
    worktrees_reclaimable_bytes: u64,
    worktree_count: u64,
    worktree_orphan_count: u64,
    plugin_data_dirs: BTreeMap<String, u64>,
}

async fn collect_pinned_worktrees(log: &RootStore, root_path: &Path) -> HashSet<String> {
    let wt_root = root_path.join("subagent-worktrees");
    let dir_names = tokio::task::spawn_blocking(move || {
        let mut names = Vec::new();
        if let Ok(entries) = fs::read_dir(&wt_root) {
            for entry in entries.flatten() {
                if entry
                    .path()
                    .symlink_metadata()
                    .is_ok_and(|meta| meta.file_type().is_dir())
                {
                    names.push(entry.file_name().to_string_lossy().into_owned());
                }
            }
        }
        names
    })
    .await
    .unwrap_or_default();
    dir_names
        .into_iter()
        .filter(|id| WorktreeId::parse(id).is_some() && log.is_worktree_pinned(id))
        .collect()
}

struct RawWorktreeDirScan {
    id: String,
    bytes: u64,
    retired: bool,
    branch: Option<String>,
    git_state: WorktreeGitState,
    locked: bool,
}

struct RawFilesystemScan {
    config_bytes: u64,
    client_state_bytes: u64,
    updates_cache_bytes: u64,
    updates_cache_files: u64,
    host_logs_bytes: u64,
    host_logs_files: u64,
    worktree_dirs: Vec<RawWorktreeDirScan>,
    plugin_data_dirs: BTreeMap<String, u64>,
}

fn scan_worktree_dirs_parallel(
    wt_root: &Path,
    include_branch_and_lock: bool,
    run_git_for_all: bool,
) -> Vec<RawWorktreeDirScan> {
    let mut dirs: Vec<(String, PathBuf)> = Vec::new();
    if let Ok(entries) = fs::read_dir(wt_root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if let Ok(meta) = fs::symlink_metadata(&path)
                && meta.file_type().is_dir()
            {
                let id = entry.file_name().to_string_lossy().into_owned();
                dirs.push((id, path));
            }
        }
    }
    if dirs.is_empty() {
        return Vec::new();
    }

    let scan_one = |(id, path): (String, PathBuf)| -> RawWorktreeDirScan {
        let bytes = directory_bytes(&path);
        let retired = path.join("retired").is_file();
        let checkout_dir = path.join("worktree");
        let (branch, git_state, locked) = if include_branch_and_lock {
            inspect_git_worktree_state(&checkout_dir)
        } else if run_git_for_all {
            (None, inspect_worktree_dirtiness(&checkout_dir), false)
        } else {
            // Defer git invocation for overview until we know which directories are Orphan/Retired.
            (None, WorktreeGitState::Unknown, false)
        };
        RawWorktreeDirScan {
            id,
            bytes,
            retired,
            branch,
            git_state,
            locked,
        }
    };

    if dirs.len() <= 2 {
        return dirs.into_iter().map(scan_one).collect();
    }

    let worker_count = dirs.len().min(WORKTREE_SCAN_MAX_THREADS);
    let queue = Mutex::new(dirs.into_iter());
    let results = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            let queue = &queue;
            let results = &results;
            scope.spawn(move || {
                loop {
                    let next = {
                        let Ok(mut guard) = queue.lock() else {
                            break;
                        };
                        guard.next()
                    };
                    let Some(item) = next else {
                        break;
                    };
                    let scanned = scan_one(item);
                    if let Ok(mut out) = results.lock() {
                        out.push(scanned);
                    }
                }
            });
        }
    });
    results.into_inner().unwrap_or_default()
}

fn scan_filesystem_raw(
    root_path: &Path,
    owner: &maka_event_log::root::RootOwner,
) -> RawFilesystemScan {
    let config_bytes = [
        "configuration-rust.sqlite",
        "configuration-rust.sqlite-wal",
        "configuration-rust.sqlite-shm",
        "configuration-rust.sqlite-journal",
    ]
    .iter()
    .map(|name| regular_file_bytes(&root_path.join(name)))
    .sum();

    let client_state_bytes = directory_bytes(&root_path.join("clients"));

    let updates_dir = std::env::temp_dir().join("maka-updates");
    let (updates_cache_bytes, updates_cache_files) = scan_updates_cache(&updates_dir);
    let (host_logs_bytes, host_logs_files) = scan_host_logs(owner);

    let wt_root = root_path.join("subagent-worktrees");
    let worktree_dirs = scan_worktree_dirs_parallel(&wt_root, false, false);

    let mut plugin_data_dirs = BTreeMap::new();
    let plugin_data_root = root_path.join("plugin-data");
    if let Ok(entries) = fs::read_dir(&plugin_data_root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if let Ok(meta) = fs::symlink_metadata(&path)
                && meta.file_type().is_dir()
            {
                let name = entry.file_name().to_string_lossy().into_owned();
                plugin_data_dirs.insert(name, directory_bytes(&path));
            }
        }
    }

    RawFilesystemScan {
        config_bytes,
        client_state_bytes,
        updates_cache_bytes,
        updates_cache_files,
        host_logs_bytes,
        host_logs_files,
        worktree_dirs,
        plugin_data_dirs,
    }
}

fn finalize_filesystem_scan(
    root_path: &Path,
    raw: RawFilesystemScan,
    usage: &WorktreeUsageReport,
    pinned_worktrees: &HashSet<String>,
) -> FilesystemScan {
    let alloc_by_id = map_allocations_by_dir_id(&usage.allocations);
    let wt_root = root_path.join("subagent-worktrees");
    let mut worktrees_total_bytes = 0u64;
    let mut worktrees_reclaimable_bytes = 0u64;
    let mut worktree_count = 0u64;
    let mut worktree_orphan_count = 0u64;
    let mut orphan_candidates: Vec<(PathBuf, u64)> = Vec::new();

    for entry in raw.worktree_dirs {
        let status = classify_worktree(
            &alloc_by_id,
            usage,
            &entry.id,
            entry.retired,
            pinned_worktrees.contains(&entry.id),
        );
        let canonical_id = WorktreeId::parse(&entry.id).is_some();
        worktrees_total_bytes = worktrees_total_bytes.saturating_add(entry.bytes);
        worktree_count = worktree_count.saturating_add(1);
        if canonical_id && matches!(status, WorktreeStatus::Orphan | WorktreeStatus::Retired) {
            worktree_orphan_count = worktree_orphan_count.saturating_add(1);
            orphan_candidates.push((wt_root.join(&entry.id).join("worktree"), entry.bytes));
        }
    }

    // Only run git dirtiness probes on actual Orphan/Retired candidates, skipping active Working/Idle checkouts.
    if !orphan_candidates.is_empty() {
        let worker_count = orphan_candidates.len().min(WORKTREE_SCAN_MAX_THREADS);
        if worker_count <= 1 {
            for (checkout, bytes) in orphan_candidates {
                if inspect_worktree_dirtiness(&checkout) == WorktreeGitState::Clean {
                    worktrees_reclaimable_bytes = worktrees_reclaimable_bytes.saturating_add(bytes);
                }
            }
        } else {
            let queue = Mutex::new(orphan_candidates.into_iter());
            let clean_sum = std::sync::atomic::AtomicU64::new(0);
            std::thread::scope(|scope| {
                for _ in 0..worker_count {
                    let queue = &queue;
                    let clean_sum = &clean_sum;
                    scope.spawn(move || {
                        loop {
                            let next = {
                                let Ok(mut guard) = queue.lock() else {
                                    break;
                                };
                                guard.next()
                            };
                            let Some((checkout, bytes)) = next else {
                                break;
                            };
                            if inspect_worktree_dirtiness(&checkout) == WorktreeGitState::Clean {
                                clean_sum.fetch_add(bytes, std::sync::atomic::Ordering::Relaxed);
                            }
                        }
                    });
                }
            });
            worktrees_reclaimable_bytes = clean_sum.load(std::sync::atomic::Ordering::Relaxed);
        }
    }

    FilesystemScan {
        config_bytes: raw.config_bytes,
        client_state_bytes: raw.client_state_bytes,
        updates_cache_bytes: raw.updates_cache_bytes,
        updates_cache_files: raw.updates_cache_files,
        host_logs_bytes: raw.host_logs_bytes,
        host_logs_files: raw.host_logs_files,
        worktrees_total_bytes,
        worktrees_reclaimable_bytes,
        worktree_count,
        worktree_orphan_count,
        plugin_data_dirs: raw.plugin_data_dirs,
    }
}

#[allow(clippy::too_many_arguments)]
fn assemble_overview(
    root_path: &Path,
    db: &QuickDatabaseStorageStats,
    dbstat_available: bool,
    dbstat_pending: bool,
    table_bytes: &BTreeMap<String, u64>,
    ckpt: &maka_event_log::root_store::CheckpointStorageOverview,
    agent: &AgentStorageSummary,
    fs_scan: &FilesystemScan,
) -> StorageOverview {
    let runtime_total_bytes = db
        .db_bytes
        .saturating_add(db.wal_bytes)
        .saturating_add(db.shm_bytes);

    let mut search_index_bytes = 0u64;
    let mut memory_bytes = 0u64;
    let mut plugin_table_bytes = 0u64;
    let mut checkpoint_table_bytes = 0u64;
    let mut conversation_table_bytes = 0u64;
    let mut system_table_bytes = 0u64;

    for (name, bytes) in table_bytes {
        if is_contents_storage_object(name) {
            continue;
        }
        if is_search_index_table(name) {
            search_index_bytes = search_index_bytes.saturating_add(*bytes);
        } else if is_memory_table(name) {
            memory_bytes = memory_bytes.saturating_add(*bytes);
        } else if is_plugin_table(name) {
            plugin_table_bytes = plugin_table_bytes.saturating_add(*bytes);
        } else if is_checkpoint_table(name) {
            checkpoint_table_bytes = checkpoint_table_bytes.saturating_add(*bytes);
        } else if is_conversation_table(name) {
            conversation_table_bytes = conversation_table_bytes.saturating_add(*bytes);
        } else {
            system_table_bytes = system_table_bytes.saturating_add(*bytes);
        }
    }

    let packages_content_bytes = db.installed_packages_unique_content_bytes;
    let plugin_kv_bytes: u64 = db.plugin_data_by_package.iter().map(|p| p.bytes).sum();

    let (plugins, orphan_plugin_dir_bytes) = build_plugin_items(db, &fs_scan.plugin_data_dirs);
    let plugin_dirs_total: u64 = fs_scan.plugin_data_dirs.values().sum();

    let conversations_bytes = agent
        .total_session_unique_bytes
        .saturating_add(conversation_table_bytes);
    let worktrees_bytes = fs_scan.worktrees_total_bytes;
    let checkpoints_bytes = ckpt.total_bytes.saturating_add(checkpoint_table_bytes);
    let search_memory_bytes = search_index_bytes.saturating_add(memory_bytes);
    let plugins_bytes = packages_content_bytes
        .saturating_add(if dbstat_available && !dbstat_pending {
            plugin_table_bytes
        } else {
            plugin_kv_bytes
        })
        .saturating_add(plugin_dirs_total);

    // Physical total is ALWAYS the exact measured sum of on-disk files, never inflated
    // by overlapping logical attributions or SQLite page-overhead rounding.
    let total_bytes = runtime_total_bytes
        .saturating_add(fs_scan.config_bytes)
        .saturating_add(fs_scan.client_state_bytes)
        .saturating_add(fs_scan.updates_cache_bytes)
        .saturating_add(fs_scan.host_logs_bytes)
        .saturating_add(worktrees_bytes)
        .saturating_add(ckpt.total_bytes)
        .saturating_add(plugin_dirs_total);

    let non_system_sum = conversations_bytes
        .saturating_add(worktrees_bytes)
        .saturating_add(checkpoints_bytes)
        .saturating_add(search_memory_bytes)
        .saturating_add(plugins_bytes);
    let _ = system_table_bytes;
    let system_bytes = total_bytes.saturating_sub(non_system_sum);
    let final_total_bytes = total_bytes;

    let archived_sessions_count = agent.sessions.iter().filter(|s| s.archived).count() as u64;
    let archived_reclaimable: u64 = agent
        .sessions
        .iter()
        .filter(|s| s.archived && !s.working)
        .map(|s| s.reclaimable_bytes)
        .sum();

    let db_reclaimable_bytes = db.freelist_bytes.saturating_add(db.wal_bytes);
    let system_reclaimable_bytes = db_reclaimable_bytes
        .saturating_add(fs_scan.updates_cache_bytes)
        .saturating_add(fs_scan.host_logs_bytes);
    let database_core_bytes = system_bytes
        .saturating_sub(system_reclaimable_bytes)
        .saturating_sub(fs_scan.config_bytes)
        .saturating_sub(fs_scan.client_state_bytes);

    let reclaimable_safe_bytes = db_reclaimable_bytes
        .saturating_add(fs_scan.updates_cache_bytes)
        .saturating_add(fs_scan.host_logs_bytes)
        .saturating_add(ckpt.orphan_bytes)
        .saturating_add(fs_scan.worktrees_reclaimable_bytes)
        .saturating_add(orphan_plugin_dir_bytes);

    let categories = vec![
        CategorySummary {
            id: CategoryId::Conversations,
            bytes: conversations_bytes,
            reclaimable_bytes: archived_reclaimable,
            item_count: agent.sessions.len() as u64,
            secondary_count: archived_sessions_count,
            warning: false,
        },
        CategorySummary {
            id: CategoryId::Worktrees,
            bytes: worktrees_bytes,
            reclaimable_bytes: fs_scan.worktrees_reclaimable_bytes,
            item_count: fs_scan.worktree_count,
            secondary_count: fs_scan.worktree_orphan_count,
            warning: fs_scan.worktree_orphan_count > 0 || worktrees_bytes >= WORKTREE_WARNING_BYTES,
        },
        CategorySummary {
            id: CategoryId::Checkpoints,
            bytes: checkpoints_bytes,
            reclaimable_bytes: ckpt.orphan_bytes,
            item_count: ckpt.sessions.len() as u64,
            secondary_count: ckpt.orphan_session_count,
            warning: ckpt.orphan_bytes >= 64 * 1024 * 1024,
        },
        CategorySummary {
            id: CategoryId::SearchMemory,
            bytes: search_memory_bytes,
            reclaimable_bytes: 0,
            item_count: agent.memory_entry_count,
            secondary_count: 0,
            warning: false,
        },
        CategorySummary {
            id: CategoryId::Plugins,
            bytes: plugins_bytes,
            reclaimable_bytes: orphan_plugin_dir_bytes,
            item_count: plugins.len() as u64,
            secondary_count: plugins.iter().filter(|p| p.orphaned).count() as u64,
            warning: orphan_plugin_dir_bytes > 0,
        },
        CategorySummary {
            id: CategoryId::System,
            bytes: system_bytes,
            reclaimable_bytes: system_reclaimable_bytes,
            item_count: fs_scan.updates_cache_files,
            secondary_count: db.pending_content_releases,
            warning: false,
        },
    ];

    StorageOverview {
        state_root_path: root_path.display().to_string(),
        total_bytes: final_total_bytes,
        reclaimable_safe_bytes,
        categories,
        details: OverviewDetails {
            artifact_bytes: agent.artifact_unique_bytes,
            imported_snapshot_bytes: agent.imported_snapshot_unique_bytes,
            shared_content_bytes: agent.shared_content_bytes,
            search_index_bytes,
            memory_bytes,
            memory_entry_count: agent.memory_entry_count,
            database_bytes: runtime_total_bytes,
            database_core_bytes,
            database_wal_bytes: db.wal_bytes,
            database_freelist_bytes: db.freelist_bytes,
            pending_content_releases: db.pending_content_releases,
            dbstat_available,
            dbstat_pending,
            config_bytes: fs_scan.config_bytes,
            client_state_bytes: fs_scan.client_state_bytes,
            updates_cache_bytes: fs_scan.updates_cache_bytes,
            updates_cache_files: fs_scan.updates_cache_files,
            host_logs_bytes: fs_scan.host_logs_bytes,
            host_logs_files: fs_scan.host_logs_files,
            checkpoint_orphan_bytes: ckpt.orphan_bytes,
            checkpoint_orphan_objects: ckpt.orphan_object_count,
            checkpoint_orphan_sessions: ckpt.orphan_session_count,
            checkpoint_active_operations: ckpt.active_operation_count,
            worktree_orphan_count: fs_scan.worktree_orphan_count,
            plugins,
        },
    }
}

fn build_plugin_items(
    db: &QuickDatabaseStorageStats,
    plugin_data_dirs: &BTreeMap<String, u64>,
) -> (Vec<PluginStorageItem>, u64) {
    let mut by_package: BTreeMap<String, PluginStorageItem> = BTreeMap::new();
    let mut known_dir_hashes: HashMap<String, String> = HashMap::new();

    for pkg in &db.installed_packages {
        let hash = plugin_dir_hash(&pkg.package_id, &PluginScope::Profile);
        known_dir_hashes.insert(hash, pkg.package_id.clone());
        by_package.insert(
            pkg.package_id.clone(),
            PluginStorageItem {
                package_id: pkg.package_id.clone(),
                installed: true,
                active: pkg.active,
                versions: pkg.versions,
                package_bytes: pkg.content_bytes,
                kv_bytes: 0,
                dir_bytes: 0,
                total_bytes: pkg.content_bytes,
                orphaned: false,
                dir_name: None,
            },
        );
    }

    for kv in &db.plugin_data_by_package {
        let hash = plugin_dir_hash(&kv.package_id, &PluginScope::Profile);
        known_dir_hashes
            .entry(hash)
            .or_insert_with(|| kv.package_id.clone());
        let entry = by_package
            .entry(kv.package_id.clone())
            .or_insert_with(|| PluginStorageItem {
                package_id: kv.package_id.clone(),
                installed: false,
                active: false,
                versions: 0,
                package_bytes: 0,
                kv_bytes: 0,
                dir_bytes: 0,
                total_bytes: 0,
                orphaned: false,
                dir_name: None,
            });
        entry.kv_bytes = entry.kv_bytes.saturating_add(kv.bytes);
    }

    let mut orphan_dir_bytes = 0u64;
    for (dir_name, dir_bytes) in plugin_data_dirs {
        if let Some(pkg_id) = known_dir_hashes.get(dir_name) {
            if let Some(item) = by_package.get_mut(pkg_id) {
                item.dir_bytes = item.dir_bytes.saturating_add(*dir_bytes);
                item.dir_name = Some(dir_name.clone());
                if !item.installed && item.kv_bytes == 0 {
                    item.orphaned = true;
                    orphan_dir_bytes = orphan_dir_bytes.saturating_add(*dir_bytes);
                }
            }
        } else {
            orphan_dir_bytes = orphan_dir_bytes.saturating_add(*dir_bytes);
            by_package.insert(
                format!("orphan:{dir_name}"),
                PluginStorageItem {
                    package_id: dir_name.clone(),
                    installed: false,
                    active: false,
                    versions: 0,
                    package_bytes: 0,
                    kv_bytes: 0,
                    dir_bytes: *dir_bytes,
                    total_bytes: *dir_bytes,
                    orphaned: true,
                    dir_name: Some(dir_name.clone()),
                },
            );
        }
    }

    let mut list: Vec<PluginStorageItem> = by_package
        .into_values()
        .map(|mut item| {
            item.total_bytes = item
                .package_bytes
                .saturating_add(item.kv_bytes)
                .saturating_add(item.dir_bytes);
            item
        })
        .collect();
    list.sort_by(|a, b| {
        b.orphaned
            .cmp(&a.orphaned)
            .then_with(|| b.total_bytes.cmp(&a.total_bytes))
            .then_with(|| a.package_id.cmp(&b.package_id))
    });
    (list, orphan_dir_bytes)
}

async fn find_orphan_plugin_dirs(
    root_path: &Path,
    db: &QuickDatabaseStorageStats,
) -> Result<HashSet<String>, String> {
    let root_clone = root_path.to_owned();
    let dirs = tokio::task::spawn_blocking(move || {
        let mut map = BTreeMap::new();
        if let Ok(entries) = fs::read_dir(root_clone.join("plugin-data")) {
            for entry in entries.flatten() {
                if let Ok(meta) = fs::symlink_metadata(entry.path())
                    && meta.file_type().is_dir()
                {
                    map.insert(
                        entry.file_name().to_string_lossy().into_owned(),
                        directory_bytes(&entry.path()),
                    );
                }
            }
        }
        map
    })
    .await
    .map_err(|_| "settings_storage_cleanup_failed")?;

    let (items, _) = build_plugin_items(db, &dirs);
    Ok(items
        .into_iter()
        .filter(|item| item.orphaned)
        .filter_map(|item| item.dir_name)
        .collect())
}

fn plugin_dir_hash(package_id: &str, scope: &PluginScope) -> String {
    let identity =
        serde_json::to_vec(&(package_id, scope)).expect("plugin namespace serialization");
    hex::encode(Sha256::digest(identity))
}

fn map_allocations_by_dir_id(
    allocations: &[WorktreeAllocationRecord],
) -> HashMap<String, (&WorktreeAllocationRecord, StoredWorktreeAllocation)> {
    let mut map = HashMap::new();
    for rec in allocations {
        let Ok(parsed) =
            serde_json::from_value::<StoredWorktreeAllocation>(rec.allocation_json.clone())
        else {
            continue;
        };
        if let Some(dir_id) = parsed
            .binding
            .directory()
            .parent()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
        {
            map.insert(dir_id, (rec, parsed));
        }
    }
    map
}

/// Classify a worktree directory across ALL live session users (including derived sessions
/// that reused another session's workspace binding) and active per-worktree custody pins.
fn classify_worktree(
    alloc_by_id: &HashMap<String, (&WorktreeAllocationRecord, StoredWorktreeAllocation)>,
    usage: &WorktreeUsageReport,
    id: &str,
    retired: bool,
    pinned: bool,
) -> WorktreeStatus {
    if pinned {
        return WorktreeStatus::Working;
    }
    let live_users = usage.dir_live_sessions.get(id);
    if live_users.is_some_and(|users| users.iter().any(|user| user.working)) {
        return WorktreeStatus::Working;
    }
    if let Some((rec, _)) = alloc_by_id.get(id)
        && rec.session_working
    {
        return WorktreeStatus::Working;
    }

    if live_users.is_some_and(|users| !users.is_empty())
        || alloc_by_id
            .get(id)
            .is_some_and(|(rec, _)| rec.session_exists)
    {
        return WorktreeStatus::Idle;
    }
    if retired {
        return WorktreeStatus::Retired;
    }
    WorktreeStatus::Orphan
}

fn inspect_worktrees(
    root_path: &Path,
    usage: &WorktreeUsageReport,
    pinned_worktrees: &HashSet<String>,
) -> WorktreesPage {
    let wt_root = root_path.join("subagent-worktrees");
    let alloc_by_id = map_allocations_by_dir_id(&usage.allocations);
    let mut items = Vec::new();
    let mut total_bytes = 0u64;
    let mut clean_reclaimable_bytes = 0u64;

    for scanned in scan_worktree_dirs_parallel(&wt_root, true, true) {
        let RawWorktreeDirScan {
            id,
            bytes,
            retired,
            branch,
            git_state,
            locked,
        } = scanned;
        let status = classify_worktree(
            &alloc_by_id,
            usage,
            &id,
            retired,
            pinned_worktrees.contains(&id),
        );
        let dirty = git_state == WorktreeGitState::Dirty;

        let active_user = usage
            .dir_live_sessions
            .get(&id)
            .and_then(|users| users.iter().find(|u| u.working).or_else(|| users.first()));
        let (session_id, session_title, source_path) = match (alloc_by_id.get(&id), active_user) {
            (Some((rec, parsed)), Some(user)) => (
                Some(user.session_id.clone()),
                if user.title.is_empty() {
                    rec.session_title.clone()
                } else {
                    Some(user.title.clone())
                },
                Some(parsed.path.clone()),
            ),
            (Some((rec, parsed)), None) => (
                Some(parsed.session.clone()),
                rec.session_title.clone(),
                Some(parsed.path.clone()),
            ),
            (None, Some(user)) => (
                Some(user.session_id.clone()),
                Some(user.title.clone()),
                None,
            ),
            (None, None) => (None, None, None),
        };
        // Only canonical-ID Orphan/Retired worktrees with ZERO live bound sessions are removable.
        // Non-canonical directories are still displayed for visibility but never auto-deleted.
        let removable = WorktreeId::parse(&id).is_some()
            && matches!(status, WorktreeStatus::Orphan | WorktreeStatus::Retired);
        total_bytes = total_bytes.saturating_add(bytes);
        // Safe reclaim only counts removable Orphan/Retired checkouts proven Clean.
        if removable && git_state == WorktreeGitState::Clean {
            clean_reclaimable_bytes = clean_reclaimable_bytes.saturating_add(bytes);
        }
        items.push(WorktreeItem {
            id,
            session_id,
            session_title,
            source_path,
            branch,
            bytes,
            status,
            git_state,
            dirty,
            locked,
            removable,
        });
    }

    items.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.id.cmp(&b.id)));

    WorktreesPage {
        total_bytes,
        clean_reclaimable_bytes,
        items,
    }
}

fn git_command(worktree_dir: &Path) -> std::process::Command {
    let mut command = std::process::Command::new("git");
    command.arg("-C").arg(worktree_dir);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    command
}

/// Explicitly inspect worktree dirtiness including untracked, gitignored, and submodule files,
/// overriding user configs that suppress status reporting, and verifying the Git index carries no
/// `skip-worktree` or `assume-unchanged` flags that could hide uncommitted edits.
/// Git failures or index flags that suppress change detection fail closed as `Unknown`, never `Clean`.
fn inspect_worktree_dirtiness(worktree_dir: &Path) -> WorktreeGitState {
    match fs::symlink_metadata(worktree_dir) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return WorktreeGitState::Clean,
        Ok(meta) if meta.file_type().is_dir() => {}
        _ => return WorktreeGitState::Unknown,
    }
    let Ok(output) = git_command(worktree_dir)
        .args([
            "-c",
            "status.showUntrackedFiles=all",
            "-c",
            "diff.ignoreSubmodules=none",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.untrackedCache=false",
            "status",
            "--porcelain=v1",
            "--untracked-files=all",
            "--ignored",
            "--ignore-submodules=none",
        ])
        .output()
    else {
        return WorktreeGitState::Unknown;
    };
    if !output.status.success() {
        return WorktreeGitState::Unknown;
    }
    if !output.stdout.is_empty() {
        return WorktreeGitState::Dirty;
    }

    // Read-only index check: `git status` can return empty output even when uncommitted
    // local files exist if `skip-worktree` ('S') / `assume-unchanged` (lowercase tag) is set
    // or if a gitlink submodule (mode `160000`) holds gitignored local files.
    // Fail closed as Unknown without modifying the user's index.
    let Ok(index_output) = git_command(worktree_dir)
        .args(["ls-files", "-v", "-s", "-z"])
        .output()
    else {
        return WorktreeGitState::Unknown;
    };
    if !index_output.status.success() {
        return WorktreeGitState::Unknown;
    }
    let has_unsafe_index_entry = index_output
        .stdout
        .split(|&b| b == 0)
        .filter(|entry| !entry.is_empty())
        .any(|entry| {
            let Some(tab_pos) = entry.iter().position(|&b| b == b'\t') else {
                return true;
            };
            let mut fields = entry[..tab_pos].split(|&b| b == b' ');
            let tag = fields.next();
            let mode = fields.next();
            tag != Some(b"H".as_slice()) || mode.is_none() || mode == Some(b"160000".as_slice())
        });
    if has_unsafe_index_entry {
        WorktreeGitState::Unknown
    } else {
        WorktreeGitState::Clean
    }
}

fn inspect_git_worktree_state(worktree_dir: &Path) -> (Option<String>, WorktreeGitState, bool) {
    let git_state = inspect_worktree_dirtiness(worktree_dir);
    if !fs::symlink_metadata(worktree_dir).is_ok_and(|meta| meta.file_type().is_dir()) {
        return (None, git_state, false);
    }
    let branch = git_command(worktree_dir)
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .filter(|s| !s.is_empty());

    let git_dir_path = git_command(worktree_dir)
        .args(["rev-parse", "--git-dir"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let locked = git_dir_path
        .as_deref()
        .is_some_and(|dir| dir.join("locked").exists());

    (branch, git_state, locked)
}

async fn remove_worktrees(
    log: &RootStore,
    root_path: &Path,
    ids: &[String],
    allow_dirty_ids: &[String],
) -> Result<CleanupResult, String> {
    let mut skipped_items = 0u64;
    let mut requested_set = BTreeSet::new();
    for raw in ids {
        if let Some(id) = WorktreeId::parse(raw) {
            requested_set.insert(id);
        } else {
            skipped_items = skipped_items.saturating_add(1);
        }
    }
    let allow_dirty_set: HashSet<WorktreeId> = allow_dirty_ids
        .iter()
        .filter_map(|raw| WorktreeId::parse(raw))
        .collect();
    if requested_set.is_empty() {
        return Ok(CleanupResult {
            reclaimed_bytes: 0,
            removed_items: 0,
            skipped_items,
        });
    }

    let writer = log
        .data_writer()
        .map_err(|_| "settings_storage_cleanup_failed")?;
    let namespace = Namespace::new(AGENT_WORKTREE_NAMESPACE_PACKAGE, PluginScope::Profile)
        .map_err(|_| "settings_storage_cleanup_failed")?;

    let mut reclaimed_bytes = 0u64;
    let mut removed_items = 0u64;
    let requested: Vec<WorktreeId> = requested_set.into_iter().collect();

    for chunk in requested.chunks(WORKTREE_CLEANUP_BATCH_SIZE) {
        // 1. Acquire non-blocking exclusive custody for all candidates in this batch BEFORE
        //    reading live users so any concurrent creation or reuse is fenced out.
        let mut pinned_batch = Vec::with_capacity(chunk.len());
        for id in chunk {
            match log
                .try_pin_worktree_exclusive(id.as_str())
                .map_err(|_| "settings_storage_cleanup_failed")?
            {
                Some(pin) => pinned_batch.push((id.clone(), pin)),
                None => skipped_items = skipped_items.saturating_add(1),
            }
        }
        if pinned_batch.is_empty() {
            continue;
        }

        // 2. Perform ONE authoritative live-user & allocation query for the entire pinned batch.
        let fresh_usage = maka_agent_state::storage::inspect_worktree_usage(&writer)
            .await
            .map_err(|_| "settings_storage_cleanup_failed")?;

        let root_clone = root_path.to_owned();
        let batch_ids: Vec<WorktreeId> = pinned_batch.iter().map(|(id, _)| id.clone()).collect();
        let batch_allow_dirty = allow_dirty_set.clone();
        let (batch_freed, batch_removed_untracked, batch_skipped, kv_to_delete) =
            tokio::task::spawn_blocking(move || {
                let wt_root = root_clone.join("subagent-worktrees");
                let alloc_by_id = map_allocations_by_dir_id(&fresh_usage.allocations);
                let mut freed = 0u64;
                let mut removed_untracked = 0u64;
                let mut skipped = 0u64;
                let mut kv_deletes: Vec<(WorktreeId, String)> = Vec::new();

                for id in batch_ids {
                    let alloc_dir = wt_root.join(id.as_str());
                    let Ok(meta) = fs::symlink_metadata(&alloc_dir) else {
                        continue;
                    };
                    if !meta.file_type().is_dir() {
                        continue;
                    }
                    let retired = alloc_dir.join("retired").is_file();
                    let status =
                        classify_worktree(&alloc_by_id, &fresh_usage, id.as_str(), retired, false);
                    if !matches!(status, WorktreeStatus::Orphan | WorktreeStatus::Retired) {
                        skipped = skipped.saturating_add(1);
                        continue;
                    }
                    let checkout_dir = alloc_dir.join("worktree");
                    let git_state = inspect_worktree_dirtiness(&checkout_dir);
                    if git_state != WorktreeGitState::Clean && !batch_allow_dirty.contains(&id) {
                        skipped = skipped.saturating_add(1);
                        continue;
                    }

                    let before = directory_bytes(&alloc_dir);
                    if let Some((rec, parsed)) = alloc_by_id.get(id.as_str()) {
                        // Retire via Worktrees::remove first so the engine verifies owner binding
                        // and keeps the retired tombstone on disk until the KV record is deleted.
                        let engine_ok = Worktrees::open(&wt_root)
                            .and_then(|engine| engine.remove(&parsed.binding))
                            .is_ok();
                        if engine_ok || (!checkout_dir.exists() && retired) {
                            let after = directory_bytes(&alloc_dir);
                            freed = freed.saturating_add(before.saturating_sub(after));
                            kv_deletes.push((id, rec.plugin_data_key.clone()));
                        } else {
                            skipped = skipped.saturating_add(1);
                        }
                    } else {
                        // Without a verified allocation binding, NEVER touch paths outside the
                        // selected allocation directory (e.g. external git admin metadata).
                        if fs::remove_dir_all(&alloc_dir).is_ok() {
                            freed = freed.saturating_add(before);
                            removed_untracked = removed_untracked.saturating_add(1);
                        } else {
                            skipped = skipped.saturating_add(1);
                        }
                    }
                }
                (freed, removed_untracked, skipped, kv_deletes)
            })
            .await
            .map_err(|_| "settings_storage_cleanup_failed")?;

        reclaimed_bytes = reclaimed_bytes.saturating_add(batch_freed);
        removed_items = removed_items.saturating_add(batch_removed_untracked);
        skipped_items = skipped_items.saturating_add(batch_skipped);

        // 3. Durably delete KV bindings BEFORE removing orphan tombstone directories,
        //    all while still holding pinned_batch exclusive custody.
        let mut tombstones_to_remove = Vec::with_capacity(kv_to_delete.len());
        for (id, key) in kv_to_delete {
            let record = log
                .plugin_data(&namespace, &key)
                .await
                .map_err(|_| "settings_storage_cleanup_failed")?;
            if let Some(record) = record {
                log.plugin_data_batch(
                    &namespace,
                    vec![Mutation {
                        key,
                        expected_revision: Some(record.revision),
                        data: Data::Deleted,
                    }],
                )
                .await
                .map_err(|_| "settings_storage_cleanup_failed")?;
            }
            tombstones_to_remove.push(id);
            removed_items = removed_items.saturating_add(1);
        }

        if !tombstones_to_remove.is_empty() {
            let root_cleanup = root_path.to_owned();
            let extra = tokio::task::spawn_blocking(move || {
                let mut total = 0u64;
                for id in tombstones_to_remove {
                    let alloc_dir = root_cleanup.join("subagent-worktrees").join(id.as_str());
                    let len = directory_bytes(&alloc_dir);
                    if fs::remove_dir_all(&alloc_dir).is_ok() {
                        total = total.saturating_add(len);
                    }
                }
                total
            })
            .await
            .map_err(|_| "settings_storage_cleanup_failed")?;
            reclaimed_bytes = reclaimed_bytes.saturating_add(extra);
        }

        drop(pinned_batch);
    }

    Ok(CleanupResult {
        reclaimed_bytes,
        removed_items,
        skipped_items,
    })
}

/// Only completed update archives are eligible for accounting and cleanup.
/// Hidden files and `.part` files (such as `.maka-update-<uuid>.part` held by
/// active downloads in `maka-updater`) are strictly excluded so stalled downloads
/// are never disrupted.
fn is_reclaimable_update_file(path: &Path) -> Option<u64> {
    let name = path.file_name()?.to_str()?;
    if name.starts_with('.') || name.ends_with(".part") {
        return None;
    }
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() {
        return None;
    }
    Some(meta.len())
}

fn scan_updates_cache(dir: &Path) -> (u64, u64) {
    let mut bytes = 0u64;
    let mut files = 0u64;
    let Ok(entries) = fs::read_dir(dir) else {
        return (0, 0);
    };
    for entry in entries.flatten() {
        if let Some(len) = is_reclaimable_update_file(&entry.path()) {
            bytes = bytes.saturating_add(len);
            files = files.saturating_add(1);
        }
    }
    (bytes, files)
}

fn clean_updates_cache() -> (u64, u64) {
    let dir = std::env::temp_dir().join("maka-updates");
    let mut bytes = 0u64;
    let mut removed = 0u64;
    let Ok(entries) = fs::read_dir(&dir) else {
        return (0, 0);
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if let Some(len) = is_reclaimable_update_file(&path)
            && fs::remove_file(&path).is_ok()
        {
            bytes = bytes.saturating_add(len);
            removed = removed.saturating_add(1);
        }
    }
    (bytes, removed)
}

fn is_root_id_dir_name(name: &str) -> bool {
    name.len() == 64
        && name
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn scan_host_logs(owner: &maka_event_log::root::RootOwner) -> (u64, u64) {
    let (mut total_bytes, mut total_files) = maka_host_runtime::logs::Source::from_owner(owner)
        .map(|source| source.current_bytes())
        .unwrap_or((0, 0));

    let (Some(control_root), Some(ownership_root)) = (
        owner.control_directory().parent(),
        owner.lock_path().parent(),
    ) else {
        return (total_bytes, total_files);
    };
    let namespaces = maka_event_log::root::RootNamespaces {
        ownership: ownership_root.to_path_buf(),
        control: control_root.to_path_buf(),
    };
    let current_id = owner.root_id();
    let Ok(entries) = fs::read_dir(control_root) else {
        return (total_bytes, total_files);
    };
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if name == current_id || !is_root_id_dir_name(&name) {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.file_type().is_dir() {
            continue;
        }
        let lock_path = ownership_root.join(format!("{name}.lock"));
        let is_inactive = match maka_event_log::root::try_acquire_existing_root_lease(&lock_path) {
            Ok(Some(_guard)) => true,
            Ok(None) => false,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
            Err(_) => false,
        };
        if is_inactive
            && let Ok(source) = maka_host_runtime::logs::Source::for_root(&name, &namespaces)
        {
            let (bytes, files) = source.current_bytes();
            total_bytes = total_bytes.saturating_add(bytes);
            total_files = total_files.saturating_add(files);
        }
    }
    (total_bytes, total_files)
}

fn clean_host_logs(owner: &maka_event_log::root::RootOwner) -> std::io::Result<(u64, u64, u64)> {
    let (mut reclaimed_bytes, mut removed_items) =
        maka_host_runtime::logs::Source::from_owner(owner)?.clear()?;
    let mut skipped_items = 0u64;

    let (Some(control_root), Some(ownership_root)) = (
        owner.control_directory().parent(),
        owner.lock_path().parent(),
    ) else {
        return Ok((reclaimed_bytes, removed_items, skipped_items));
    };
    let namespaces = maka_event_log::root::RootNamespaces {
        ownership: ownership_root.to_path_buf(),
        control: control_root.to_path_buf(),
    };
    let current_id = owner.root_id();
    let entries = match fs::read_dir(control_root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok((reclaimed_bytes, removed_items, skipped_items));
        }
        Err(_) => {
            return Ok((
                reclaimed_bytes,
                removed_items,
                skipped_items.saturating_add(1),
            ));
        }
    };
    for entry in entries {
        let Ok(entry) = entry else {
            skipped_items = skipped_items.saturating_add(1);
            continue;
        };
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if name == current_id || !is_root_id_dir_name(&name) {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.file_type().is_dir() {
            continue;
        }
        let lock_path = ownership_root.join(format!("{name}.lock"));
        // Clear only the known log files while preserving peer control directories
        // and active log inodes so offline Roots remain openable via open_existing
        // and candidate launch handoffs keep their inherited O_APPEND descriptor.
        match maka_event_log::root::try_acquire_existing_root_lease(&lock_path) {
            Ok(Some(_guard)) => {
                match maka_host_runtime::logs::Source::for_root(&name, &namespaces)
                    .and_then(|source| source.clear())
                {
                    Ok((bytes, files)) => {
                        reclaimed_bytes = reclaimed_bytes.saturating_add(bytes);
                        removed_items = removed_items.saturating_add(files);
                    }
                    Err(_) => {
                        skipped_items = skipped_items.saturating_add(1);
                    }
                }
            }
            Ok(None) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                match maka_host_runtime::logs::Source::for_root(&name, &namespaces)
                    .and_then(|source| source.clear())
                {
                    Ok((bytes, files)) => {
                        reclaimed_bytes = reclaimed_bytes.saturating_add(bytes);
                        removed_items = removed_items.saturating_add(files);
                    }
                    Err(_) => {
                        skipped_items = skipped_items.saturating_add(1);
                    }
                }
            }
            Err(_) => {
                skipped_items = skipped_items.saturating_add(1);
            }
        }
    }
    Ok((reclaimed_bytes, removed_items, skipped_items))
}

fn remove_plugin_data_subdir(root_path: &Path, dir_name: &str) -> Option<u64> {
    if !is_safe_single_component(dir_name) {
        return None;
    }
    let target = root_path.join("plugin-data").join(dir_name);
    let meta = fs::symlink_metadata(&target).ok()?;
    if !meta.file_type().is_dir() {
        return None;
    }
    let bytes = directory_bytes(&target);
    fs::remove_dir_all(&target).ok()?;
    Some(bytes)
}

fn regular_file_bytes(path: &Path) -> u64 {
    fs::symlink_metadata(path)
        .ok()
        .filter(|meta| meta.file_type().is_file())
        .map(|meta| meta.len())
        .unwrap_or(0)
}

fn directory_bytes(root: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(root) else {
        return 0;
    };
    if !meta.file_type().is_dir() {
        return if meta.file_type().is_file() {
            meta.len()
        } else {
            0
        };
    }
    let mut total = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(m) = fs::symlink_metadata(&path) else {
                continue;
            };
            if m.file_type().is_file() {
                total = total.saturating_add(m.len());
            } else if m.file_type().is_dir() {
                stack.push(path);
            }
        }
    }
    total
}

fn is_safe_single_component(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains('\0')
}

fn is_search_index_table(name: &str) -> bool {
    name.starts_with("agent_recall_")
        || name.starts_with("agent_memory_search")
        || name.starts_with("agent_room_search")
}

fn is_memory_table(name: &str) -> bool {
    name.starts_with("agent_memor") && !name.starts_with("agent_memory_search")
}

fn is_plugin_table(name: &str) -> bool {
    name.starts_with("application_package")
        || name.starts_with("application_source")
        || name.starts_with("application_deployment")
        || name.starts_with("plugin_data")
        || name.starts_with("plugin_session")
}

fn is_checkpoint_table(name: &str) -> bool {
    name.starts_with("history_checkpoint_") || name.starts_with("checkpoint_")
}

fn is_conversation_table(name: &str) -> bool {
    // Cold archive payloads are already counted in AgentStorageSummary::total_session_unique_bytes.
    if name == "agent_session_archives" || name.starts_with("agent_session_archives_") {
        return false;
    }
    name.starts_with("agent_") || name.starts_with("session_") || name.starts_with("shell_runs")
}

#[cfg(test)]
mod host_log_storage_tests {
    use super::*;
    use maka_event_log::{
        ROOT_MIGRATIONS,
        root::{RootNamespaces, RootOwner},
    };
    use std::io::Write;

    #[tokio::test]
    async fn host_logs_overview_and_safe_cleanup_respect_live_and_stale_roots() {
        let dir = tempfile::tempdir().unwrap();
        let ns = RootNamespaces {
            ownership: dir.path().join("ownership"),
            control: dir.path().join("control"),
        };

        // 1. Current live Host root with both active and rotated log files.
        let current_owner =
            Arc::new(RootOwner::create(&dir.path().join("root-current"), &ns).unwrap());
        let current_source = maka_host_runtime::logs::Source::from_owner(&current_owner).unwrap();
        let mut active_log = current_source.open_capture_with_limit(64).unwrap();
        active_log.write_all(&[b'x'; 80]).unwrap();
        drop(active_log);
        let mut active_log = current_source.open_capture_with_limit(64).unwrap();
        active_log.write_all(b"current-active-line\n").unwrap();
        // Backup holds bounded tail (64 bytes) plus active bytes.
        let current_log_bytes = 64 + b"current-active-line\n".len() as u64;

        // 2. Another live Host root that must never be counted or cleared.
        let other_live_owner = RootOwner::create(&dir.path().join("root-other-live"), &ns).unwrap();
        let other_live_source =
            maka_host_runtime::logs::Source::from_owner(&other_live_owner).unwrap();
        let mut other_live_log = other_live_source.open_capture().unwrap();
        other_live_log.write_all(&vec![b'L'; 512]).unwrap();
        drop(other_live_log);

        // 3. An offline Root with an open capture handle simulating candidate launch handoff
        //    (deployment/local.rs opens capture, drops RootOwner, then spawns candidate).
        let offline_root_path = dir.path().join("root-offline");
        let offline_owner = RootOwner::create(&offline_root_path, &ns).unwrap();
        let offline_dir = offline_owner.control_directory().to_path_buf();
        let offline_lock = offline_owner.lock_path().to_path_buf();
        let offline_source = maka_host_runtime::logs::Source::from_owner(&offline_owner).unwrap();
        let mut handoff_log = offline_source.open_capture().unwrap();
        handoff_log.write_all(&vec![b'S'; 300]).unwrap();
        drop(offline_owner);

        // 4. An orphan control directory with no lock file at all.
        let orphan_id = "a".repeat(64);
        let orphan_dir = ns.control.join(&orphan_id);
        maka_event_log::root::private_directory(&orphan_dir).unwrap();
        let orphan_source = maka_host_runtime::logs::Source::for_root(&orphan_id, &ns).unwrap();
        let mut orphan_log = orphan_source.open_capture().unwrap();
        orphan_log.write_all(&[b'O'; 200]).unwrap();
        drop(orphan_log);

        let expected_host_log_bytes = current_log_bytes + 300 + 200;

        let mut migrations = ROOT_MIGRATIONS.to_vec();
        migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
        let store = RootStore::open(Arc::clone(&current_owner), &migrations)
            .await
            .unwrap();
        let config = maka_config::ConfigurationStore::for_root(Arc::clone(&current_owner))
            .await
            .unwrap();

        let before: StorageOverview =
            serde_json::from_value(overview(&store, serde_json::json!({})).await.unwrap()).unwrap();
        assert_eq!(before.details.host_logs_bytes, expected_host_log_bytes);
        assert_eq!(before.details.host_logs_files, 4);
        let system_cat = before
            .categories
            .iter()
            .find(|c| c.id == CategoryId::System)
            .unwrap();
        assert!(system_cat.reclaimable_bytes >= expected_host_log_bytes);
        assert!(before.reclaimable_safe_bytes >= expected_host_log_bytes);

        let cleaned: CleanupResult = serde_json::from_value(
            cleanup(
                &store,
                &config,
                serde_json::json!({
                    "action": {
                        "kind": "reclaim_safe",
                        "targets": ["host_logs"]
                    }
                }),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(cleaned.reclaimed_bytes, expected_host_log_bytes);
        assert_eq!(cleaned.removed_items, 4);
        assert_eq!(cleaned.skipped_items, 0);

        // Offline Root control directory and lock survive cleanup and remain open_existing-capable.
        assert!(offline_dir.exists());
        assert!(offline_lock.exists());
        assert_eq!(offline_source.current_bytes(), (0, 0));
        let reopened = RootOwner::open_existing(&offline_root_path, &ns)
            .expect("offline Root must remain usable via open_existing after Host log cleanup");
        drop(reopened);

        // Candidate launch-handoff descriptor on the offline Root keeps writing to the active file.
        handoff_log.write_all(b"handoff-line\n").unwrap();
        assert_eq!(
            fs::read_to_string(offline_source.path()).unwrap(),
            "handoff-line\n"
        );
        offline_source.clear().unwrap();

        // Orphan control directory itself is preserved while its logs are cleared; live peer untouched.
        assert!(orphan_dir.exists());
        assert_eq!(orphan_source.current_bytes(), (0, 0));
        assert!(other_live_owner.control_directory().exists());
        assert_eq!(other_live_source.current_bytes(), (512, 1));
        assert!(current_owner.control_directory().exists());
        assert_eq!(current_source.current_bytes(), (0, 0));

        // Existing O_APPEND writer on the current Host remains usable after cleanup.
        active_log.write_all(b"post-cleanup\n").unwrap();
        assert_eq!(
            fs::read_to_string(current_source.path()).unwrap(),
            "post-cleanup\n"
        );

        let after: StorageOverview =
            serde_json::from_value(overview(&store, serde_json::json!({})).await.unwrap()).unwrap();
        assert_eq!(
            after.details.host_logs_bytes,
            b"post-cleanup\n".len() as u64
        );
        assert_eq!(after.details.host_logs_files, 1);

        store.drain().await;
    }

    #[tokio::test]
    async fn storage_tracker_survives_dry_run_and_evicts_after_idle_or_close() {
        let dir = tempfile::tempdir().unwrap();
        let ns = RootNamespaces {
            ownership: dir.path().join("ownership"),
            control: dir.path().join("control"),
        };
        let owner = Arc::new(RootOwner::create(&dir.path().join("root"), &ns).unwrap());
        let root_id = owner.root_id().to_owned();

        let mut migrations = ROOT_MIGRATIONS.to_vec();
        migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
        let store = RootStore::open(Arc::clone(&owner), &migrations)
            .await
            .unwrap();
        let config = maka_config::ConfigurationStore::for_root(Arc::clone(&owner))
            .await
            .unwrap();
        let instance_id = store.instance_id();

        let _ = overview(&store, serde_json::json!({})).await.unwrap();
        let epoch_after_overview = {
            let cache = cache_for_root(&root_id);
            let state = cache.state.lock().unwrap();
            assert!(state.tracker.is_some());
            assert!(state.tracker_reaper.is_some());
            state.invalidation_epoch
        };

        // Read-only lifecycle dry-run triggered on Storage page open must not wipe cached tracker.
        let _ = cleanup(
            &store,
            &config,
            serde_json::json!({
                "action": {
                    "kind": "apply_storage_lifecycle",
                    "dryRun": true
                }
            }),
        )
        .await
        .unwrap();
        {
            let cache = cache_for_root(&root_id);
            let state = cache.state.lock().unwrap();
            assert_eq!(state.invalidation_epoch, epoch_after_overview);
            assert!(state.tracker.is_some());
            assert!(state.summary.is_some());
        }

        // Pause only across pure Tokio timer/L0 steps; Tokio's auto-advance jumps paused
        // clocks past timers whenever a task awaits an external OS blocking thread.
        tokio::time::pause();

        // L0 read at t=200s extends the 300s idle deadline past t=300s.
        tokio::time::advance(std::time::Duration::from_secs(200)).await;
        tokio::task::yield_now().await;
        let _ = sessions(&store, serde_json::json!({})).await.unwrap();

        tokio::time::advance(std::time::Duration::from_secs(150)).await;
        tokio::task::yield_now().await;
        assert!(
            cache_for_root(&root_id)
                .state
                .lock()
                .unwrap()
                .tracker
                .is_some(),
            "active Storage read must keep tracker alive until the extended deadline"
        );

        // Passing the extended deadline evicts the heavy tracker while keeping L0 summary intact.
        tokio::time::advance(std::time::Duration::from_secs(160)).await;
        tokio::task::yield_now().await;
        {
            let cache = cache_for_root(&root_id);
            let state = cache.state.lock().unwrap();
            assert!(state.tracker.is_none());
            assert!(state.tracker_reaper.is_none());
            assert!(state.summary.is_some());
        }

        tokio::time::resume();

        // A later invalidation + read rebuilds the tracker cleanly.
        invalidate_root_cache(&root_id, owner.canonical_path()).await;
        let _ = overview(&store, serde_json::json!({})).await.unwrap();
        assert!(
            cache_for_root(&root_id)
                .state
                .lock()
                .unwrap()
                .tracker
                .is_some()
        );

        // Wrong instance_id cannot evict an active instance's tracker; matching close evicts it.
        evict_tracker_for_root(&root_id, instance_id.wrapping_add(1));
        assert!(
            cache_for_root(&root_id)
                .state
                .lock()
                .unwrap()
                .tracker
                .is_some()
        );
        evict_tracker_for_root(&root_id, instance_id);
        {
            let cache = cache_for_root(&root_id);
            let state = cache.state.lock().unwrap();
            assert!(state.tracker.is_none());
            assert!(state.tracker_reaper.is_none());
        }
        config.shutdown().await.unwrap();
        store.drain().await;
    }

    #[test]
    fn content_packs_gc_is_classified_as_contents_storage_object() {
        assert!(is_contents_storage_object("content_packs"));
        assert!(is_contents_storage_object("content_packs_gc"));
        assert!(is_contents_storage_object("contents_pack_id"));
        assert!(!should_measure_dbstat_table("content_packs_gc"));
    }

    #[test]
    fn system_breakdown_reconciles_database_core_bytes_with_system_category() {
        let gib = 1024 * 1024 * 1024u64;
        let mib = 1024 * 1024u64;
        let db = QuickDatabaseStorageStats {
            db_bytes: 7 * gib,
            wal_bytes: 12 * mib,
            shm_bytes: 32 * 1024,
            page_size: 4096,
            page_count: (7 * gib) / 4096,
            freelist_count: (100 * mib) / 4096,
            freelist_bytes: 100 * mib,
            pending_content_releases: 3,
            installed_packages_unique_content_bytes: 30 * mib,
            installed_packages: vec![],
            plugin_data_by_package: vec![],
        };
        let table_bytes = BTreeMap::from([
            ("agent_sessions".to_owned(), 20 * mib),
            ("agent_recall_fts_content".to_owned(), 50 * mib),
            ("agent_memories".to_owned(), 10 * mib),
            ("checkpoint_meta".to_owned(), 15 * mib),
            ("plugin_data".to_owned(), 25 * mib),
        ]);
        let ckpt = maka_event_log::root_store::CheckpointStorageOverview {
            shared_storage: true,
            total_bytes: 200 * mib,
            objects_bytes: 190 * mib,
            staging_bytes: 10 * mib,
            object_count: 4,
            orphan_bytes: 10 * mib,
            orphan_object_count: 1,
            orphan_session_count: 1,
            active_operation_count: 0,
            sessions: vec![],
        };
        let agent = AgentStorageSummary {
            total_session_unique_bytes: 400 * mib,
            ..Default::default()
        };
        let fs_scan = FilesystemScan {
            config_bytes: 8 * mib,
            client_state_bytes: 5 * mib,
            updates_cache_bytes: 30 * mib,
            updates_cache_files: 2,
            host_logs_bytes: 10 * mib,
            host_logs_files: 4,
            worktrees_total_bytes: 500 * mib,
            worktrees_reclaimable_bytes: 100 * mib,
            worktree_count: 2,
            worktree_orphan_count: 1,
            plugin_data_dirs: BTreeMap::from([("pkg".to_owned(), 40 * mib)]),
        };

        let overview = assemble_overview(
            Path::new("/tmp/root"),
            &db,
            true,
            false,
            &table_bytes,
            &ckpt,
            &agent,
            &fs_scan,
        );
        let system_cat = overview
            .categories
            .iter()
            .find(|c| c.id == CategoryId::System)
            .expect("system category");
        let d = &overview.details;

        let expected_non_system_db =
            400 * mib + 20 * mib + 15 * mib + 50 * mib + 10 * mib + 30 * mib + 25 * mib;
        let expected_core =
            (db.db_bytes - db.freelist_bytes + db.shm_bytes) - expected_non_system_db;
        assert_eq!(d.database_core_bytes, expected_core);

        let system_detail_sum = d.database_wal_bytes
            + d.database_freelist_bytes
            + d.updates_cache_bytes
            + d.host_logs_bytes
            + d.database_core_bytes
            + d.config_bytes
            + d.client_state_bytes;
        assert_eq!(system_detail_sum, system_cat.bytes);

        // When logical attribution + reclaimable space exceeds physical DB bytes (e.g. compression),
        // database_core_bytes saturates cleanly to 0 without underflow.
        let compressed_agent = AgentStorageSummary {
            total_session_unique_bytes: 9 * gib,
            ..Default::default()
        };
        let compressed = assemble_overview(
            Path::new("/tmp/root"),
            &db,
            true,
            false,
            &table_bytes,
            &ckpt,
            &compressed_agent,
            &fs_scan,
        );
        assert_eq!(compressed.details.database_core_bytes, 0);
    }

    #[tokio::test]
    async fn cold_archive_bytes_are_not_double_counted_and_system_breakdown_reconciles() {
        assert!(!is_conversation_table("agent_session_archives"));
        assert!(!is_conversation_table("agent_session_archives_session"));
        assert!(!should_measure_dbstat_table("agent_session_archives"));

        let dir = tempfile::tempdir().unwrap();
        let ns = RootNamespaces {
            ownership: dir.path().join("ownership"),
            control: dir.path().join("control"),
        };
        let root_dir = dir.path().join("root-cold-archive");
        let owner = Arc::new(RootOwner::create(&root_dir, &ns).unwrap());

        let mut migrations = ROOT_MIGRATIONS.to_vec();
        migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
        let store = RootStore::open(Arc::clone(&owner), &migrations)
            .await
            .unwrap();
        let before: StorageOverview =
            serde_json::from_value(overview(&store, serde_json::json!({})).await.unwrap()).unwrap();
        let before_conv_bytes = before
            .categories
            .iter()
            .find(|c| c.id == CategoryId::Conversations)
            .expect("conversations category before")
            .bytes;
        store.drain().await;
        invalidate_root_cache(owner.root_id(), owner.canonical_path()).await;

        let payload = vec![0x5Au8; 256 * 1024];
        let payload_len = payload.len() as u64;
        let conn = rusqlite::Connection::open(
            owner
                .canonical_path()
                .join(maka_event_log::root::ROOT_DATABASE),
        )
        .unwrap();
        conn.execute(
            r#"INSERT INTO agent_namespaces(id, owner, session) VALUES(1, '{"kind":"user"}', 's-cold')"#,
            [],
        )
        .unwrap();
        conn.execute(
            r#"INSERT INTO agent_session_archives(
                namespace_id, owner, session, format_version, archived_at_ms, last_activity_ms,
                fact_count, recall_slimmed, uncompressed_bytes, compressed_bytes,
                tail_sequence, tail_prefix_digest, payload
            ) VALUES(1, '{"kind":"user"}', 's-cold', 1, 1000, 900, 10, 0, ?1, ?2, 5, ?3, ?4)"#,
            rusqlite::params![
                payload_len as i64 * 2,
                payload_len as i64,
                vec![0xABu8; 32],
                payload,
            ],
        )
        .unwrap();
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .unwrap();
        drop(conn);

        let store = RootStore::open(Arc::clone(&owner), &migrations)
            .await
            .unwrap();
        let config = maka_config::ConfigurationStore::for_root(Arc::clone(&owner))
            .await
            .unwrap();
        let result: StorageOverview =
            serde_json::from_value(overview(&store, serde_json::json!({})).await.unwrap()).unwrap();

        let conv_cat = result
            .categories
            .iter()
            .find(|c| c.id == CategoryId::Conversations)
            .expect("conversations category");
        let system_cat = result
            .categories
            .iter()
            .find(|c| c.id == CategoryId::System)
            .expect("system category");
        let d = &result.details;

        assert_eq!(
            conv_cat.bytes.saturating_sub(before_conv_bytes),
            payload_len,
            "cold archive payload must be counted exactly once in conversations: before={}, after={}, payload_len={}",
            before_conv_bytes,
            conv_cat.bytes,
            payload_len
        );
        assert!(
            d.database_core_bytes > 0,
            "core runtime database bytes should remain positive after single-counted cold archive"
        );

        let system_detail_sum = d.database_wal_bytes
            + d.database_freelist_bytes
            + d.updates_cache_bytes
            + d.host_logs_bytes
            + d.database_core_bytes
            + d.config_bytes
            + d.client_state_bytes;
        assert_eq!(system_detail_sum, system_cat.bytes);

        // Even if a stale persisted dbstat cache still contains agent_session_archives,
        // assemble_overview must ignore it instead of double-counting into conversations.
        let mib = 1024 * 1024u64;
        let db = QuickDatabaseStorageStats {
            db_bytes: 1200 * mib,
            wal_bytes: 4 * mib,
            shm_bytes: 0,
            page_size: 4096,
            page_count: (1200 * mib) / 4096,
            freelist_count: 0,
            freelist_bytes: 0,
            pending_content_releases: 0,
            installed_packages_unique_content_bytes: 0,
            installed_packages: vec![],
            plugin_data_by_package: vec![],
        };
        let stale_table_bytes = BTreeMap::from([
            ("agent_session_archives".to_owned(), 500 * mib),
            ("agent_session_archives_session".to_owned(), 2 * mib),
            ("agent_sessions".to_owned(), 10 * mib),
        ]);
        let ckpt = maka_event_log::root_store::CheckpointStorageOverview {
            shared_storage: true,
            total_bytes: 0,
            objects_bytes: 0,
            staging_bytes: 0,
            object_count: 0,
            orphan_bytes: 0,
            orphan_object_count: 0,
            orphan_session_count: 0,
            active_operation_count: 0,
            sessions: vec![],
        };
        let agent = AgentStorageSummary {
            total_session_unique_bytes: 500 * mib,
            ..Default::default()
        };
        let fs_scan = FilesystemScan {
            config_bytes: 8 * mib,
            client_state_bytes: 2 * mib,
            updates_cache_bytes: 0,
            updates_cache_files: 0,
            host_logs_bytes: 0,
            host_logs_files: 0,
            worktrees_total_bytes: 0,
            worktrees_reclaimable_bytes: 0,
            worktree_count: 0,
            worktree_orphan_count: 0,
            plugin_data_dirs: BTreeMap::new(),
        };
        let assembled = assemble_overview(
            Path::new("/tmp/root"),
            &db,
            true,
            false,
            &stale_table_bytes,
            &ckpt,
            &agent,
            &fs_scan,
        );
        let assembled_conv = assembled
            .categories
            .iter()
            .find(|c| c.id == CategoryId::Conversations)
            .unwrap();
        let assembled_sys = assembled
            .categories
            .iter()
            .find(|c| c.id == CategoryId::System)
            .unwrap();
        assert_eq!(assembled_conv.bytes, 510 * mib);
        assert_eq!(assembled.details.database_core_bytes, 690 * mib);
        assert_eq!(
            assembled.details.database_wal_bytes
                + assembled.details.database_freelist_bytes
                + assembled.details.updates_cache_bytes
                + assembled.details.host_logs_bytes
                + assembled.details.database_core_bytes
                + assembled.details.config_bytes
                + assembled.details.client_state_bytes,
            assembled_sys.bytes
        );

        config.shutdown().await.unwrap();
        store.drain().await;
    }
}
