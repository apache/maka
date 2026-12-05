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
/// Databases <= 128 MiB (32,768 * 4 KiB pages) run filtered `dbstat` synchronously (< 20 ms).
/// Multi-GB databases serve cached `table_bytes` immediately and refresh asynchronously.
const SYNC_DBSTAT_MAX_PAGES: u64 = 32_768;
/// Trigger background `dbstat` refresh once total/used/freelist pages drift by >= 2% or >= 64 MiB.
const DBSTAT_REFRESH_MIN_PAGE_DELTA: u64 = 16_384;
/// Bound initial uncached cold-open wait for `dbstat` on multi-GB databases so UI never stalls.
const COLD_DBSTAT_WAIT_MS: u64 = 150;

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

/// Ordered invalidation: bumps `invalidation_epoch`, clears in-memory state, and removes
/// the on-disk dbstat cache under `disk_publish_lock` so in-flight refreshes cannot clobber it.
async fn invalidate_root_cache(root_id: &str, root_path: &Path) {
    let cache = cache_for_root(root_id);
    let _pub_guard = cache.disk_publish_lock.lock().await;
    if let Ok(mut state) = cache.state.lock() {
        state.invalidation_epoch = state.invalidation_epoch.saturating_add(1);
        state.write_generation = None;
        state.summary = None;
        state.tracker_generation = None;
        state.tracker = None;
        state.dbstat_table_bytes = None;
        state.dbstat_page_count = 0;
        state.dbstat_freelist_count = 0;
    }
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
    if let Ok(state) = cache.state.lock()
        && state.instance_id == Some(instance_id)
        && state.write_generation == Some(gen_before)
        && let Some(summary) = state.summary.as_ref()
    {
        return Ok(summary.clone());
    }

    // Singleflight: coalesce concurrent overview/sessions requests for the same root.
    let _guard = cache.agent_refresh_lock.lock().await;
    let gen_locked = log.write_generation();
    let start_epoch = cache
        .state
        .lock()
        .map(|s| s.invalidation_epoch)
        .unwrap_or(0);
    if let Ok(state) = cache.state.lock()
        && state.instance_id == Some(instance_id)
        && state.write_generation == Some(gen_locked)
        && let Some(summary) = state.summary.as_ref()
    {
        return Ok(summary.clone());
    }

    // Take existing in-memory tracker ONLY if it belongs to this writer instance.
    let taken_tracker = cache.state.lock().ok().and_then(|mut s| {
        if s.instance_id != Some(instance_id) {
            s.tracker = None;
            s.tracker_generation = None;
            s.summary = None;
            s.write_generation = None;
            return None;
        }
        let tracker = s.tracker.take()?;
        let t_gen = s.tracker_generation.take()?;
        Some((tracker, t_gen))
    });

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
    if let Ok(mut state) = cache.state.lock()
        && state.invalidation_epoch == start_epoch
    {
        state.instance_id = Some(instance_id);
        state.tracker = Some(updated_tracker);
        state.tracker_generation = Some(snapshot_lower_bound_gen);
        if gen_after == snapshot_lower_bound_gen {
            state.write_generation = Some(snapshot_lower_bound_gen);
            state.summary = Some(summary.clone());
        } else {
            state.write_generation = None;
            state.summary = None;
        }
    }

    Ok(summary)
}

fn is_contents_storage_object(name: &str) -> bool {
    name == "contents"
        || name.starts_with("sqlite_autoindex_contents")
        || name == "content_payload_sizes"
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

/// Shared bidirectional drift predicate for both foreground overview and background warmup.
/// Detects total page growth/shrinkage, freelist growth/shrinkage (e.g. bulk deletes before
/// VACUUM), and used-page changes so stale table breakdowns never persist indefinitely.
fn dbstat_needs_refresh(
    cached_pages: u64,
    cached_freelist: u64,
    cur_pages: u64,
    cur_freelist: u64,
) -> bool {
    let threshold = (cached_pages / 50).max(DBSTAT_REFRESH_MIN_PAGE_DELTA);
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
/// concurrent callers (foreground overview or background warmup) join the same watch channel.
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
    if quick.page_count <= SYNC_DBSTAT_MAX_PAGES {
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
            );
            (state.dbstat_available, map.clone(), stale)
        })
    });

    if let Some((available, map, stale)) = cached {
        if stale && let Some(arc_log) = bg_log {
            let _ = start_or_join_dbstat_refresh(
                Arc::clone(arc_log),
                root_path.to_owned(),
                root_id,
                cache,
                quick.page_count,
                quick.freelist_count,
            );
        }
        return Ok((available, false, map));
    }

    let Some(arc_log) = bg_log else {
        let (available, table_bytes) = log
            .storage_database_table_bytes(should_measure_dbstat_table)
            .await
            .map_err(|_| "settings_storage_unavailable".to_owned())?;
        return Ok((available, false, table_bytes));
    };

    // Cold uncached multi-GB database: start/join the single in-flight dbstat scan.
    // On initial open (`wait_for_dbstat == false`), bound wait to 150 ms and return
    // `dbstat_pending = true`; the single follow-up request (`wait_for_dbstat == true`)
    // awaits the same watch channel and propagates query failures without caching empty state.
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

/// Low-priority background warmup invoked once when the Settings plugin activates.
/// Hydrates the in-memory `AgentStorageTracker` and refreshes stale `dbstat` cache via
/// the exact same singleflight and drift rules as foreground `overview()`.
pub fn spawn_background_warmup(log: Arc<RootStore>) {
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        let Ok(owner) = log.owned_root() else {
            return;
        };
        let root_path = owner.canonical_path().to_owned();
        let root_id = owner.root_id().to_owned();
        let Ok(writer) = log.data_writer() else {
            return;
        };
        let _ = cached_agent_summary(&log, &writer).await;
        if let Ok(quick) = log.storage_database_quick_stats().await {
            let cache = cache_for_root(&root_id);
            ensure_dbstat_disk_loaded(&cache, &root_path, &root_id).await;
            let needs_dbstat = cache
                .state
                .lock()
                .map(|s| match s.dbstat_table_bytes.as_ref() {
                    None => true,
                    Some(_) => dbstat_needs_refresh(
                        s.dbstat_page_count,
                        s.dbstat_freelist_count,
                        quick.page_count,
                        quick.freelist_count,
                    ),
                })
                .unwrap_or(false);
            if needs_dbstat {
                let mut rx = start_or_join_dbstat_refresh(
                    Arc::clone(&log),
                    root_path,
                    root_id,
                    cache,
                    quick.page_count,
                    quick.freelist_count,
                );
                let _ = rx.changed().await;
            }
        }
    });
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
    pub database_wal_bytes: u64,
    pub database_freelist_bytes: u64,
    pub pending_content_releases: u64,
    pub dbstat_available: bool,
    pub dbstat_pending: bool,
    pub config_bytes: u64,
    pub client_state_bytes: u64,
    pub updates_cache_bytes: u64,
    pub updates_cache_files: u64,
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
            tokio::task::spawn_blocking(move || scan_filesystem_raw(&root_for_fs))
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

pub async fn cleanup(log: &RootStore, input: Value) -> Result<Value, String> {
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
    };

    invalidate_root_cache(owner.root_id(), &root_path).await;
    serde_json::to_value(result).map_err(|_| "settings_storage_encode_failed".into())
}

struct FilesystemScan {
    config_bytes: u64,
    client_state_bytes: u64,
    updates_cache_bytes: u64,
    updates_cache_files: u64,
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

fn scan_filesystem_raw(root_path: &Path) -> RawFilesystemScan {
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
    let system_reclaimable_bytes = db_reclaimable_bytes.saturating_add(fs_scan.updates_cache_bytes);

    let reclaimable_safe_bytes = db_reclaimable_bytes
        .saturating_add(fs_scan.updates_cache_bytes)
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
            database_wal_bytes: db.wal_bytes,
            database_freelist_bytes: db.freelist_bytes,
            pending_content_releases: db.pending_content_releases,
            dbstat_available,
            dbstat_pending,
            config_bytes: fs_scan.config_bytes,
            client_state_bytes: fs_scan.client_state_bytes,
            updates_cache_bytes: fs_scan.updates_cache_bytes,
            updates_cache_files: fs_scan.updates_cache_files,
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
    name.starts_with("agent_") || name.starts_with("session_") || name.starts_with("shell_runs")
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_event_log::{
        ROOT_MIGRATIONS, StoreError,
        migration::Migration,
        root::{RootNamespaces, RootOwner},
        writeback::{Notification, Prepared, Statement},
    };
    use serde_json::json;
    use std::sync::Arc;

    struct SeedStorage;
    impl Statement for SeedStorage {
        type Value = ();
        type Output = ();
        fn execute(&self, tx: &rusqlite::Connection) -> Result<Prepared<()>, StoreError> {
            let shared_payload =
                serde_json::to_vec(&json!({ "blob": "S".repeat(16_384) })).unwrap();
            let active_payload =
                serde_json::to_vec(&json!({ "blob": "A".repeat(20_480) })).unwrap();
            let arch_payload = serde_json::to_vec(&json!({ "blob": "B".repeat(32_768) })).unwrap();
            tx.execute(
                "INSERT INTO contents(id, content_sha256, payload) VALUES(1, 'sha_shared', ?1)",
                [&shared_payload],
            )?;
            tx.execute(
                "INSERT INTO contents(id, content_sha256, payload) VALUES(2, 'sha_active_only', ?1)",
                [&active_payload],
            )?;
            tx.execute(
                "INSERT INTO contents(id, content_sha256, payload) VALUES(3, 'sha_arch_only', ?1)",
                [&arch_payload],
            )?;
            let cfg_active = serde_json::to_string(
                &json!({ "title": "Active Chat", "workspace": { "path": "/repo/alpha" } }),
            )
            .unwrap();
            let cfg_arch = serde_json::to_string(
                &json!({ "title": "Old Archived", "workspace": { "path": "/repo/beta" } }),
            )
            .unwrap();
            tx.execute(
                "INSERT INTO session_control(id, fingerprint, revision, created_at, updated_at, archived, configuration)
                 VALUES('s-active', 'fp1', 2, 1000, 2000, 0, ?1)",
                [&cfg_active],
            )?;
            tx.execute(
                "INSERT INTO session_control(id, fingerprint, revision, created_at, updated_at, archived, configuration)
                 VALUES('s-arch', 'fp2', 3, 1000, 1500, 1, ?1)",
                [&cfg_arch],
            )?;
            tx.execute(
                "INSERT INTO agent_run_specs(run, schema_version, owner, session, spec_content_id)
                 VALUES('r1', 1, 'owner', 's-active', 1)",
                [],
            )?;
            tx.execute(
                "INSERT INTO agent_run_specs(run, schema_version, owner, session, spec_content_id)
                 VALUES('r2', 1, 'owner', 's-arch', 1)",
                [],
            )?;
            tx.execute(
                "INSERT INTO agent_artifacts(session, artifact, owner, record_json, content_id)
                 VALUES('s-active', 'art1', 'owner', '{}', 2)",
                [],
            )?;
            tx.execute(
                "INSERT INTO agent_artifacts(session, artifact, owner, record_json, content_id)
                 VALUES('s-arch', 'art2', 'owner', '{}', 3)",
                [],
            )?;
            Ok(Prepared {
                value: (),
                changed: true,
                notification: Notification::default(),
            })
        }
        fn committed(_: ()) {}
        fn isolated_rejection(_: &StoreError) -> bool {
            false
        }
    }

    async fn open_agent_root() -> (tempfile::TempDir, RootStore) {
        let dir = tempfile::tempdir().unwrap();
        let root_path = dir.path().join("root");
        let namespaces = RootNamespaces {
            ownership: dir.path().join("owners"),
            control: dir.path().join("control"),
        };
        let owner = Arc::new(RootOwner::create(&root_path, &namespaces).unwrap());
        let mut migrations: Vec<Migration> = ROOT_MIGRATIONS.to_vec();
        migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
        migrations.sort_by_key(|m| m.version);
        let store = RootStore::open(owner, &migrations).await.unwrap();
        (dir, store)
    }

    #[tokio::test]
    async fn storage_overview_drilldown_and_safe_cleanup_enforce_real_boundaries() {
        let (_dir, store) = open_agent_root().await;
        let root_path = store.owned_root().unwrap().canonical_path().to_owned();

        let writer = store.data_writer().unwrap();
        writer.write(SeedStorage).await.unwrap();

        let orphan_plugin_dir = root_path.join("plugin-data").join("deadbeef00112233");
        fs::create_dir_all(&orphan_plugin_dir).unwrap();
        fs::write(orphan_plugin_dir.join("cache.bin"), vec![1u8; 24_576]).unwrap();

        let orphan_wt_id = "1".repeat(64);
        let orphan_wt_dir = root_path.join("subagent-worktrees").join(&orphan_wt_id);
        fs::create_dir_all(&orphan_wt_dir).unwrap();
        fs::write(orphan_wt_dir.join("blob.bin"), vec![2u8; 40_960]).unwrap();

        let ov_val = overview(&store, json!({})).await.unwrap();
        let ov: StorageOverview = serde_json::from_value(ov_val).unwrap();
        assert!(ov.details.dbstat_available);
        let sum: u64 = ov.categories.iter().map(|c| c.bytes).sum();
        assert_eq!(sum, ov.total_bytes);
        assert!(ov.reclaimable_safe_bytes >= 24_576 + 40_960);
        assert!(ov.details.shared_content_bytes >= 16_384);
        assert_eq!(ov.details.worktree_orphan_count, 1);

        let sess_val = sessions(&store, json!({ "filter": "all", "query": "" }))
            .await
            .unwrap();
        let sess: SessionsPage = serde_json::from_value(sess_val).unwrap();
        assert_eq!(sess.total_count, 2);
        assert_eq!(sess.archived_count, 1);
        let arch = sess
            .items
            .iter()
            .find(|s| s.session_id == "s-arch")
            .unwrap();
        assert!(arch.reclaimable_bytes >= 32_768);
        assert!(arch.referenced_bytes >= arch.reclaimable_bytes + 16_384);

        let arch_only: SessionsPage = serde_json::from_value(
            sessions(&store, json!({ "filter": "archived", "query": "beta" }))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(arch_only.items.len(), 1);
        assert_eq!(arch_only.items[0].session_id, "s-arch");

        let wt_page: WorktreesPage =
            serde_json::from_value(worktrees(&store, json!({})).await.unwrap()).unwrap();
        assert_eq!(wt_page.items.len(), 1);
        assert_eq!(wt_page.items[0].status, WorktreeStatus::Orphan);
        assert!(wt_page.items[0].removable);

        let protected_err = cleanup(
            &store,
            json!({ "action": { "kind": "remove_orphan_plugin_dir", "dirName": "not-existing-protected" } }),
        )
        .await;
        assert!(protected_err.is_err());

        let clean_val = cleanup(
            &store,
            json!({
                "action": {
                    "kind": "reclaim_safe",
                    "targets": ["clean_worktrees", "orphan_plugin_data", "database"]
                }
            }),
        )
        .await
        .unwrap();
        let clean_res: CleanupResult = serde_json::from_value(clean_val).unwrap();
        assert!(clean_res.reclaimed_bytes >= 24_576 + 40_960);
        assert!(!orphan_plugin_dir.exists());
        assert!(!orphan_wt_dir.exists());

        store.close().await.unwrap();
    }

    fn init_git_repo(dir: &Path) {
        fs::create_dir_all(dir).unwrap();
        let run = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        };
        run(&["init", "-q"]);
        run(&["config", "user.email", "test@example.com"]);
        run(&["config", "user.name", "Test"]);
        fs::write(
            dir.join("README.md"),
            "hello
",
        )
        .unwrap();
        run(&["add", "README.md"]);
        run(&["commit", "-q", "-m", "init"]);
    }

    #[tokio::test]
    async fn worktrees_protect_agent_api_working_idle_untracked_unknown_and_per_id_allow_dirty() {
        let (_dir, store) = open_agent_root().await;
        let root_path = store.owned_root().unwrap().canonical_path().to_owned();
        let writer = store.data_writer().unwrap();
        writer.write(SeedStorage).await.unwrap();

        // Mark s-active as actively running (terminal IS NULL).
        struct SeedRunningRun;
        impl Statement for SeedRunningRun {
            type Value = ();
            type Output = ();
            fn execute(&self, tx: &rusqlite::Connection) -> Result<Prepared<()>, StoreError> {
                tx.execute(
                    "INSERT INTO agent_runs(
                         run, schema_version, owner, session, admission_sequence, local,
                         revision, control_version, stopped, terminal, tokens, retries,
                         cancelled_by_risk, replans
                     ) VALUES('r1', 1, 'owner', 's-active', 1, 1, 1, 1, 0, NULL, 0, 0, 0, '[]')",
                    [],
                )?;
                Ok(Prepared {
                    value: (),
                    changed: true,
                    notification: Notification::default(),
                })
            }
            fn committed(_: ()) {}
            fn isolated_rejection(_: &StoreError) -> bool {
                false
            }
        }
        writer.write(SeedRunningRun).await.unwrap();

        let wt_root = root_path.join("subagent-worktrees");
        let working_id = "1".repeat(64);
        let idle_id = "2".repeat(64);
        let dirty_untracked_id = "3".repeat(64);
        let dirty_second_id = "4".repeat(64);
        let unknown_git_id = "5".repeat(64);

        // 1. Real git repos in each worktree checkout dir.
        init_git_repo(&wt_root.join(&working_id).join("worktree"));
        init_git_repo(&wt_root.join(&idle_id).join("worktree"));
        init_git_repo(&wt_root.join(&dirty_untracked_id).join("worktree"));
        init_git_repo(&wt_root.join(&dirty_second_id).join("worktree"));
        // Corrupt/non-git worktree directory -> Unknown git state!
        fs::create_dir_all(wt_root.join(&unknown_git_id).join("worktree")).unwrap();
        fs::write(
            wt_root
                .join(&unknown_git_id)
                .join("worktree/unverified.bin"),
            vec![7u8; 8192],
        )
        .unwrap();

        // Configure status.showUntrackedFiles=no on dirty_untracked_id and drop an untracked draft!
        let status = std::process::Command::new("git")
            .arg("-C")
            .arg(wt_root.join(&dirty_untracked_id).join("worktree"))
            .args(["config", "status.showUntrackedFiles", "no"])
            .status()
            .unwrap();
        assert!(status.success());
        fs::write(
            wt_root.join(&dirty_untracked_id).join("worktree/draft.txt"),
            "unsaved work",
        )
        .unwrap();
        fs::write(
            wt_root.join(&dirty_second_id).join("worktree/README.md"),
            "modified content",
        )
        .unwrap();

        // Write durable worktree allocations under the REAL author namespace: maka.agent.api!
        let ns = Namespace::new(AGENT_WORKTREE_NAMESPACE_PACKAGE, PluginScope::Profile).unwrap();
        let make_alloc = |session: &str, id: &str| {
            json!({
                "session": session,
                "fingerprint": "f".repeat(64),
                "path": "/repo/source",
                "identity": {},
                "binding": {
                    "id": id,
                    "source": "/repo/source",
                    "base_commit": "0".repeat(40),
                    "common_dir": "/repo/source/.git",
                    "directory": wt_root.join(id).join("worktree"),
                }
            })
        };
        store
            .plugin_data_batch(
                &ns,
                vec![
                    Mutation {
                        key: "s-active:worktree".into(),
                        expected_revision: None,
                        data: Data::Present(make_alloc("s-active", &working_id)),
                    },
                    Mutation {
                        key: "s-arch:worktree".into(),
                        expected_revision: None,
                        data: Data::Present(make_alloc("s-arch", &idle_id)),
                    },
                ],
            )
            .await
            .unwrap();

        let page: WorktreesPage =
            serde_json::from_value(worktrees(&store, json!({})).await.unwrap()).unwrap();
        let by_id: HashMap<&str, &WorktreeItem> =
            page.items.iter().map(|i| (i.id.as_str(), i)).collect();

        // Running session MUST be Working & non-removable!
        assert_eq!(by_id[working_id.as_str()].status, WorktreeStatus::Working);
        assert!(!by_id[working_id.as_str()].removable);

        // Live archived session MUST be Idle (and NOT counted in clean_reclaimable_bytes)!
        assert_eq!(by_id[idle_id.as_str()].status, WorktreeStatus::Idle);
        assert_eq!(page.clean_reclaimable_bytes, 0);

        // Untracked file with status.showUntrackedFiles=no MUST still be Dirty!
        assert_eq!(
            by_id[dirty_untracked_id.as_str()].git_state,
            WorktreeGitState::Dirty
        );
        assert!(by_id[dirty_untracked_id.as_str()].dirty);

        // Corrupt/non-git checkout dir MUST be Unknown (never Clean)!
        assert_eq!(
            by_id[unknown_git_id.as_str()].git_state,
            WorktreeGitState::Unknown
        );

        // One-click ReclaimSafe { CleanWorktrees } MUST touch ZERO of these 5 directories!
        let safe_res: CleanupResult = serde_json::from_value(
            cleanup(
                &store,
                json!({
                    "action": {
                        "kind": "reclaim_safe",
                        "targets": ["clean_worktrees"]
                    }
                }),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(safe_res.removed_items, 0);
        assert!(wt_root.join(&working_id).exists());
        assert!(wt_root.join(&idle_id).exists());
        assert!(wt_root.join(&dirty_untracked_id).exists());
        assert!(wt_root.join(&dirty_second_id).exists());
        assert!(wt_root.join(&unknown_git_id).exists());

        // Per-ID allowDirtyIds: authorizing ONLY dirty_untracked_id MUST remove it and SKIP dirty_second_id & unknown_git_id!
        let selective: CleanupResult = serde_json::from_value(
            cleanup(
                &store,
                json!({
                    "action": {
                        "kind": "remove_worktrees",
                        "ids": [&dirty_untracked_id, &dirty_second_id, &unknown_git_id, &working_id],
                        "allowDirtyIds": [&dirty_untracked_id]
                    }
                }),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(selective.removed_items, 1);
        assert_eq!(selective.skipped_items, 3);
        assert!(!wt_root.join(&dirty_untracked_id).exists());
        assert!(wt_root.join(&dirty_second_id).exists());
        assert!(wt_root.join(&unknown_git_id).exists());
        assert!(wt_root.join(&working_id).exists());

        // Verify archived_sessions returns only archived non-working targets directly.
        let archived: ArchivedSessionsOutput =
            serde_json::from_value(archived_sessions(&store, json!({})).await.unwrap()).unwrap();
        assert_eq!(archived.items.len(), 1);
        assert_eq!(archived.items[0].session_id, "s-arch");
        assert_eq!(archived.items[0].revision, 3);

        // Verify updates cache predicate strictly excludes .part and hidden files.
        let upd_dir = tempfile::tempdir().unwrap();
        fs::write(
            upd_dir.path().join(".maka-update-abc.part"),
            vec![0u8; 4096],
        )
        .unwrap();
        fs::write(upd_dir.path().join("download.part"), vec![0u8; 4096]).unwrap();
        fs::write(upd_dir.path().join("maka-0.3.0.dmg"), vec![1u8; 8192]).unwrap();
        let (upd_bytes, upd_files) = scan_updates_cache(upd_dir.path());
        assert_eq!(upd_files, 1);
        assert_eq!(upd_bytes, 8192);

        store.close().await.unwrap();
    }

    #[tokio::test]
    async fn worktrees_protect_derived_session_users_and_creation_window_and_effective_revision() {
        let (_dir, store) = open_agent_root().await;
        let root_path = store.owned_root().unwrap().canonical_path().to_owned();
        let wt_root = root_path.join("subagent-worktrees");

        let shared_wt_id = "7".repeat(64);
        let creating_wt_id = "8".repeat(64);
        init_git_repo(&wt_root.join(&shared_wt_id).join("worktree"));
        init_git_repo(&wt_root.join(&creating_wt_id).join("worktree"));

        let binding_uuid = "11111111-2222-3333-4444-555555555555".to_owned();
        let wt_dir_str = wt_root
            .join(&shared_wt_id)
            .join("worktree")
            .display()
            .to_string();

        struct SeedDerivedAndRelocated {
            binding_uuid: String,
            shared_wt_id: String,
            wt_dir_str: String,
        }
        impl Statement for SeedDerivedAndRelocated {
            type Value = ();
            type Output = ();
            fn execute(&self, tx: &rusqlite::Connection) -> Result<Prepared<()>, StoreError> {
                // Binding relocated twice: metadata_epoch = 2, workspace points to shared_wt_id!
                let ws_json = serde_json::to_string(&json!({
                    "path": self.wt_dir_str,
                    "worktree": {
                        "id": self.shared_wt_id,
                        "source": "/repo/source",
                        "base_commit": "0".repeat(40),
                        "common_dir": "/repo/source/.git",
                        "directory": self.wt_dir_str,
                    }
                }))
                .unwrap();
                tx.execute(
                    "INSERT INTO workspace_bindings(id, owner_scope, selection_digest, workspace_json, permission_epoch, metadata_epoch)
                     VALUES(?1, 'scope', 'digest', ?2, 0, 5)",
                    rusqlite::params![&self.binding_uuid, &ws_json],
                )?;

                // Session A (archived, idle, local revision 3, bound at epoch 1 -> effective rev = 3 + (5 - 1) = 7!)
                let cfg_a = serde_json::to_string(&json!({
                    "title": "Creator Session A",
                    "workspace": {
                        "id": self.binding_uuid,
                        "permissionEpochAtAttach": 0,
                        "metadataEpochAtAttach": 1
                    }
                }))
                .unwrap();
                // Session B (derived from A's workspace, actively running!)
                let cfg_b = serde_json::to_string(&json!({
                    "title": "Derived Session B",
                    "workspace": {
                        "id": self.binding_uuid,
                        "permissionEpochAtAttach": 0,
                        "metadataEpochAtAttach": 1
                    }
                }))
                .unwrap();
                tx.execute(
                    "INSERT INTO session_control(id, fingerprint, revision, created_at, updated_at, archived, configuration)
                     VALUES('s-creator-a', 'fp-a', 3, 1000, 2000, 1, ?1)",
                    [&cfg_a],
                )?;
                tx.execute(
                    "INSERT INTO session_control(id, fingerprint, revision, created_at, updated_at, archived, configuration)
                     VALUES('s-derived-b', 'fp-b', 1, 1000, 2500, 0, ?1)",
                    [&cfg_b],
                )?;
                // Mark derived Session B as actively running!
                tx.execute(
                    "INSERT INTO contents(id, content_sha256, payload) VALUES(10, 'sha-b', CAST('{}' AS BLOB))",
                    [],
                )?;
                tx.execute(
                    "INSERT INTO agent_run_specs(run, schema_version, owner, session, spec_content_id)
                     VALUES('run-b', 1, 'owner', 's-derived-b', 10)",
                    [],
                )?;
                tx.execute(
                    "INSERT INTO agent_runs(
                         run, schema_version, owner, session, admission_sequence, local,
                         revision, control_version, stopped, terminal, tokens, retries,
                         cancelled_by_risk, replans
                     ) VALUES('run-b', 1, 'owner', 's-derived-b', 1, 1, 1, 1, 0, NULL, 0, 0, 0, '[]')",
                    [],
                )?;
                // Also mark an in-flight session creation (ready = 0) for creating_wt_id!
                tx.execute(
                    "INSERT INTO session_creations(session_id, creation_id, fingerprint, ready, visible)
                     VALUES('s-creating', 'op-create', 'fp-create', 0, 0)",
                    [],
                )?;
                Ok(Prepared {
                    value: (),
                    changed: true,
                    notification: Notification::default(),
                })
            }
            fn committed(_: ()) {}
            fn isolated_rejection(_: &StoreError) -> bool {
                false
            }
        }

        let writer = store.data_writer().unwrap();
        writer
            .write(SeedDerivedAndRelocated {
                binding_uuid,
                shared_wt_id: shared_wt_id.clone(),
                wt_dir_str,
            })
            .await
            .unwrap();

        // Creator A owns the durable allocation in maka.agent.api; s-creating owns creating_wt_id.
        let ns = Namespace::new(AGENT_WORKTREE_NAMESPACE_PACKAGE, PluginScope::Profile).unwrap();
        let make_alloc = |session: &str, id: &str| {
            json!({
                "session": session,
                "fingerprint": "f".repeat(64),
                "path": "/repo/source",
                "identity": {},
                "binding": {
                    "id": id,
                    "source": "/repo/source",
                    "base_commit": "0".repeat(40),
                    "common_dir": "/repo/source/.git",
                    "directory": wt_root.join(id).join("worktree"),
                }
            })
        };
        store
            .plugin_data_batch(
                &ns,
                vec![
                    Mutation {
                        key: "s-creator-a:worktree".into(),
                        expected_revision: None,
                        data: Data::Present(make_alloc("s-creator-a", &shared_wt_id)),
                    },
                    Mutation {
                        key: "s-creating:worktree".into(),
                        expected_revision: None,
                        data: Data::Present(make_alloc("s-creating", &creating_wt_id)),
                    },
                ],
            )
            .await
            .unwrap();

        // Hold real shared WorktreePin for creating_wt_id (simulating in-flight isolated_workspace).
        let _creating_pin = store.pin_worktree_shared(&creating_wt_id).await.unwrap();

        // 1. Even though creator A is archived & idle, derived session B is running in shared_wt_id,
        //    so shared_wt_id MUST be Working & non-removable! And creating_wt_id MUST be Working!
        let wt_page: WorktreesPage =
            serde_json::from_value(worktrees(&store, json!({})).await.unwrap()).unwrap();
        let by_id: HashMap<&str, &WorktreeItem> =
            wt_page.items.iter().map(|i| (i.id.as_str(), i)).collect();
        assert_eq!(by_id[shared_wt_id.as_str()].status, WorktreeStatus::Working);
        assert!(!by_id[shared_wt_id.as_str()].removable);
        assert_eq!(
            by_id[creating_wt_id.as_str()].status,
            WorktreeStatus::Working
        );
        assert!(!by_id[creating_wt_id.as_str()].removable);

        // Attempting manual removal on either MUST skip both and delete ZERO directories!
        let attempt: CleanupResult = serde_json::from_value(
            cleanup(
                &store,
                json!({
                    "action": {
                        "kind": "remove_worktrees",
                        "ids": [&shared_wt_id, &creating_wt_id],
                        "allowDirtyIds": [&shared_wt_id, &creating_wt_id]
                    }
                }),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(attempt.removed_items, 0);
        assert_eq!(attempt.skipped_items, 2);
        assert!(wt_root.join(&shared_wt_id).exists());
        assert!(wt_root.join(&creating_wt_id).exists());

        // 2. Verify effective revision includes workspace binding metadata_epoch delta (3 + (5 - 1) = 7)!
        let sess_page: SessionsPage = serde_json::from_value(
            sessions(&store, json!({ "filter": "archived" }))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(sess_page.items.len(), 1);
        assert_eq!(sess_page.items[0].session_id, "s-creator-a");
        assert_eq!(sess_page.items[0].revision, 7);

        let archived: ArchivedSessionsOutput =
            serde_json::from_value(archived_sessions(&store, json!({})).await.unwrap()).unwrap();
        assert_eq!(archived.items.len(), 1);
        assert_eq!(archived.items[0].session_id, "s-creator-a");
        assert_eq!(archived.items[0].revision, 7);

        drop(_creating_pin);
        store.close().await.unwrap();
    }

    #[tokio::test]
    async fn worktrees_interleaving_reuse_gitignored_files_self_operation_and_write_generation() {
        let (_dir, store) = open_agent_root().await;
        let root_path = store.owned_root().unwrap().canonical_path().to_owned();
        let wt_root = root_path.join("subagent-worktrees");

        let reused_id = "a".repeat(64);
        let ignored_id = "b".repeat(64);
        let true_orphan_id = "c".repeat(64);
        init_git_repo(&wt_root.join(&reused_id).join("worktree"));
        init_git_repo(&wt_root.join(&ignored_id).join("worktree"));
        init_git_repo(&wt_root.join(&true_orphan_id).join("worktree"));

        // Put a gitignored .env.local inside ignored_id's checkout!
        let ignored_wt = wt_root.join(&ignored_id).join("worktree");
        fs::write(
            ignored_wt.join(".gitignore"),
            ".env.local
",
        )
        .unwrap();
        for args in [
            &["add", ".gitignore"][..],
            &["commit", "-q", "-m", "ignore env"][..],
        ] {
            assert!(
                std::process::Command::new("git")
                    .arg("-C")
                    .arg(&ignored_wt)
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        fs::write(
            ignored_wt.join(".env.local"),
            "SECRET_KEY=only-copy
",
        )
        .unwrap();

        // Seed Session A (creator of reused_id), initially retiring (completed = 0),
        // PLUS an unresolved application_operations row (simulating storageCleanup's own journal row!).
        struct SeedInterleaving;
        impl Statement for SeedInterleaving {
            type Value = ();
            type Output = ();
            fn execute(&self, tx: &rusqlite::Connection) -> Result<Prepared<()>, StoreError> {
                tx.execute(
                    r#"INSERT INTO session_control(id, fingerprint, revision, created_at, updated_at, archived, configuration)
                       VALUES('s-retiring-a', 'fp-ra', 1, 1000, 2000, 0, '{"title":"Session A"}')"#,
                    [],
                )?;
                tx.execute(
                    r#"INSERT INTO session_control(id, fingerprint, revision, created_at, updated_at, archived, configuration)
                       VALUES('s-cache-probe', 'fp-cp', 1, 1000, 2000, 0, '{"title":"Cache Probe"}')"#,
                    [],
                )?;
                tx.execute(
                    "INSERT INTO session_retirements(session_id, remove_session, completed)
                     VALUES('s-retiring-a', 1, 0)",
                    [],
                )?;
                tx.execute(
                    "INSERT INTO application_operation_contracts(digest, contract_json)
                     VALUES('contract-digest', '{}')",
                    [],
                )?;
                tx.execute(
                    r#"INSERT INTO application_operations(deployment, namespace, operation, source_revision, request_json, outcome_json, cleanup_json, contract_digest)
                       VALUES('dep', 'ns', 'op-self-cleanup', 1, '{}', '{"kind":"unresolved"}', '{}', 'contract-digest')"#,
                    [],
                )?;
                Ok(Prepared {
                    value: (),
                    changed: true,
                    notification: Notification::default(),
                })
            }
            fn committed(_: ()) {}
            fn isolated_rejection(_: &StoreError) -> bool {
                false
            }
        }
        let writer = store.data_writer().unwrap();
        writer.write(SeedInterleaving).await.unwrap();

        let ns = Namespace::new(AGENT_WORKTREE_NAMESPACE_PACKAGE, PluginScope::Profile).unwrap();
        store
            .plugin_data_batch(
                &ns,
                vec![Mutation {
                    key: "s-retiring-a:worktree".into(),
                    expected_revision: None,
                    data: Data::Present(json!({
                        "session": "s-retiring-a",
                        "fingerprint": "f".repeat(64),
                        "path": "/repo/source",
                        "identity": {},
                        "binding": {
                            "id": reused_id,
                            "source": "/repo/source",
                            "base_commit": "0".repeat(40),
                            "common_dir": "/repo/source/.git",
                            "directory": wt_root.join(&reused_id).join("worktree"),
                        }
                    })),
                }],
            )
            .await
            .unwrap();

        // Populate summary cache while s-retiring-a has completed = 0!
        let ov_before: StorageOverview =
            serde_json::from_value(overview(&store, json!({})).await.unwrap()).unwrap();
        let gen_before = store.write_generation();

        // 1. Interleaving: B selects A's workspace and acquires WorktreePin BEFORE B commits,
        //    and meanwhile A finishes permanent retirement (UPDATE session_retirements SET completed = 1)!
        let b_reuse_pin = store.pin_worktree_shared(&reused_id).await.unwrap();
        struct CompleteRetirement;
        impl Statement for CompleteRetirement {
            type Value = ();
            type Output = ();
            fn execute(&self, tx: &rusqlite::Connection) -> Result<Prepared<()>, StoreError> {
                tx.execute(
                    "UPDATE session_retirements SET completed = 1 WHERE session_id = 's-retiring-a'",
                    [],
                )?;
                tx.execute(
                    "UPDATE session_control SET archived = 1 WHERE id = 's-cache-probe'",
                    [],
                )?;
                Ok(Prepared {
                    value: (),
                    changed: true,
                    notification: Notification::default(),
                })
            }
            fn committed(_: ()) {}
            fn isolated_rejection(_: &StoreError) -> bool {
                false
            }
        }
        writer.write(CompleteRetirement).await.unwrap();
        assert!(
            store.write_generation() > gen_before,
            "UPDATE session_retirements SET completed = 1 MUST bump write_generation"
        );
        // Overview must reflect fresh state (not stale cache) immediately without any table-scan fingerprint.
        let ov_after: StorageOverview =
            serde_json::from_value(overview(&store, json!({})).await.unwrap()).unwrap();
        let archived_before = ov_before
            .categories
            .iter()
            .find(|c| c.id == CategoryId::Conversations)
            .unwrap()
            .secondary_count;
        let archived_after = ov_after
            .categories
            .iter()
            .find(|c| c.id == CategoryId::Conversations)
            .unwrap()
            .secondary_count;
        assert_eq!(archived_before, 0);
        assert_eq!(archived_after, 1);

        // 2. Inspect worktrees:
        //    - reused_id MUST be Working & non-removable while B holds pin (even though A is now retired!)
        //    - ignored_id MUST be Orphan + Dirty (because of gitignored .env.local!)
        //    - true_orphan_id MUST be Orphan + Clean (NOT blocked by the unresolved application_operations row!)
        let wt_page: WorktreesPage =
            serde_json::from_value(worktrees(&store, json!({})).await.unwrap()).unwrap();
        let by_id: HashMap<&str, &WorktreeItem> =
            wt_page.items.iter().map(|i| (i.id.as_str(), i)).collect();
        assert_eq!(by_id[reused_id.as_str()].status, WorktreeStatus::Working);
        assert!(!by_id[reused_id.as_str()].removable);
        assert_eq!(by_id[ignored_id.as_str()].status, WorktreeStatus::Orphan);
        assert_eq!(
            by_id[ignored_id.as_str()].git_state,
            WorktreeGitState::Dirty
        );
        assert_eq!(
            by_id[true_orphan_id.as_str()].status,
            WorktreeStatus::Orphan
        );
        assert_eq!(
            by_id[true_orphan_id.as_str()].git_state,
            WorktreeGitState::Clean
        );

        // 3. ReclaimSafe { CleanWorktrees } MUST delete ONLY true_orphan_id, preserving BOTH
        //    reused_id (held by B's pre-commit pin!) and ignored_id (contains .env.local)!
        let safe_res: CleanupResult = serde_json::from_value(
            cleanup(
                &store,
                json!({
                    "action": {
                        "kind": "reclaim_safe",
                        "targets": ["clean_worktrees"]
                    }
                }),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(safe_res.removed_items, 1);
        assert!(!wt_root.join(&true_orphan_id).exists());
        assert!(
            wt_root.join(&reused_id).exists(),
            "reused_id must survive while B holds pre-commit WorktreePin"
        );
        assert!(
            wt_root.join(&ignored_id).exists(),
            "ignored_id with .env.local must NOT be silently deleted by safe reclaim"
        );

        // 4. Explicit manual removal on reused_id while B holds pin MUST skip it;
        //    explicit per-ID allowDirtyIds on ignored_id MUST remove it.
        let manual_res: CleanupResult = serde_json::from_value(
            cleanup(
                &store,
                json!({
                    "action": {
                        "kind": "remove_worktrees",
                        "ids": [&reused_id, &ignored_id],
                        "allowDirtyIds": [&reused_id, &ignored_id]
                    }
                }),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(manual_res.removed_items, 1);
        assert_eq!(manual_res.skipped_items, 1);
        assert!(wt_root.join(&reused_id).exists());
        assert!(!wt_root.join(&ignored_id).exists());

        drop(b_reuse_pin);
        store.close().await.unwrap();
    }

    #[tokio::test]
    async fn worktrees_enforce_canonical_id_contract_preserve_external_git_admin_and_batch_cleanup()
    {
        let (dir, store) = open_agent_root().await;
        let root_path = store.owned_root().unwrap().canonical_path().to_owned();
        let wt_root = root_path.join("subagent-worktrees");

        let live_id = "a".repeat(64);
        let live_alias_upper = "A".repeat(64);
        let copied_orphan_id = "b".repeat(64);
        let batch_1_id = "c".repeat(64);
        let batch_2_id = "d".repeat(64);
        let batch_pinned_id = "e".repeat(64);
        let non_canonical_dir = "not-a-64-char-hex-id";

        // 1. Create a real source git repo and a real git worktree admin directory for live_id.
        let src_repo = dir.path().join("source-repo");
        init_git_repo(&src_repo);
        let live_checkout = wt_root.join(&live_id).join("worktree");
        fs::create_dir_all(wt_root.join(&live_id)).unwrap();
        let add_status = std::process::Command::new("git")
            .arg("-C")
            .arg(&src_repo)
            .args([
                "worktree",
                "add",
                "-b",
                "maka-live-test",
                live_checkout.to_str().unwrap(),
            ])
            .status()
            .unwrap();
        assert!(add_status.success());

        // Discover the real external git admin dir under source-repo/.git/worktrees/...
        let git_dir_out = std::process::Command::new("git")
            .arg("-C")
            .arg(&live_checkout)
            .args(["rev-parse", "--git-dir"])
            .output()
            .unwrap();
        assert!(git_dir_out.status.success());
        let live_admin_dir = PathBuf::from(String::from_utf8_lossy(&git_dir_out.stdout).trim());
        assert!(live_admin_dir.join("HEAD").is_file());
        fs::write(live_admin_dir.join("locked"), b"active session lock").unwrap();

        // 2. Create an untracked canonical-ID copy whose worktree/.git points at live_id's admin dir!
        let copied_checkout = wt_root.join(&copied_orphan_id).join("worktree");
        fs::create_dir_all(&copied_checkout).unwrap();
        fs::write(
            copied_checkout.join(".git"),
            format!(
                "gitdir: {}
",
                live_admin_dir.display()
            ),
        )
        .unwrap();
        fs::copy(
            live_checkout.join("README.md"),
            copied_checkout.join("README.md"),
        )
        .unwrap();

        // 3. Create clean batch orphans, a pinned worktree, and a non-canonical directory.
        init_git_repo(&wt_root.join(&batch_1_id).join("worktree"));
        init_git_repo(&wt_root.join(&batch_2_id).join("worktree"));
        init_git_repo(&wt_root.join(&batch_pinned_id).join("worktree"));
        init_git_repo(&wt_root.join(non_canonical_dir).join("worktree"));

        // Register a live session bound to live_id.
        struct SeedLiveSession {
            wt_dir: String,
        }
        impl Statement for SeedLiveSession {
            type Value = ();
            type Output = ();
            fn execute(&self, tx: &rusqlite::Connection) -> Result<Prepared<()>, StoreError> {
                let config = json!({
                    "title": "Live Session",
                    "workspace": {
                        "path": self.wt_dir,
                        "worktree": {
                            "directory": self.wt_dir
                        }
                    }
                })
                .to_string();
                tx.execute(
                    "INSERT INTO session_control(id, fingerprint, revision, created_at, updated_at, archived, configuration)
                     VALUES('s-live', 'fp-live', 1, 1000, 2000, 0, ?1)",
                    rusqlite::params![config],
                )?;
                Ok(Prepared {
                    value: (),
                    changed: true,
                    notification: Notification::default(),
                })
            }
            fn committed(_: ()) {}
            fn isolated_rejection(_: &StoreError) -> bool {
                false
            }
        }
        let writer = store.data_writer().unwrap();
        writer
            .write(SeedLiveSession {
                wt_dir: live_checkout.to_string_lossy().into_owned(),
            })
            .await
            .unwrap();

        // 4. Case-alias attack on case-insensitive FS (APFS/NTFS): passing uppercase alias of live_id
        //    MUST be rejected at the canonical WorktreeId boundary and MUST NOT delete live_id!
        let alias_res: CleanupResult = serde_json::from_value(
            cleanup(
                &store,
                json!({
                    "action": {
                        "kind": "remove_worktrees",
                        "ids": [&live_alias_upper, non_canonical_dir],
                        "allowDirtyIds": [&live_alias_upper, non_canonical_dir]
                    }
                }),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(alias_res.removed_items, 0);
        assert_eq!(alias_res.skipped_items, 2);
        assert!(
            live_checkout.exists(),
            "uppercase alias MUST NOT delete live lowercase worktree on case-insensitive FS"
        );
        assert!(
            wt_root.join(non_canonical_dir).exists(),
            "non-canonical directory MUST NOT be deleted"
        );

        // Non-canonical directory is still displayed in worktrees(), but marked non-removable.
        let wt_page: WorktreesPage =
            serde_json::from_value(worktrees(&store, json!({})).await.unwrap()).unwrap();
        let non_canon = wt_page
            .items
            .iter()
            .find(|item| item.id == non_canonical_dir)
            .expect("non-canonical dir should remain visible for user inspection");
        assert!(!non_canon.removable);

        // 5. Batch cleanup removes copied_orphan_id, batch_1_id, batch_2_id in one batch,
        //    skips batch_pinned_id (held by shared pin), and NEVER deletes live_id's external git admin!
        let _pin = store.pin_worktree_shared(&batch_pinned_id).await.unwrap();
        let batch_res: CleanupResult = serde_json::from_value(
            cleanup(
                &store,
                json!({
                    "action": {
                        "kind": "remove_worktrees",
                        "ids": [&copied_orphan_id, &batch_1_id, &batch_2_id, &batch_pinned_id, &live_id],
                        "allowDirtyIds": [&copied_orphan_id]
                    }
                }),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(batch_res.removed_items, 3);
        assert_eq!(batch_res.skipped_items, 2);
        assert!(!wt_root.join(&copied_orphan_id).exists());
        assert!(!wt_root.join(&batch_1_id).exists());
        assert!(!wt_root.join(&batch_2_id).exists());
        assert!(wt_root.join(&batch_pinned_id).exists());
        assert!(live_checkout.exists());
        assert!(
            live_admin_dir.join("HEAD").is_file(),
            "untracked copy deletion MUST NOT delete external git admin metadata"
        );
        assert!(
            live_admin_dir.join("locked").is_file(),
            "untracked copy deletion MUST NOT delete external git admin lock file"
        );

        drop(_pin);
        store.close().await.unwrap();
    }

    #[tokio::test]
    async fn reclaim_safe_preserves_worktrees_with_skip_worktree_or_assume_unchanged_edits() {
        let (dir, store) = open_agent_root().await;
        let root_path = store.owned_root().unwrap().canonical_path().to_owned();
        let wt_root = root_path.join("subagent-worktrees");

        // Build a real source repo with a tracked local.conf file.
        let src_repo = dir.path().join("flag-source-repo");
        init_git_repo(&src_repo);
        fs::write(
            src_repo.join("local.conf"),
            "mode=default
",
        )
        .unwrap();
        for args in [
            vec!["add", "local.conf"],
            vec!["commit", "-m", "add local.conf"],
        ] {
            let status = std::process::Command::new("git")
                .arg("-C")
                .arg(&src_repo)
                .args(&args)
                .status()
                .unwrap();
            assert!(status.success());
        }

        let skip_wt_id = "2".repeat(64);
        let assume_wt_id = "3".repeat(64);
        let skip_checkout = wt_root.join(&skip_wt_id).join("worktree");
        let assume_checkout = wt_root.join(&assume_wt_id).join("worktree");
        fs::create_dir_all(wt_root.join(&skip_wt_id)).unwrap();
        fs::create_dir_all(wt_root.join(&assume_wt_id)).unwrap();

        for (branch, checkout, flag, edited_content) in [
            (
                "maka-skip-wt",
                &skip_checkout,
                "--skip-worktree",
                "mode=skip-worktree-secret
",
            ),
            (
                "maka-assume-wt",
                &assume_checkout,
                "--assume-unchanged",
                "mode=assume-unchanged-secret
",
            ),
        ] {
            let add_status = std::process::Command::new("git")
                .arg("-C")
                .arg(&src_repo)
                .args(["worktree", "add", "-b", branch, checkout.to_str().unwrap()])
                .status()
                .unwrap();
            assert!(add_status.success());

            let flag_status = std::process::Command::new("git")
                .arg("-C")
                .arg(checkout)
                .args(["update-index", flag, "local.conf"])
                .status()
                .unwrap();
            assert!(flag_status.success());

            fs::write(checkout.join("local.conf"), edited_content).unwrap();
        }

        // Both orphan worktrees MUST be reported as Unknown (never Clean) and excluded from safe reclaim.
        let wt_page: WorktreesPage =
            serde_json::from_value(worktrees(&store, json!({})).await.unwrap()).unwrap();
        let by_id: HashMap<&str, &WorktreeItem> =
            wt_page.items.iter().map(|i| (i.id.as_str(), i)).collect();
        assert_eq!(
            by_id[skip_wt_id.as_str()].git_state,
            WorktreeGitState::Unknown
        );
        assert_eq!(
            by_id[assume_wt_id.as_str()].git_state,
            WorktreeGitState::Unknown
        );
        assert_eq!(wt_page.clean_reclaimable_bytes, 0);

        // ReclaimSafe { CleanWorktrees } MUST NOT delete either worktree or lose the edited local.conf!
        let safe_res: CleanupResult = serde_json::from_value(
            cleanup(
                &store,
                json!({
                    "action": {
                        "kind": "reclaim_safe",
                        "targets": ["clean_worktrees"]
                    }
                }),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(safe_res.removed_items, 0);
        assert_eq!(
            fs::read_to_string(skip_checkout.join("local.conf")).unwrap(),
            "mode=skip-worktree-secret
"
        );
        assert_eq!(
            fs::read_to_string(assume_checkout.join("local.conf")).unwrap(),
            "mode=assume-unchanged-secret
"
        );

        // Verify the read-only check did not clear the user's index flags.
        let skip_ls = std::process::Command::new("git")
            .arg("-C")
            .arg(&skip_checkout)
            .args(["ls-files", "-v", "local.conf"])
            .output()
            .unwrap();
        assert!(String::from_utf8_lossy(&skip_ls.stdout).starts_with("S "));
        let assume_ls = std::process::Command::new("git")
            .arg("-C")
            .arg(&assume_checkout)
            .args(["ls-files", "-v", "local.conf"])
            .output()
            .unwrap();
        assert!(String::from_utf8_lossy(&assume_ls.stdout).starts_with("h "));

        // Explicit per-ID allowDirtyIds confirmation still removes them when the user opts in.
        let manual_res: CleanupResult = serde_json::from_value(
            cleanup(
                &store,
                json!({
                    "action": {
                        "kind": "remove_worktrees",
                        "ids": [&skip_wt_id, &assume_wt_id],
                        "allowDirtyIds": [&skip_wt_id, &assume_wt_id]
                    }
                }),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(manual_res.removed_items, 2);
        assert!(!wt_root.join(&skip_wt_id).exists());
        assert!(!wt_root.join(&assume_wt_id).exists());

        store.close().await.unwrap();
    }

    #[tokio::test]
    async fn reclaim_safe_preserves_submodule_gitignored_files_and_non_dir_checkout_matches_list() {
        let (dir, store) = open_agent_root().await;
        let root_path = store.owned_root().unwrap().canonical_path().to_owned();
        let wt_root = root_path.join("subagent-worktrees");

        // 1. Create a real submodule repo + parent repo + linked orphan worktree with committed submodule `lib`.
        let sub_repo = dir.path().join("sub-lib-repo");
        init_git_repo(&sub_repo);
        fs::write(sub_repo.join(".gitignore"), ".env.local\n").unwrap();
        for args in [
            vec!["add", ".gitignore"],
            vec!["commit", "-m", "ignore local env"],
        ] {
            let status = std::process::Command::new("git")
                .arg("-C")
                .arg(&sub_repo)
                .args(&args)
                .status()
                .unwrap();
            assert!(status.success());
        }

        let parent_repo = dir.path().join("parent-sub-repo");
        init_git_repo(&parent_repo);

        let sub_wt_id = "4".repeat(64);
        let sub_checkout = wt_root.join(&sub_wt_id).join("worktree");
        fs::create_dir_all(wt_root.join(&sub_wt_id)).unwrap();
        let add_wt = std::process::Command::new("git")
            .arg("-C")
            .arg(&parent_repo)
            .args([
                "worktree",
                "add",
                "-b",
                "maka-sub-wt",
                sub_checkout.to_str().unwrap(),
            ])
            .status()
            .unwrap();
        assert!(add_wt.success());

        let add_sub = std::process::Command::new("git")
            .arg("-C")
            .arg(&sub_checkout)
            .args([
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                sub_repo.to_str().unwrap(),
                "lib",
            ])
            .status()
            .unwrap();
        assert!(add_sub.success());
        let commit_sub = std::process::Command::new("git")
            .arg("-C")
            .arg(&sub_checkout)
            .args(["commit", "-m", "add lib submodule"])
            .status()
            .unwrap();
        assert!(commit_sub.success());

        // Put a gitignored .env.local inside the submodule (parent `git status` is empty!).
        fs::write(
            sub_checkout.join("lib/.env.local"),
            "API_KEY=submodule-secret\n",
        )
        .unwrap();

        // 2. Create an orphan allocation whose `worktree` entry is a regular file (not a directory).
        let file_wt_id = "5".repeat(64);
        fs::create_dir_all(wt_root.join(&file_wt_id)).unwrap();
        fs::write(wt_root.join(&file_wt_id).join("worktree"), b"not-a-dir").unwrap();

        // Both MUST appear as Unknown in the worktrees listing (matching deletion boundary!).
        let wt_page: WorktreesPage =
            serde_json::from_value(worktrees(&store, json!({})).await.unwrap()).unwrap();
        let by_id: HashMap<&str, &WorktreeItem> =
            wt_page.items.iter().map(|i| (i.id.as_str(), i)).collect();
        assert_eq!(
            by_id[sub_wt_id.as_str()].git_state,
            WorktreeGitState::Unknown
        );
        assert_eq!(
            by_id[file_wt_id.as_str()].git_state,
            WorktreeGitState::Unknown
        );
        assert_eq!(wt_page.clean_reclaimable_bytes, 0);

        // ReclaimSafe { CleanWorktrees } MUST preserve lib/.env.local and the non-dir worktree!
        let safe_res: CleanupResult = serde_json::from_value(
            cleanup(
                &store,
                json!({
                    "action": {
                        "kind": "reclaim_safe",
                        "targets": ["clean_worktrees"]
                    }
                }),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(safe_res.removed_items, 0);
        assert_eq!(
            fs::read_to_string(sub_checkout.join("lib/.env.local")).unwrap(),
            "API_KEY=submodule-secret\n"
        );
        assert!(wt_root.join(&file_wt_id).join("worktree").is_file());

        // Explicit per-ID allowDirtyIds removes both (since list now reports Unknown so UI sends allowDirtyIds).
        let manual_res: CleanupResult = serde_json::from_value(
            cleanup(
                &store,
                json!({
                    "action": {
                        "kind": "remove_worktrees",
                        "ids": [&sub_wt_id, &file_wt_id],
                        "allowDirtyIds": [&sub_wt_id, &file_wt_id]
                    }
                }),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(manual_res.removed_items, 2);
        assert!(!wt_root.join(&sub_wt_id).exists());
        assert!(!wt_root.join(&file_wt_id).exists());

        store.close().await.unwrap();
    }

    #[tokio::test]
    async fn persisted_baseline_advances_incrementally_and_rebuilds_on_deletions() {
        let (_dir, store) = open_agent_root().await;
        let root_path = store.owned_root().unwrap().canonical_path().to_owned();
        let root_id = store.owned_root().unwrap().root_id().to_owned();
        let writer = store.data_writer().unwrap();

        struct SeedInitial;
        impl Statement for SeedInitial {
            type Value = ();
            type Output = ();
            fn execute(&self, tx: &rusqlite::Connection) -> Result<Prepared<()>, StoreError> {
                let payload = format!(r#"{{"pad":"{}"}}"#, "x".repeat(4086));
                assert_eq!(payload.len(), 4096);
                tx.execute(
                    "INSERT INTO contents(id, content_sha256, payload, encoding)
                     VALUES(1, 'sha-inc-1', CAST(?1 AS BLOB), 0)",
                    rusqlite::params![payload],
                )?;
                tx.execute(
                    r#"INSERT INTO session_control(id, fingerprint, revision, created_at, updated_at, archived, configuration)
                       VALUES('s-1', 'fp-1', 1, 1000, 2000, 0, '{"title":"One"}')"#,
                    [],
                )?;
                tx.execute(
                    "INSERT INTO agent_run_specs(run, schema_version, owner, session, spec_content_id)
                     VALUES('r-1', 1, 'maka.agent', 's-1', 1)",
                    [],
                )?;
                Ok(Prepared {
                    value: (),
                    changed: true,
                    notification: Notification::default(),
                })
            }
            fn committed(_: ()) {}
            fn isolated_rejection(_: &StoreError) -> bool {
                false
            }
        }
        writer.write(SeedInitial).await.unwrap();

        // 1. First overview builds baseline and persists .storage-stats-cache-v1.json on disk.
        let ov1: StorageOverview =
            serde_json::from_value(overview(&store, json!({})).await.unwrap()).unwrap();
        let s1_page: SessionsPage =
            serde_json::from_value(sessions(&store, json!({})).await.unwrap()).unwrap();
        assert_eq!(s1_page.items.len(), 1);
        assert_eq!(s1_page.items[0].reclaimable_bytes, 4096);
        assert!(ov1.details.dbstat_available);

        // Give the background disk persistence task a brief moment to write the cache file.
        for _ in 0..40 {
            if root_path.join(DISK_CACHE_FILE).is_file() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(
            root_path.join(DISK_CACHE_FILE).is_file(),
            "persisted cache file should be written to root"
        );

        // 2. Append new content + new session, then clear in-memory cache to force disk reload + O(delta) path.
        struct AppendDelta;
        impl Statement for AppendDelta {
            type Value = ();
            type Output = ();
            fn execute(&self, tx: &rusqlite::Connection) -> Result<Prepared<()>, StoreError> {
                let payload = format!(r#"{{"pad":"{}"}}"#, "y".repeat(8182));
                assert_eq!(payload.len(), 8192);
                tx.execute(
                    "INSERT INTO contents(id, content_sha256, payload, encoding)
                     VALUES(2, 'sha-inc-2', CAST(?1 AS BLOB), 0)",
                    rusqlite::params![payload],
                )?;
                tx.execute(
                    r#"INSERT INTO session_control(id, fingerprint, revision, created_at, updated_at, archived, configuration)
                       VALUES('s-2', 'fp-2', 1, 1000, 3000, 1, '{"title":"Two"}')"#,
                    [],
                )?;
                tx.execute(
                    "INSERT INTO agent_run_specs(run, schema_version, owner, session, spec_content_id)
                     VALUES('r-2', 1, 'maka.agent', 's-2', 2)",
                    [],
                )?;
                Ok(Prepared {
                    value: (),
                    changed: true,
                    notification: Notification::default(),
                })
            }
            fn committed(_: ()) {}
            fn isolated_rejection(_: &StoreError) -> bool {
                false
            }
        }
        writer.write(AppendDelta).await.unwrap();

        // Simulate process restart by resetting in-memory RootCacheState while keeping disk cache intact.
        {
            let cache = cache_for_root(&root_id);
            let mut st = cache.state.lock().unwrap();
            *st = RootCacheState::default();
        }
        let s2_page: SessionsPage =
            serde_json::from_value(sessions(&store, json!({})).await.unwrap()).unwrap();
        assert_eq!(s2_page.items.len(), 2);
        let s2 = s2_page
            .items
            .iter()
            .find(|i| i.session_id == "s-2")
            .unwrap();
        let s1 = s2_page
            .items
            .iter()
            .find(|i| i.session_id == "s-1")
            .unwrap();
        assert_eq!(s2.reclaimable_bytes, 8192);
        assert_eq!(s1.reclaimable_bytes, 4096);

        // 3. Deleting a session MUST trigger sentinel invalidation and exact full rebuild.
        struct RetireS2;
        impl Statement for RetireS2 {
            type Value = ();
            type Output = ();
            fn execute(&self, tx: &rusqlite::Connection) -> Result<Prepared<()>, StoreError> {
                tx.execute(
                    "INSERT INTO session_retirements(session_id, remove_session, completed)
                     VALUES('s-2', 1, 1)",
                    [],
                )?;
                Ok(Prepared {
                    value: (),
                    changed: true,
                    notification: Notification::default(),
                })
            }
            fn committed(_: ()) {}
            fn isolated_rejection(_: &StoreError) -> bool {
                false
            }
        }
        writer.write(RetireS2).await.unwrap();
        let s3_page: SessionsPage =
            serde_json::from_value(sessions(&store, json!({})).await.unwrap()).unwrap();
        assert_eq!(s3_page.items.len(), 1);
        assert_eq!(s3_page.items[0].session_id, "s-1");

        // 4. B2 regression: cross-session reuse of an EXISTING content_id (via agent_artifacts),
        //    payload length UPDATE (recompression), middle content DELETE, and reference DELETE
        //    MUST match full inspect() byte-for-byte!
        struct CrossSessionSharedArtifact;
        impl Statement for CrossSessionSharedArtifact {
            type Value = ();
            type Output = ();
            fn execute(&self, tx: &rusqlite::Connection) -> Result<Prepared<()>, StoreError> {
                tx.execute(
                    r#"INSERT INTO session_control(id, fingerprint, revision, created_at, updated_at, archived, configuration)
                       VALUES('s-3', 'fp-3', 1, 1000, 4000, 0, '{"title":"Three"}')"#,
                    [],
                )?;
                // s-3 publishes an artifact pointing to s-1's EXISTING content_id = 1 (4096 B)!
                tx.execute(
                    r#"INSERT INTO agent_artifacts(session, artifact, owner, record_json, content_id)
                       VALUES('s-3', 'art-shared', 'maka.agent', '{}', 1)"#,
                    [],
                )?;
                Ok(Prepared {
                    value: (),
                    changed: true,
                    notification: Notification::default(),
                })
            }
            fn committed(_: ()) {}
            fn isolated_rejection(_: &StoreError) -> bool {
                false
            }
        }
        writer.write(CrossSessionSharedArtifact).await.unwrap();

        let inc_after_share: SessionsPage =
            serde_json::from_value(sessions(&store, json!({})).await.unwrap()).unwrap();
        let full_after_share = maka_agent_state::storage::inspect(&writer).await.unwrap();
        let inc_s1 = inc_after_share
            .items
            .iter()
            .find(|i| i.session_id == "s-1")
            .unwrap();
        let inc_s3 = inc_after_share
            .items
            .iter()
            .find(|i| i.session_id == "s-3")
            .unwrap();
        assert_eq!(inc_s1.referenced_bytes, 4096);
        assert_eq!(
            inc_s1.reclaimable_bytes, 0,
            "shared existing CID must drop s-1 reclaimable to 0"
        );
        assert_eq!(inc_s3.referenced_bytes, 4096);
        assert_eq!(inc_s3.reclaimable_bytes, 0);
        assert_eq!(inc_s3.artifact_bytes, 4096);
        assert_eq!(inc_s3.artifact_count, 1);
        for full_item in &full_after_share.sessions {
            let inc_item = inc_after_share
                .items
                .iter()
                .find(|i| i.session_id == full_item.session_id)
                .unwrap();
            assert_eq!(inc_item.referenced_bytes, full_item.referenced_bytes);
            assert_eq!(inc_item.reclaimable_bytes, full_item.reclaimable_bytes);
            assert_eq!(inc_item.artifact_bytes, full_item.artifact_bytes);
            assert_eq!(inc_item.artifact_count, full_item.artifact_count);
        }

        // Deleting s-3's artifact reference must trigger RequiresFullRescan and restore s-1 reclaimable to 4096.
        struct DeleteArtifactRef;
        impl Statement for DeleteArtifactRef {
            type Value = ();
            type Output = ();
            fn execute(&self, tx: &rusqlite::Connection) -> Result<Prepared<()>, StoreError> {
                tx.execute("DELETE FROM agent_artifacts WHERE session = 's-3'", [])?;
                Ok(Prepared {
                    value: (),
                    changed: true,
                    notification: Notification::default(),
                })
            }
            fn committed(_: ()) {}
            fn isolated_rejection(_: &StoreError) -> bool {
                false
            }
        }
        writer.write(DeleteArtifactRef).await.unwrap();
        let after_del: SessionsPage =
            serde_json::from_value(sessions(&store, json!({})).await.unwrap()).unwrap();
        let s1_restored = after_del
            .items
            .iter()
            .find(|i| i.session_id == "s-1")
            .unwrap();
        assert_eq!(s1_restored.reclaimable_bytes, 4096);

        // Middle-ID deletion (leaving MIN=1 and MAX=4 unchanged) MUST match full inspect() byte-for-byte.
        struct AddMiddleAndUpper;
        impl Statement for AddMiddleAndUpper {
            type Value = ();
            type Output = ();
            fn execute(&self, tx: &rusqlite::Connection) -> Result<Prepared<()>, StoreError> {
                let p3 = format!(r#"{{"pad":"{}"}}"#, "z".repeat(2038));
                let p4 = format!(r#"{{"pad":"{}"}}"#, "w".repeat(1014));
                tx.execute(
                    "INSERT INTO contents(id, content_sha256, payload, encoding) VALUES(3, 'sha-inc-3', CAST(?1 AS BLOB), 0)",
                    rusqlite::params![p3],
                )?;
                tx.execute(
                    "INSERT INTO contents(id, content_sha256, payload, encoding) VALUES(4, 'sha-inc-4', CAST(?1 AS BLOB), 0)",
                    rusqlite::params![p4],
                )?;
                tx.execute(
                    "INSERT INTO agent_content_pins(run, content_id) VALUES('r-1', 3), ('r-1', 4)",
                    [],
                )?;
                Ok(Prepared {
                    value: (),
                    changed: true,
                    notification: Notification::default(),
                })
            }
            fn committed(_: ()) {}
            fn isolated_rejection(_: &StoreError) -> bool {
                false
            }
        }
        writer.write(AddMiddleAndUpper).await.unwrap();
        let after_mid: SessionsPage =
            serde_json::from_value(sessions(&store, json!({})).await.unwrap()).unwrap();
        assert_eq!(
            after_mid
                .items
                .iter()
                .find(|i| i.session_id == "s-1")
                .unwrap()
                .reclaimable_bytes,
            4096 + 2048 + 1024
        );

        struct DeleteMiddleCid;
        impl Statement for DeleteMiddleCid {
            type Value = ();
            type Output = ();
            fn execute(&self, tx: &rusqlite::Connection) -> Result<Prepared<()>, StoreError> {
                tx.execute(
                    "DELETE FROM agent_content_pins WHERE run = 'r-1' AND content_id = 3",
                    [],
                )?;
                tx.execute("DELETE FROM contents WHERE id = 3", [])?;
                Ok(Prepared {
                    value: (),
                    changed: true,
                    notification: Notification::default(),
                })
            }
            fn committed(_: ()) {}
            fn isolated_rejection(_: &StoreError) -> bool {
                false
            }
        }
        writer.write(DeleteMiddleCid).await.unwrap();
        let after_mid_del: SessionsPage =
            serde_json::from_value(sessions(&store, json!({})).await.unwrap()).unwrap();
        let full_mid_del = maka_agent_state::storage::inspect(&writer).await.unwrap();
        assert_eq!(
            after_mid_del
                .items
                .iter()
                .find(|i| i.session_id == "s-1")
                .unwrap()
                .reclaimable_bytes,
            4096 + 1024
        );
        assert_eq!(
            after_mid_del
                .items
                .iter()
                .find(|i| i.session_id == "s-1")
                .unwrap()
                .reclaimable_bytes,
            full_mid_del
                .sessions
                .iter()
                .find(|i| i.session_id == "s-1")
                .unwrap()
                .reclaimable_bytes
        );

        // 5. I1 regression: cleanup() MUST remove persisted disk cache so restart never reloads stale state.
        let _ = overview(&store, json!({})).await.unwrap();
        for _ in 0..40 {
            if root_path.join(DISK_CACHE_FILE).is_file() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(root_path.join(DISK_CACHE_FILE).is_file());
        let _ = cleanup(&store, json!({ "action": { "kind": "compact_database" } }))
            .await
            .unwrap();
        assert!(
            !root_path.join(DISK_CACHE_FILE).exists(),
            "cleanup() must synchronously delete on-disk storage cache"
        );

        // 6. B2/round-2 regression: ordinary operation completion, cleanup_json update,
        //    and cell notification consumption MUST stay on incremental path (never RequiresFullRescan)
        //    and keep accounting byte-identical to full inspect().
        let _ = sessions(&store, json!({})).await.unwrap();
        let gen_before_op = store.write_generation();

        struct OperationLifecycleAndNotification;
        impl Statement for OperationLifecycleAndNotification {
            type Value = ();
            type Output = ();
            fn execute(&self, tx: &rusqlite::Connection) -> Result<Prepared<()>, StoreError> {
                tx.execute(
                    "INSERT INTO application_operation_contracts(digest, contract_json)
                     VALUES('op-contract-d', '{}')",
                    [],
                )?;
                tx.execute(
                    r#"INSERT INTO application_operations(deployment, namespace, operation, source_revision, request_json, outcome_json, cleanup_json, contract_digest)
                       VALUES('dep-1', 'ns-1', 'op-1', 1, '{}', '{"kind":"unresolved"}', '{}', 'op-contract-d')"#,
                    [],
                )?;
                tx.execute(
                    r#"UPDATE application_operations SET cleanup_json = '{"kind":"confirmed"}'
                       WHERE deployment = 'dep-1' AND namespace = 'ns-1' AND operation = 'op-1'"#,
                    [],
                )?;
                tx.execute(
                    r#"UPDATE application_operations SET outcome_json = '{"kind":"ok"}', outcome_content_id = 4
                       WHERE deployment = 'dep-1' AND namespace = 'ns-1' AND operation = 'op-1'"#,
                    [],
                )?;
                tx.execute(
                    "INSERT INTO agent_cell_notifications(notification, cell, session, run, content_id, queued_fact, queued_sequence)
                     VALUES('notif-1', 'cell-1', 's-1', 'r-1', 1, 'fact-1', 1)",
                    [],
                )?;
                tx.execute(
                    "UPDATE agent_cell_notifications SET consumed_step = 'step-1', consumed_fact = 'fact-2'
                     WHERE notification = 'notif-1'",
                    [],
                )?;
                Ok(Prepared {
                    value: (),
                    changed: true,
                    notification: Notification::default(),
                })
            }
            fn committed(_: ()) {}
            fn isolated_rejection(_: &StoreError) -> bool {
                false
            }
        }
        writer
            .write(OperationLifecycleAndNotification)
            .await
            .unwrap();
        assert!(
            !matches!(
                store.storage_changes_since(gen_before_op),
                StorageChangesSince::RequiresFullRescan { .. }
            ),
            "operation settle, cleanup_json update, and notification consume MUST NOT trigger full rescan"
        );
        let after_op: SessionsPage =
            serde_json::from_value(sessions(&store, json!({})).await.unwrap()).unwrap();
        let full_after_op = maka_agent_state::storage::inspect(&writer).await.unwrap();
        let s1_after_op = after_op
            .items
            .iter()
            .find(|i| i.session_id == "s-1")
            .unwrap();
        let s1_full_op = full_after_op
            .sessions
            .iter()
            .find(|i| i.session_id == "s-1")
            .unwrap();
        // cid=4 (1024 B) is now pinned by application_operations.outcome_content_id -> not reclaimable!
        assert_eq!(s1_after_op.reclaimable_bytes, 4096);
        assert_eq!(s1_after_op.reclaimable_bytes, s1_full_op.reclaimable_bytes);
        assert_eq!(s1_after_op.referenced_bytes, s1_full_op.referenced_bytes);

        // Overwriting an existing store(key, value) via ON CONFLICT DO UPDATE on agent_session_values
        // MUST stay on incremental path (never RequiresFullRescan) and track both old and new CIDs!
        let gen_before_sv = store.write_generation();
        struct SessionValueUpsert {
            cid: i64,
            sha: &'static str,
            len: usize,
        }
        impl Statement for SessionValueUpsert {
            type Value = ();
            type Output = ();
            fn execute(&self, tx: &rusqlite::Connection) -> Result<Prepared<()>, StoreError> {
                let payload = format!(r#"{{"pad":"{}"}}"#, "v".repeat(self.len - 10));
                tx.execute(
                    "INSERT INTO contents(id, content_sha256, payload, encoding) VALUES(?1, ?2, CAST(?3 AS BLOB), 0)",
                    rusqlite::params![self.cid, self.sha, payload],
                )?;
                tx.execute(
                    "INSERT INTO agent_session_values(session, key, value_content_id, fact_id)
                     VALUES('s-1', 'shared-key', ?1, 'fact-sv')
                     ON CONFLICT(session, key) DO UPDATE SET value_content_id = excluded.value_content_id",
                    rusqlite::params![self.cid],
                )?;
                Ok(Prepared {
                    value: (),
                    changed: true,
                    notification: Notification::default(),
                })
            }
            fn committed(_: ()) {}
            fn isolated_rejection(_: &StoreError) -> bool {
                false
            }
        }
        writer
            .write(SessionValueUpsert {
                cid: 5,
                sha: "sha-sv-5",
                len: 512,
            })
            .await
            .unwrap();
        let after_sv1: SessionsPage =
            serde_json::from_value(sessions(&store, json!({})).await.unwrap()).unwrap();
        assert_eq!(
            after_sv1
                .items
                .iter()
                .find(|i| i.session_id == "s-1")
                .unwrap()
                .reclaimable_bytes,
            4096 + 512
        );
        let gen_before_sv2 = store.write_generation();
        writer
            .write(SessionValueUpsert {
                cid: 6,
                sha: "sha-sv-6",
                len: 1536,
            })
            .await
            .unwrap();
        assert!(
            !matches!(
                store.storage_changes_since(gen_before_sv2),
                StorageChangesSince::RequiresFullRescan { .. }
            ),
            "overwriting an existing agent_session_values key MUST NOT trigger full rescan"
        );
        let _ = gen_before_sv;
        let after_sv2: SessionsPage =
            serde_json::from_value(sessions(&store, json!({})).await.unwrap()).unwrap();
        let full_sv2 = maka_agent_state::storage::inspect(&writer).await.unwrap();
        assert_eq!(
            after_sv2
                .items
                .iter()
                .find(|i| i.session_id == "s-1")
                .unwrap()
                .reclaimable_bytes,
            4096 + 1536
        );
        assert_eq!(
            after_sv2
                .items
                .iter()
                .find(|i| i.session_id == "s-1")
                .unwrap()
                .reclaimable_bytes,
            full_sv2
                .sessions
                .iter()
                .find(|i| i.session_id == "s-1")
                .unwrap()
                .reclaimable_bytes
        );

        // 7. I4 regression: dbstat_needs_refresh MUST trigger on bidirectional freelist growth
        //    even when total page_count stays completely unchanged!
        assert!(
            dbstat_needs_refresh(100_000, 0, 100_000, 20_000),
            "freelist jump from 0 to 20,000 pages with unchanged page_count must trigger refresh"
        );
        assert!(!dbstat_needs_refresh(100_000, 100, 100_200, 150));

        // 8. Real close + reopen regression: persisting dbstat cache then closing, mutating,
        //    and reopening RootStore MUST NEVER serve stale agent totals across restart.
        let _ = overview(&store, json!({})).await.unwrap();
        store.close().await.unwrap();

        let namespaces = RootNamespaces {
            ownership: _dir.path().join("owners"),
            control: _dir.path().join("control"),
        };
        let reopened_owner = Arc::new(RootOwner::open(&root_path, &namespaces).unwrap());
        let mut migrations: Vec<Migration> = ROOT_MIGRATIONS.to_vec();
        migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
        migrations.sort_by_key(|m| m.version);
        let reopened = RootStore::open(reopened_owner, &migrations).await.unwrap();
        let reopened_writer = reopened.data_writer().unwrap();

        struct ShareCid1AfterReopen;
        impl Statement for ShareCid1AfterReopen {
            type Value = ();
            type Output = ();
            fn execute(&self, tx: &rusqlite::Connection) -> Result<Prepared<()>, StoreError> {
                tx.execute(
                    r#"INSERT INTO agent_artifacts(session, artifact, owner, record_json, content_id)
                       VALUES('s-3', 'art-reopen', 'maka.agent', '{}', 1)"#,
                    [],
                )?;
                Ok(Prepared {
                    value: (),
                    changed: true,
                    notification: Notification::default(),
                })
            }
            fn committed(_: ()) {}
            fn isolated_rejection(_: &StoreError) -> bool {
                false
            }
        }
        reopened_writer.write(ShareCid1AfterReopen).await.unwrap();
        // Deliberately do NOT clear the process-wide cache: reopening RootStore in the same
        // process must isolate memory cache by instance_id even if write_generation matches!
        let _ = root_id;
        let reopened_page: SessionsPage =
            serde_json::from_value(sessions(&reopened, json!({})).await.unwrap()).unwrap();
        let s1_reopened = reopened_page
            .items
            .iter()
            .find(|i| i.session_id == "s-1")
            .unwrap();
        assert_eq!(
            s1_reopened.reclaimable_bytes, 1536,
            "reopened RootStore must observe newly shared cid=1 (leaving only cid=6=1536 B) rather than stale totals"
        );
        reopened.close().await.unwrap();
    }

    #[tokio::test]
    async fn path_only_workspace_binding_protects_managed_worktree_from_cleanup() {
        let (_dir, store) = open_agent_root().await;
        let root_path = store.owned_root().unwrap().canonical_path().to_owned();
        let wt_root = root_path.join("subagent-worktrees");

        let path_only_wt_id = "6".repeat(64);
        let checkout = wt_root.join(&path_only_wt_id).join("worktree");
        init_git_repo(&checkout);

        // Simulate `maka code` path-only binding: {"path": ".../subagent-worktrees/<id>/worktree"}
        // with NO `worktree` key at all!
        struct SeedPathOnlySession {
            checkout_path: String,
        }
        impl Statement for SeedPathOnlySession {
            type Value = ();
            type Output = ();
            fn execute(&self, tx: &rusqlite::Connection) -> Result<Prepared<()>, StoreError> {
                let ws_json = json!({ "path": self.checkout_path }).to_string();
                let cfg_json = json!({
                    "title": "Code CLI Session",
                    "workspace": {
                        "id": "wb-path-only",
                        "path": self.checkout_path
                    }
                })
                .to_string();
                tx.execute(
                    "INSERT INTO workspace_bindings(id, owner_scope, selection_digest, workspace_json, permission_epoch, metadata_epoch)
                     VALUES('wb-path-only', 'scope', 'digest', ?1, 0, 1)",
                    rusqlite::params![ws_json],
                )?;
                tx.execute(
                    "INSERT INTO session_control(id, fingerprint, revision, created_at, updated_at, archived, configuration)
                     VALUES('s-code-cli', 'fp-code', 1, 1000, 2000, 0, ?1)",
                    rusqlite::params![cfg_json],
                )?;
                Ok(Prepared {
                    value: (),
                    changed: true,
                    notification: Notification::default(),
                })
            }
            fn committed(_: ()) {}
            fn isolated_rejection(_: &StoreError) -> bool {
                false
            }
        }
        let writer = store.data_writer().unwrap();
        writer
            .write(SeedPathOnlySession {
                checkout_path: checkout.to_string_lossy().into_owned(),
            })
            .await
            .unwrap();

        let page: WorktreesPage =
            serde_json::from_value(worktrees(&store, json!({})).await.unwrap()).unwrap();
        let item = page
            .items
            .iter()
            .find(|i| i.id == path_only_wt_id)
            .expect("worktree should be listed");
        assert_eq!(item.status, WorktreeStatus::Idle);
        assert!(
            !item.removable,
            "path-only bound worktree MUST NOT be removable"
        );

        // Neither ReclaimSafe nor explicit remove_worktrees may delete it!
        let safe_res: CleanupResult = serde_json::from_value(
            cleanup(
                &store,
                json!({
                    "action": {
                        "kind": "reclaim_safe",
                        "targets": ["clean_worktrees"]
                    }
                }),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(safe_res.removed_items, 0);
        assert!(checkout.exists());

        let manual_res: CleanupResult = serde_json::from_value(
            cleanup(
                &store,
                json!({
                    "action": {
                        "kind": "remove_worktrees",
                        "ids": [&path_only_wt_id],
                        "allowDirtyIds": [&path_only_wt_id]
                    }
                }),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(manual_res.removed_items, 0);
        assert_eq!(manual_res.skipped_items, 1);
        assert!(checkout.exists());

        store.close().await.unwrap();
    }
}
