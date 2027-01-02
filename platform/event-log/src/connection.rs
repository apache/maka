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

use crate::StoreError;
use async_channel::Sender;
use futures_util::{FutureExt, future::Shared};
use rusqlite::{Connection, OpenFlags};
use std::{
    collections::{BTreeSet, VecDeque},
    future::Future,
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicI32, AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Notify, Semaphore, oneshot, watch};

mod authority;
pub use authority::ConnectionAuthority;
pub(crate) mod custody;
use custody::Custody;
mod stats;
pub use stats::{ConnectionResourceStats, SqliteResourceStats};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// A synchronous, read-only SQL query owned by a trusted native domain.
/// No connection escapes this method. Queries perform no network or external
/// runtime effects. Source materialization may stream immutable bytes into an
/// already-owned temporary prepared backing on this blocking lane; it must not
/// write arbitrary user files or re-enter the writer.
pub trait Query: Send + 'static {
    type Output: Send + 'static;
    fn execute(self, connection: &Connection) -> Result<Self::Output, StoreError>;
}

const WRITE_CAPACITY: usize = 128;
const WAL_PASSIVE_CHECKPOINT_THRESHOLD_PAGES: i32 = 4_000;
const WAL_PASSIVE_CHECKPOINT_RETRY_STRIDE_PAGES: i32 = 1_000;
const WAL_PASSIVE_CHECKPOINT_MAX_STRIDE_PAGES: i32 = 8_000;
const WAL_JOURNAL_SIZE_LIMIT_BYTES: i64 = 67_108_864;
const WAL_CONVERGE_RETRY_INITIAL: Duration = Duration::from_millis(250);
const WAL_CONVERGE_RETRY_MAX: Duration = Duration::from_secs(2);
const WAL_CONSECUTIVE_ERROR_LIMIT: u32 = 3;

const GIB: u64 = 1024 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MemoryTier {
    /// CI runners or hosts/containers with < 12 GiB memory.
    Low,
    /// Mid-sized systems with 12 GiB .. 16 GiB memory.
    Medium,
    /// High-memory desktops/workstations with >= 16 GiB memory.
    High,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MemoryBudget {
    pub(crate) tier: MemoryTier,
    pub(crate) reader_pool_total_kib: usize,
    pub(crate) reader_min_kib: i64,
    pub(crate) reader_max_kib: i64,
    pub(crate) standalone_reader_kib: i64,
    pub(crate) writer_cache_kib: i64,
    pub(crate) pack_cache_max_bytes: usize,
    pub(crate) pack_cache_max_entries: usize,
}

impl MemoryBudget {
    pub(crate) fn for_memory(available_bytes: Option<u64>, is_ci: bool) -> Self {
        let tier = if is_ci {
            MemoryTier::Low
        } else {
            match available_bytes {
                Some(bytes) if bytes >= 16 * GIB => MemoryTier::High,
                Some(bytes) if bytes >= 12 * GIB => MemoryTier::Medium,
                _ => MemoryTier::Low,
            }
        };
        match tier {
            MemoryTier::Low => Self {
                tier,
                reader_pool_total_kib: 64 * 1024,
                reader_min_kib: 8 * 1024,
                reader_max_kib: 16 * 1024,
                standalone_reader_kib: 4 * 1024,
                writer_cache_kib: 16 * 1024,
                pack_cache_max_bytes: 64 * 1024 * 1024,
                pack_cache_max_entries: 128,
            },
            MemoryTier::Medium => Self {
                tier,
                reader_pool_total_kib: 128 * 1024,
                reader_min_kib: 16 * 1024,
                reader_max_kib: 32 * 1024,
                standalone_reader_kib: 8 * 1024,
                writer_cache_kib: 32 * 1024,
                pack_cache_max_bytes: 128 * 1024 * 1024,
                pack_cache_max_entries: 192,
            },
            MemoryTier::High => Self {
                tier,
                reader_pool_total_kib: 192 * 1024,
                reader_min_kib: 16 * 1024,
                reader_max_kib: 32 * 1024,
                standalone_reader_kib: 8 * 1024,
                writer_cache_kib: 32 * 1024,
                pack_cache_max_bytes: 192 * 1024 * 1024,
                pack_cache_max_entries: 256,
            },
        }
    }

    pub(crate) fn pool_reader_cache_kib(self, pool_readers: usize) -> i64 {
        if pool_readers == 0 {
            return self.standalone_reader_kib;
        }
        let per_reader = (self.reader_pool_total_kib / pool_readers) as i64;
        per_reader.clamp(self.reader_min_kib, self.reader_max_kib)
    }
}

#[cfg(target_os = "macos")]
fn detect_available_memory_bytes() -> Option<u64> {
    let mut memsize: u64 = 0;
    let mut len = std::mem::size_of::<u64>();
    let name = c"hw.memsize";
    // SAFETY: valid NUL-terminated sysctl name and properly sized stack output buffer.
    let rc = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            (&raw mut memsize).cast::<libc::c_void>(),
            &raw mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    (rc == 0 && len == std::mem::size_of::<u64>() && memsize > 0).then_some(memsize)
}

#[cfg(any(target_os = "linux", test))]
fn push_cgroup_hierarchy_paths(paths: &mut Vec<PathBuf>, root: &Path, rel: &str, file: &str) {
    let mut dir = if rel.is_empty() {
        root.to_path_buf()
    } else {
        root.join(rel)
    };
    loop {
        let candidate = dir.join(file);
        if !paths.contains(&candidate) {
            paths.push(candidate);
        }
        if dir == root || !dir.pop() || !dir.starts_with(root) {
            break;
        }
    }
}

#[cfg(any(target_os = "linux", test))]
fn parse_cgroup_memory_paths(proc_self_cgroup: &str) -> Vec<PathBuf> {
    parse_cgroup_memory_paths_under(
        proc_self_cgroup,
        Path::new("/sys/fs/cgroup"),
        Path::new("/sys/fs/cgroup/memory"),
    )
}

#[cfg(any(target_os = "linux", test))]
fn parse_cgroup_memory_paths_under(
    proc_self_cgroup: &str,
    v2_root: &Path,
    v1_root: &Path,
) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for line in proc_self_cgroup.lines() {
        let mut parts = line.splitn(3, ':');
        let (Some(hierarchy), Some(controllers), Some(raw_path)) =
            (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let rel = raw_path.trim().trim_start_matches('/');
        if hierarchy == "0" && controllers.is_empty() {
            push_cgroup_hierarchy_paths(&mut paths, v2_root, rel, "memory.max");
        } else if controllers.split(',').any(|c| c == "memory") {
            push_cgroup_hierarchy_paths(&mut paths, v1_root, rel, "memory.limit_in_bytes");
        }
    }
    for fallback in [
        v2_root.join("memory.max"),
        v1_root.join("memory.limit_in_bytes"),
    ] {
        if !paths.contains(&fallback) {
            paths.push(fallback);
        }
    }
    paths
}

#[cfg(any(target_os = "linux", test))]
fn read_min_cgroup_memory_limit(paths: &[PathBuf]) -> Option<u64> {
    paths
        .iter()
        .filter_map(|path| {
            std::fs::read_to_string(path)
                .ok()
                .and_then(|s| s.trim().parse::<u64>().ok())
                .filter(|&v| v > 0 && v < (1u64 << 60))
        })
        .min()
}

#[cfg(target_os = "linux")]
fn detect_available_memory_bytes() -> Option<u64> {
    // SAFETY: POSIX sysconf calls with standard integer constants.
    let host_bytes = unsafe {
        let pages = libc::sysconf(libc::_SC_PHYS_PAGES);
        let page_size = libc::sysconf(libc::_SC_PAGESIZE);
        if pages > 0 && page_size > 0 {
            (pages as u64).checked_mul(page_size as u64)
        } else {
            None
        }
    };
    let cgroup_info = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    let cgroup_paths = parse_cgroup_memory_paths(&cgroup_info);
    let cgroup_min = read_min_cgroup_memory_limit(&cgroup_paths);
    [host_bytes, cgroup_min].into_iter().flatten().min()
}

#[cfg(target_os = "windows")]
fn detect_available_memory_bytes() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: dwLength initialized to struct size per Win32 GlobalMemoryStatusEx contract.
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    let ok = unsafe { GlobalMemoryStatusEx(&raw mut status) };
    (ok != 0 && status.ullTotalPhys > 0).then_some(status.ullTotalPhys)
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn detect_available_memory_bytes() -> Option<u64> {
    None
}

pub(crate) fn memory_budget() -> MemoryBudget {
    static BUDGET: OnceLock<MemoryBudget> = OnceLock::new();
    *BUDGET.get_or_init(|| {
        let is_ci = std::env::var_os("CI").is_some();
        MemoryBudget::for_memory(detect_available_memory_bytes(), is_ci)
    })
}

fn pure_reader_count() -> usize {
    std::thread::available_parallelism().map_or(4, |count| count.get().clamp(4, 8))
}

fn prepare_thread_count() -> usize {
    std::thread::available_parallelism().map_or(2, |count| (count.get() / 2).clamp(2, 4))
}

pub(crate) fn new_instance_id() -> u64 {
    NEXT_CONNECTION_INSTANCE_ID.fetch_add(1, Ordering::Relaxed)
}

pub(crate) fn register_instance_id(c: &Connection, instance: u64) -> Result<(), StoreError> {
    use rusqlite::functions::FunctionFlags;
    c.create_scalar_function(
        "maka_root_instance_id",
        0,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DIRECTONLY,
        move |_| Ok(instance as i64),
    )?;
    Ok(())
}

/// Physical SQLite opening policy. Anonymous databases stay on their own actor.
#[derive(Clone)]
pub struct OpenOptions {
    path: PathBuf,
    create: bool,
    read_only: bool,
    exclusive: bool,
    immutable: bool,
    worker_pool: bool,
    reader_cache_kib: Option<i64>,
    pragmas: Vec<(String, String)>,
}
impl OpenOptions {
    pub fn file(path: impl AsRef<Path>) -> Self {
        Self {
            path: path.as_ref().into(),
            create: false,
            read_only: false,
            exclusive: false,
            immutable: false,
            worker_pool: false,
            reader_cache_kib: None,
            pragmas: Vec::new(),
        }
    }
    pub fn temporary() -> Self {
        Self::file("").create(true)
    }
    pub fn memory() -> Self {
        Self::file(":memory:").create(true)
    }
    pub fn create(mut self, value: bool) -> Self {
        self.create = value;
        self
    }
    pub fn read_only(mut self, value: bool) -> Self {
        self.read_only = value;
        self
    }
    pub fn exclusive(mut self, value: bool) -> Self {
        self.exclusive = value;
        self
    }
    pub fn immutable(mut self, value: bool) -> Self {
        self.immutable = value;
        self
    }
    pub(crate) fn worker_pool(mut self, value: bool) -> Self {
        self.worker_pool = value;
        self
    }
    pub fn pragma(mut self, name: impl Into<String>, value: impl ToString) -> Self {
        self.pragmas.push((name.into(), value.to_string()));
        self
    }
    fn local(&self) -> bool {
        self.path.as_os_str().is_empty() || self.path == Path::new(":memory:")
    }
    fn open(&self, instance_id: u64) -> Result<Connection, StoreError> {
        verify_sqlite_runtime_version(
            rusqlite::version_number(),
            rusqlite::version(),
            rusqlite::ffi::SQLITE_VERSION_NUMBER,
        )?;
        let mut flags = if self.read_only {
            OpenFlags::SQLITE_OPEN_READ_ONLY
        } else {
            OpenFlags::SQLITE_OPEN_READ_WRITE
        };
        if self.create {
            flags |= OpenFlags::SQLITE_OPEN_CREATE;
        }
        let connection = if self.immutable {
            let uri = url::Url::from_file_path(&self.path)
                .map_err(|()| StoreError::InvalidTransition("invalid database path".into()))?;
            Connection::open_with_flags(
                format!("{uri}?immutable=1"),
                flags | OpenFlags::SQLITE_OPEN_URI,
            )?
        } else {
            Connection::open_with_flags(&self.path, flags)?
        };
        if self.exclusive {
            if !connection.set_db_config(
                rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
                true,
            )? {
                return Err(StoreError::InvalidTransition(
                    "application inspection could not disable close checkpoints".into(),
                ));
            }
            // pragma_update validates names through a SELECT first, which would
            // initialize shared WAL indexing before exclusive mode takes effect.
            connection.execute_batch("PRAGMA locking_mode = EXCLUSIVE")?;
        }
        connection.set_db_config(
            rusqlite::config::DbConfig::SQLITE_DBCONFIG_ENABLE_QPSG,
            true,
        )?;
        connection.pragma_update(None, "foreign_keys", true)?;
        connection.set_prepared_statement_cache_capacity(512);
        register_instance_id(&connection, instance_id)?;
        crate::content::register_sql_functions(&connection)?;
        if !self.local() {
            let budget = memory_budget();
            let cache_kib: i64 = if self.read_only {
                -self
                    .reader_cache_kib
                    .unwrap_or(budget.standalone_reader_kib)
            } else {
                -budget.writer_cache_kib
            };
            connection.pragma_update(None, "cache_size", cache_kib)?;
        }
        for (name, value) in &self.pragmas {
            connection.pragma_update(None, name, value)?;
        }
        Ok(connection)
    }
}

type Preparation = Box<dyn FnOnce() + Send>;
type Reply = Box<dyn FnOnce() + Send>;
type Job = Box<
    dyn FnOnce(&mut Connection, Result<(), StoreError>, &watch::Sender<()>) -> (bool, Reply) + Send,
>;
struct Envelope {
    command: Command,
    _custody: Option<Custody>,
    _permit: Option<Arc<tokio::sync::OwnedSemaphorePermit>>,
}
enum Command {
    Run(Job),
    Write(crate::writeback::Request),
    Wake,
    ReaderClosed(Result<(), String>),
    Take(oneshot::Sender<Result<Connection, StoreError>>),
}

#[derive(Default)]
struct PrepareTrackerState {
    next_seq: u64,
    in_flight: BTreeSet<u64>,
}

/// Tracks accepted off-thread preparations until they have been enqueued into the
/// writer FIFO channel (or aborted), preserving query_barrier FIFO and shutdown drain
/// without blocking independent ready writes behind slow off-thread preparations.
#[derive(Default)]
struct PrepareTracker {
    state: Mutex<PrepareTrackerState>,
    changed: Notify,
}

struct PrepareGuard {
    tracker: Arc<PrepareTracker>,
    seq: u64,
    accepting: Arc<AtomicBool>,
    writer: Sender<Envelope>,
}

impl Drop for PrepareGuard {
    fn drop(&mut self) {
        let now_empty = self.tracker.complete(self.seq);
        if now_empty && !self.accepting.load(Ordering::Acquire) {
            let _ = self.writer.try_send(Envelope {
                command: Command::Wake,
                _custody: None,
                _permit: None,
            });
        }
    }
}

impl PrepareTracker {
    fn begin_guard(
        self: &Arc<Self>,
        accepting: Arc<AtomicBool>,
        writer: Sender<Envelope>,
    ) -> PrepareGuard {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.next_seq = state
            .next_seq
            .checked_add(1)
            .expect("prepare sequence overflow");
        let seq = state.next_seq;
        state.in_flight.insert(seq);
        drop(state);
        PrepareGuard {
            tracker: Arc::clone(self),
            seq,
            accepting,
            writer,
        }
    }

    fn complete(&self, seq: u64) -> bool {
        let empty = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.in_flight.remove(&seq);
            state.in_flight.is_empty()
        };
        self.changed.notify_waiters();
        empty
    }

    fn watermark(&self) -> u64 {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .next_seq
    }

    fn is_empty(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .in_flight
            .is_empty()
    }

    async fn wait_up_to(&self, watermark: u64) {
        if watermark == 0 {
            return;
        }
        loop {
            let notified = self.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if state
                    .in_flight
                    .first()
                    .is_none_or(|&oldest| oldest > watermark)
                {
                    return;
                }
            }
            notified.await;
        }
    }
}

#[derive(Default)]
struct CheckpointState {
    requested: bool,
    pending_converge: bool,
    paused: bool,
    running: bool,
    conn_open: bool,
    closed: bool,
}

/// Coordinates purely non-blocking background WAL PASSIVE checkpoints triggered from the
/// writer's wal_hook. Never acquires WAL_WRITE_LOCK (never runs RESTART/FULL/TRUNCATE in
/// the background); when a long reader blocks full convergence, backs off commit re-triggers
/// and automatically re-probes PASSIVE upon reader release or bounded timer backoff.
struct CheckpointCoordinator {
    next_trigger_pages: AtomicI32,
    last_seen_pages: AtomicI32,
    needs_converge: AtomicBool,
    active_reads: AtomicUsize,
    #[cfg(test)]
    checkpoint_attempts: AtomicU64,
    state: Mutex<CheckpointState>,
    wake: Condvar,
    idle: Condvar,
}

struct ActiveReadGuard<'a> {
    coordinator: &'a CheckpointCoordinator,
}

impl Drop for ActiveReadGuard<'_> {
    fn drop(&mut self) {
        let prev = self.coordinator.active_reads.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            self.coordinator.notify_all_readers_idle();
        }
    }
}

struct CheckpointPauseGuard<'a> {
    coordinator: &'a CheckpointCoordinator,
}

impl Drop for CheckpointPauseGuard<'_> {
    fn drop(&mut self) {
        let mut guard = self
            .coordinator
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.paused = false;
        self.coordinator.wake.notify_one();
    }
}

/// RAII worker exit guard ensuring any normal return or unwind closes the checkpoint
/// SQLite handle, clears running/conn_open, marks closed, and wakes pause_and_wait()
/// callers so writer shutdown/VACUUM can never deadlock.
struct CheckpointWorkerGuard<'a> {
    coordinator: &'a CheckpointCoordinator,
    connection: Option<Connection>,
}

impl Drop for CheckpointWorkerGuard<'_> {
    fn drop(&mut self) {
        drop(self.connection.take());
        self.coordinator
            .needs_converge
            .store(false, Ordering::Release);
        let mut guard = self
            .coordinator
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.running = false;
        guard.conn_open = false;
        guard.pending_converge = false;
        guard.closed = true;
        self.coordinator.idle.notify_all();
        self.coordinator.wake.notify_all();
    }
}

impl CheckpointCoordinator {
    fn new() -> Self {
        Self {
            next_trigger_pages: AtomicI32::new(WAL_PASSIVE_CHECKPOINT_THRESHOLD_PAGES),
            last_seen_pages: AtomicI32::new(0),
            needs_converge: AtomicBool::new(false),
            active_reads: AtomicUsize::new(0),
            #[cfg(test)]
            checkpoint_attempts: AtomicU64::new(0),
            state: Mutex::new(CheckpointState::default()),
            wake: Condvar::new(),
            idle: Condvar::new(),
        }
    }

    fn enter_read(&self) -> ActiveReadGuard<'_> {
        self.active_reads.fetch_add(1, Ordering::AcqRel);
        ActiveReadGuard { coordinator: self }
    }

    fn on_wal_commit(&self, pages: i32) {
        let prev = self.last_seen_pages.swap(pages, Ordering::Relaxed);
        if pages < prev && pages < WAL_PASSIVE_CHECKPOINT_THRESHOLD_PAGES {
            self.next_trigger_pages
                .store(WAL_PASSIVE_CHECKPOINT_THRESHOLD_PAGES, Ordering::Relaxed);
            return;
        }
        let threshold = self.next_trigger_pages.load(Ordering::Relaxed);
        if pages < threshold {
            return;
        }
        let _ = self.next_trigger_pages.compare_exchange(
            threshold,
            pages.saturating_add(WAL_PASSIVE_CHECKPOINT_RETRY_STRIDE_PAGES),
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.closed && !guard.requested {
            guard.requested = true;
            self.wake.notify_one();
        }
    }

    /// Wake a stalled PASSIVE checkpoint only when active_reads drops to 0 (the last
    /// in-flight pool reader released its snapshot). Short reads completing while another
    /// long reader still pins WAL do NOT bypass converge_backoff.
    fn notify_all_readers_idle(&self) {
        if !self.needs_converge.load(Ordering::Acquire) {
            return;
        }
        if self.active_reads.load(Ordering::Acquire) != 0 {
            return;
        }
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.closed && guard.pending_converge && !guard.requested {
            guard.requested = true;
            self.wake.notify_one();
        }
    }

    fn pause_and_wait(&self) -> CheckpointPauseGuard<'_> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.paused = true;
        self.wake.notify_one();
        while !guard.closed && (guard.running || guard.conn_open) {
            guard = self.idle.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
        CheckpointPauseGuard { coordinator: self }
    }

    fn close(&self) {
        self.needs_converge.store(false, Ordering::Release);
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.closed {
            guard.closed = true;
            self.wake.notify_all();
            self.idle.notify_all();
        }
    }
}

fn open_checkpoint_connection(path: &Path) -> Result<Connection, StoreError> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let _ = conn.set_db_config(
        rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
        true,
    );
    conn.busy_timeout(Duration::ZERO)?;
    conn.pragma_update(None, "wal_autocheckpoint", 0)?;
    conn.pragma_update(None, "journal_size_limit", WAL_JOURNAL_SIZE_LIMIT_BYTES)?;
    conn.pragma_update(None, "temp_store", "FILE")?;
    conn.pragma_update(None, "cache_size", -4096_i64)?;
    Ok(conn)
}

fn checkpoint_loop(
    coordinator: Arc<CheckpointCoordinator>,
    path: PathBuf,
    authority: Arc<ConnectionAuthority>,
) {
    let mut worker = CheckpointWorkerGuard {
        coordinator: &coordinator,
        connection: None,
    };
    let mut converge_backoff = WAL_CONVERGE_RETRY_INITIAL;
    let mut no_progress_stride = WAL_PASSIVE_CHECKPOINT_RETRY_STRIDE_PAGES;
    let mut last_checkpointed: i32 = 0;
    let mut consecutive_errors: u32 = 0;

    loop {
        {
            let mut guard = coordinator.state.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if guard.closed {
                    return;
                }
                if guard.paused {
                    if worker.connection.is_some() {
                        drop(guard);
                        worker.connection = None;
                        guard = coordinator.state.lock().unwrap_or_else(|e| e.into_inner());
                        guard.conn_open = false;
                        coordinator.idle.notify_all();
                        continue;
                    }
                    guard = coordinator
                        .wake
                        .wait(guard)
                        .unwrap_or_else(|e| e.into_inner());
                    continue;
                }
                if guard.requested {
                    guard.requested = false;
                    guard.running = true;
                    break;
                }
                if guard.pending_converge {
                    let (next_guard, wait_res) = coordinator
                        .wake
                        .wait_timeout(guard, converge_backoff)
                        .unwrap_or_else(|e| e.into_inner());
                    guard = next_guard;
                    if wait_res.timed_out() && !guard.closed && !guard.paused {
                        guard.running = true;
                        break;
                    }
                    continue;
                }
                guard = coordinator
                    .wake
                    .wait(guard)
                    .unwrap_or_else(|e| e.into_inner());
            }
        }

        #[cfg(test)]
        coordinator
            .checkpoint_attempts
            .fetch_add(1, Ordering::Relaxed);
        let outcome: Result<(i32, i32), StoreError> = (|| {
            authority.validate()?;
            if worker.connection.is_none() {
                worker.connection = Some(open_checkpoint_connection(&path)?);
            }
            let conn = worker
                .connection
                .as_ref()
                .expect("checkpoint connection initialized");
            let (log, checkpointed) =
                conn.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| {
                    let _busy: i32 = row.get(0)?;
                    let log: i32 = row.get(1)?;
                    let checkpointed: i32 = row.get(2)?;
                    Ok((log, checkpointed))
                })?;
            Ok((log, checkpointed))
        })();

        let mut next_pending_converge = false;
        match outcome {
            Ok((log, checkpointed)) => {
                consecutive_errors = 0;
                if log <= 0 || checkpointed >= log {
                    last_checkpointed = 0;
                    no_progress_stride = WAL_PASSIVE_CHECKPOINT_RETRY_STRIDE_PAGES;
                    converge_backoff = WAL_CONVERGE_RETRY_INITIAL;
                    coordinator
                        .next_trigger_pages
                        .store(WAL_PASSIVE_CHECKPOINT_THRESHOLD_PAGES, Ordering::Relaxed);
                } else {
                    next_pending_converge = true;
                    if checkpointed <= last_checkpointed {
                        no_progress_stride = (no_progress_stride.saturating_mul(2))
                            .min(WAL_PASSIVE_CHECKPOINT_MAX_STRIDE_PAGES);
                        converge_backoff = (converge_backoff * 2).min(WAL_CONVERGE_RETRY_MAX);
                    } else {
                        no_progress_stride = WAL_PASSIVE_CHECKPOINT_RETRY_STRIDE_PAGES;
                        converge_backoff = WAL_CONVERGE_RETRY_INITIAL;
                    }
                    last_checkpointed = checkpointed;
                    coordinator
                        .next_trigger_pages
                        .store(log.saturating_add(no_progress_stride), Ordering::Relaxed);
                }
            }
            Err(err) => {
                consecutive_errors = consecutive_errors.saturating_add(1);
                if !matches!(err, StoreError::ConnectionClosed) {
                    eprintln!("event-log background wal_checkpoint(PASSIVE) failed: {err}");
                }
                worker.connection = None;
                let seen = coordinator.last_seen_pages.load(Ordering::Relaxed);
                no_progress_stride = (no_progress_stride.saturating_mul(2))
                    .min(WAL_PASSIVE_CHECKPOINT_MAX_STRIDE_PAGES);
                coordinator.next_trigger_pages.store(
                    seen.max(WAL_PASSIVE_CHECKPOINT_THRESHOLD_PAGES)
                        .saturating_add(no_progress_stride),
                    Ordering::Relaxed,
                );
                if consecutive_errors < WAL_CONSECUTIVE_ERROR_LIMIT {
                    next_pending_converge = true;
                    converge_backoff = (converge_backoff * 2).min(WAL_CONVERGE_RETRY_MAX);
                }
            }
        }

        coordinator
            .needs_converge
            .store(next_pending_converge, Ordering::Release);
        let mut guard = coordinator.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.running = false;
        guard.conn_open = worker.connection.is_some();
        guard.pending_converge = next_pending_converge;
        coordinator.idle.notify_all();
    }
}
type ReadOperation =
    Box<dyn FnOnce(&mut Option<Connection>, Result<(), StoreError>) -> (bool, Reply) + Send>;
struct ReadQueue {
    closed: bool,
    active_readers: usize,
    next_id: u64,
    shared: std::collections::BTreeMap<u64, ReadJob>,
    targeted: Vec<VecDeque<ReadJob>>,
}

/// Fair MPMC read queue shared by the SQLite reader threads.
/// Callers enqueue synchronously without awaiting a reader slot, avoiding both
/// wake-all thundering herds and deadlocks when a dormant child future queued first.
struct ReadDispatcher {
    readers: usize,
    queue: Mutex<ReadQueue>,
    available: Condvar,
}

impl ReadDispatcher {
    fn new(readers: usize) -> Self {
        Self {
            readers,
            queue: Mutex::new(ReadQueue {
                closed: false,
                active_readers: 0,
                next_id: 0,
                shared: std::collections::BTreeMap::new(),
                targeted: (0..readers).map(|_| VecDeque::new()).collect(),
            }),
            available: Condvar::new(),
        }
    }

    fn reader_count(&self) -> usize {
        self.readers
    }

    fn register_reader(&self) {
        self.queue.lock().unwrap().active_readers += 1;
    }

    fn enqueue(&self, job: ReadJob) -> Result<u64, StoreError> {
        let mut queue = self.queue.lock().unwrap();
        if queue.closed {
            return Err(StoreError::ConnectionClosed);
        }
        let id = queue.next_id;
        queue.next_id = queue
            .next_id
            .checked_add(1)
            .expect("read queue id overflow");
        queue.shared.insert(id, job);
        drop(queue);
        self.available.notify_one();
        Ok(id)
    }

    fn cancel(&self, id: u64) {
        let removed = {
            let mut queue = self.queue.lock().unwrap();
            queue.shared.remove(&id)
        };
        drop(removed);
    }

    fn enqueue_targeted_all(&self, jobs: Vec<ReadJob>) -> Result<(), StoreError> {
        debug_assert_eq!(jobs.len(), self.readers);
        let mut queue = self.queue.lock().unwrap();
        if queue.closed || queue.active_readers < self.readers {
            return Err(StoreError::ConnectionClosed);
        }
        for (index, job) in jobs.into_iter().enumerate() {
            queue.targeted[index].push_back(job);
        }
        drop(queue);
        self.available.notify_all();
        Ok(())
    }

    fn pop(&self, index: usize) -> Option<ReadJob> {
        let mut queue = self.queue.lock().unwrap();
        loop {
            if let Some(job) = queue.targeted[index].pop_front() {
                return Some(job);
            }
            if let Some((_, job)) = queue.shared.pop_first() {
                return Some(job);
            }
            if queue.closed {
                return None;
            }
            queue = self.available.wait(queue).unwrap();
        }
    }

    fn close(&self) {
        let mut queue = self.queue.lock().unwrap();
        if !queue.closed {
            queue.closed = true;
            self.available.notify_all();
        }
    }

    fn reader_exited(&self, index: usize) {
        let mut drained_targeted = VecDeque::new();
        let mut drained_shared = std::collections::BTreeMap::new();
        {
            let mut queue = self.queue.lock().unwrap();
            std::mem::swap(&mut queue.targeted[index], &mut drained_targeted);
            queue.active_readers = queue.active_readers.saturating_sub(1);
            if queue.active_readers == 0 {
                std::mem::swap(&mut queue.shared, &mut drained_shared);
            }
        }
        drop(drained_targeted);
        drop(drained_shared);
    }
}

struct ReadCancelGuard {
    dispatcher: Arc<ReadDispatcher>,
    id: u64,
    cancelled: Arc<AtomicBool>,
    active: bool,
}

impl Drop for ReadCancelGuard {
    fn drop(&mut self) {
        if self.active {
            self.cancelled.store(true, Ordering::Release);
            self.dispatcher.cancel(self.id);
        }
    }
}

struct ReadJob {
    open: bool,
    cancelled: Option<Arc<AtomicBool>>,
    run: ReadOperation,
    _custody: Option<Custody>,
}
struct Admission {
    accepting: Arc<AtomicBool>,
    reads: Arc<ReadDispatcher>,
    preparations: Option<Sender<Preparation>>,
    writer: Sender<Envelope>,
}
impl Admission {
    fn stop(&self) {
        self.accepting.store(false, Ordering::Release);
        self.reads.close();
        if let Some(preparations) = &self.preparations {
            preparations.close();
        }
        let _ = self.writer.try_send(Envelope {
            command: Command::Wake,
            _custody: None,
            _permit: None,
        });
    }
}
impl Drop for Admission {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct WriterIdentity(usize);
impl WriterIdentity {
    fn of(connection: &Connection) -> Self {
        // SAFETY: the borrow keeps this SQLite handle live. Only its address is
        // copied for identity comparison; the raw pointer is never dereferenced.
        Self(unsafe { connection.handle() } as usize)
    }
}
struct CloseWriterIngress {
    ingress: Sender<Envelope>,
    physical_released: Arc<AtomicBool>,
}
impl Drop for CloseWriterIngress {
    fn drop(&mut self) {
        self.physical_released.store(true, Ordering::Release);
        self.ingress.close();
    }
}

const MAX_PENDING_STORAGE_CHANGES: usize = 16_384;
const MAX_FEED_STORAGE_EVENTS: usize = 32_768;

/// ROWID-backed content reference tables tracked via SQLite `update_hook`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StorageRefTable {
    AgentRunSpecs,
    AgentRequestSpecs,
    AgentAnswerParts,
    AgentFacts,
    AgentContentPins,
    AgentHistoryContentRefs,
    AgentQueueEvents,
    AgentArchiveContentPins,
    AgentQueueContentPins,
    AgentStandaloneCellEvents,
    AgentStandaloneCellPins,
    AgentSessionValues,
    AgentCellNotifications,
    AgentUsageAuxSpecs,
    AgentUsageAuxEvents,
    AgentExternalSteering,
    AgentArtifacts,
    AgentSessionArtifactRegistrations,
    AgentHistorySnapshots,
    AgentHistorySnapshotImports,
    ApplicationPackageFiles,
    ApplicationOperations,
}

impl StorageRefTable {
    fn from_table_name(name: &str) -> Option<Self> {
        match name {
            "agent_run_specs" => Some(Self::AgentRunSpecs),
            "agent_request_specs" => Some(Self::AgentRequestSpecs),
            "agent_answer_parts" => Some(Self::AgentAnswerParts),
            "agent_facts" => Some(Self::AgentFacts),
            "agent_content_pins" => Some(Self::AgentContentPins),
            "agent_history_content_refs" => Some(Self::AgentHistoryContentRefs),
            "agent_queue_events" => Some(Self::AgentQueueEvents),
            "agent_archive_content_pins" => Some(Self::AgentArchiveContentPins),
            "agent_queue_content_pins" => Some(Self::AgentQueueContentPins),
            "agent_standalone_cell_events" => Some(Self::AgentStandaloneCellEvents),
            "agent_standalone_cell_pins" => Some(Self::AgentStandaloneCellPins),
            "agent_session_values" => Some(Self::AgentSessionValues),
            "agent_cell_notifications" => Some(Self::AgentCellNotifications),
            "agent_usage_aux_specs" => Some(Self::AgentUsageAuxSpecs),
            "agent_usage_aux_events" => Some(Self::AgentUsageAuxEvents),
            "agent_external_steering" => Some(Self::AgentExternalSteering),
            "agent_artifacts" => Some(Self::AgentArtifacts),
            "agent_session_artifact_registrations" => Some(Self::AgentSessionArtifactRegistrations),
            "agent_history_snapshots" => Some(Self::AgentHistorySnapshots),
            "agent_history_snapshot_imports" => Some(Self::AgentHistorySnapshotImports),
            "application_package_files" => Some(Self::ApplicationPackageFiles),
            "application_operations" => Some(Self::ApplicationOperations),
            _ => None,
        }
    }
}

/// Authoritative storage-accounting changes committed on the writer connection since a prior generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageChangesSince {
    Unchanged {
        current_generation: u64,
    },
    Delta {
        current_generation: u64,
        dirty_cids: Vec<i64>,
        inserted_refs: Vec<(StorageRefTable, i64)>,
    },
    RequiresFullRescan {
        current_generation: u64,
    },
}

#[derive(Default)]
struct PendingStorageChanges {
    requires_full_rescan: bool,
    dirty_cids: Vec<i64>,
    inserted_refs: Vec<(StorageRefTable, i64)>,
}

impl PendingStorageChanges {
    fn clear(&mut self) {
        self.requires_full_rescan = false;
        self.dirty_cids.clear();
        self.inserted_refs.clear();
    }

    fn record(&mut self, action: rusqlite::hooks::Action, table: &str, rowid: i64) {
        if self.requires_full_rescan {
            return;
        }
        if table == "contents" {
            if self.dirty_cids.len() + self.inserted_refs.len() >= MAX_PENDING_STORAGE_CHANGES {
                self.requires_full_rescan = true;
                self.dirty_cids.clear();
                self.inserted_refs.clear();
            } else {
                self.dirty_cids.push(rowid);
            }
            return;
        }
        let Some(ref_table) = StorageRefTable::from_table_name(table) else {
            return;
        };
        match action {
            rusqlite::hooks::Action::SQLITE_INSERT => {
                if matches!(
                    ref_table,
                    StorageRefTable::AgentHistorySnapshots
                        | StorageRefTable::AgentHistorySnapshotImports
                ) {
                    // Rare snapshot creation/import also writes WITHOUT ROWID pin/run_ref tables.
                    self.requires_full_rescan = true;
                    self.dirty_cids.clear();
                    self.inserted_refs.clear();
                } else if self.dirty_cids.len() + self.inserted_refs.len()
                    >= MAX_PENDING_STORAGE_CHANGES
                {
                    self.requires_full_rescan = true;
                    self.dirty_cids.clear();
                    self.inserted_refs.clear();
                } else {
                    self.inserted_refs.push((ref_table, rowid));
                }
            }
            rusqlite::hooks::Action::SQLITE_UPDATE => {
                match ref_table {
                    // Metadata-only updates whose content-reference columns are immutable:
                    // e.g. agent_run_specs.original_user_run (AFTER INSERT trigger),
                    // agent_cell_notifications.consumed_step/fact, agent_external_steering.admitted_fact,
                    // agent_queue_events.memory_admission, agent_usage_aux_specs.automatic_pending.
                    StorageRefTable::AgentRunSpecs
                    | StorageRefTable::AgentCellNotifications
                    | StorageRefTable::AgentExternalSteering
                    | StorageRefTable::AgentQueueEvents
                    | StorageRefTable::AgentUsageAuxSpecs => {}
                    // application_operations updates either mutate cleanup_json only or settle
                    // outcome_content_id from NULL -> immutable CID; agent_session_values UPSERTs
                    // replace value_content_id while the in-memory tracker maps rowid -> old_cid.
                    StorageRefTable::ApplicationOperations
                    | StorageRefTable::AgentSessionValues => {
                        if self.dirty_cids.len() + self.inserted_refs.len()
                            >= MAX_PENDING_STORAGE_CHANGES
                        {
                            self.requires_full_rescan = true;
                            self.dirty_cids.clear();
                            self.inserted_refs.clear();
                        } else {
                            self.inserted_refs.push((ref_table, rowid));
                        }
                    }
                    // Snapshot updates (may populate WITHOUT ROWID snapshot_pins) or any other
                    // reference-table UPDATE trigger an exact full rescan.
                    _ => {
                        self.requires_full_rescan = true;
                        self.dirty_cids.clear();
                        self.inserted_refs.clear();
                    }
                }
            }
            _ => {
                // Any DELETE on a tracked reference table triggers a full rescan.
                self.requires_full_rescan = true;
                self.dirty_cids.clear();
                self.inserted_refs.clear();
            }
        }
    }
}

#[derive(Clone, Copy)]
enum StorageChangeKind {
    Content(i64),
    InsertedRef(StorageRefTable, i64),
}

#[derive(Default)]
struct StorageChangeFeed {
    latest_generation: u64,
    rescan_floor_generation: u64,
    events: VecDeque<(u64, StorageChangeKind)>,
}

impl StorageChangeFeed {
    fn commit(&mut self, pending: &mut PendingStorageChanges) -> u64 {
        let next_gen = self.latest_generation.saturating_add(1);
        self.latest_generation = next_gen;
        if pending.requires_full_rescan {
            self.events.clear();
            self.rescan_floor_generation = next_gen;
        } else {
            for cid in pending.dirty_cids.drain(..) {
                self.events
                    .push_back((next_gen, StorageChangeKind::Content(cid)));
            }
            for (table, rowid) in pending.inserted_refs.drain(..) {
                self.events
                    .push_back((next_gen, StorageChangeKind::InsertedRef(table, rowid)));
            }
            while self.events.len() > MAX_FEED_STORAGE_EVENTS {
                if let Some((evicted_gen, _)) = self.events.pop_front() {
                    self.rescan_floor_generation = self.rescan_floor_generation.max(evicted_gen);
                }
            }
        }
        pending.clear();
        next_gen
    }

    fn changes_since(&self, since_generation: u64) -> StorageChangesSince {
        let current_generation = self.latest_generation;
        if since_generation > current_generation || since_generation < self.rescan_floor_generation
        {
            return StorageChangesSince::RequiresFullRescan { current_generation };
        }
        if since_generation == current_generation {
            return StorageChangesSince::Unchanged { current_generation };
        }
        let mut dirty_cids = Vec::new();
        let mut inserted_refs = Vec::new();
        for &(event_gen, kind) in &self.events {
            if event_gen > since_generation {
                match kind {
                    StorageChangeKind::Content(cid) => dirty_cids.push(cid),
                    StorageChangeKind::InsertedRef(table, rowid) => {
                        inserted_refs.push((table, rowid));
                    }
                }
            }
        }
        if dirty_cids.is_empty() && inserted_refs.is_empty() {
            StorageChangesSince::Unchanged { current_generation }
        } else {
            StorageChangesSince::Delta {
                current_generation,
                dirty_cids,
                inserted_refs,
            }
        }
    }
}

static NEXT_CONNECTION_INSTANCE_ID: AtomicU64 = AtomicU64::new(1);

pub struct OwnedConnection {
    instance_id: u64,
    admission: Arc<Admission>,
    writer_identity: WriterIdentity,
    physical_released: Arc<AtomicBool>,
    writer: WriterIngress,
    read_on_owner: bool,
    temporary: bool,
    closed: Shared<BoxFuture<'static, Result<(), String>>>,
    changes: watch::Receiver<()>,
    write_generation: Arc<AtomicU64>,
    storage_feed: Arc<Mutex<StorageChangeFeed>>,
    checkpoint: Option<Arc<CheckpointCoordinator>>,
    custody: Option<Custody>,
}
#[derive(Clone)]
pub(crate) struct WriterIngress {
    jobs: Sender<Envelope>,
    failures: Arc<AtomicU64>,
    capacity: Arc<Semaphore>,
    preparations: Option<Sender<Preparation>>,
    prepare_tracker: Arc<PrepareTracker>,
    accepting: Arc<AtomicBool>,
    custody: Option<Custody>,
}
impl WriterIngress {
    pub(crate) fn in_flight_writes(&self) -> usize {
        WRITE_CAPACITY.saturating_sub(self.capacity.available_permits())
    }

    pub(crate) async fn write<S: crate::writeback::Statement>(
        &self,
        statement: S,
        commits: crate::commits::CommitNotice,
    ) -> Result<S::Output, StoreError> {
        let permit = Arc::new(
            self.capacity
                .clone()
                .acquire_owned()
                .await
                .map_err(|_| StoreError::ConnectionClosed)?,
        );
        let (reply, result) = oneshot::channel();
        let off_thread = S::PREPARE_OFF_THREAD && statement.needs_prepare();
        let pending =
            crate::writeback::Pending::new(statement, commits, reply, self.failures.clone());
        if off_thread && let Some(preparations) = &self.preparations {
            let jobs = self.jobs.clone();
            let custody = self.custody.clone();
            let prepare_guard = self
                .prepare_tracker
                .begin_guard(self.accepting.clone(), self.jobs.clone());
            preparations
                .try_send(Box::new(move || {
                    let _prepare_guard = prepare_guard;
                    if jobs.is_closed() {
                        pending.fail_before_writer(StoreError::ConnectionClosed);
                        return;
                    }
                    let request = pending.prepare().into_request();
                    if let Err(async_channel::SendError(Envelope {
                        command: Command::Write(unsent),
                        ..
                    })) = jobs.send_blocking(Envelope {
                        command: Command::Write(request),
                        _custody: custody,
                        _permit: Some(permit),
                    }) {
                        unsent.fail_before_writer(StoreError::ConnectionClosed);
                    }
                }))
                .map_err(|_| StoreError::ConnectionClosed)?;
        } else {
            let request = pending.prepare().into_request();
            self.jobs
                .send(Envelope {
                    command: Command::Write(request),
                    _custody: self.custody.clone(),
                    _permit: Some(permit),
                })
                .await
                .map_err(|_| StoreError::ConnectionClosed)?;
        }
        result.await.map_err(|_| StoreError::OperationUnknown)?
    }

    pub(crate) async fn run<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&mut Connection) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, StoreError> {
        // Wait for all previously accepted off-thread preparations to finish enqueueing into
        // the writer FIFO so query_barrier() and serialized run() observe them in FIFO order.
        let watermark = self.prepare_tracker.watermark();
        self.prepare_tracker.wait_up_to(watermark).await;
        let permit = self
            .capacity
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| StoreError::ConnectionClosed)?;
        let (reply, result) = oneshot::channel();
        let failures = self.failures.clone();
        self.jobs
            .send(Envelope {
                _custody: self.custody.clone(),
                _permit: Some(Arc::new(permit)),
                command: Command::Run(Box::new(move |connection, valid, changed| {
                    let before = connection.total_changes();
                    let (result, clean, _) = execute(connection, valid, operation);
                    if result.is_err() {
                        failures.fetch_add(1, Ordering::AcqRel);
                    }
                    if result.is_ok() && connection.total_changes() != before {
                        changed.send_replace(());
                    }
                    (
                        clean,
                        Box::new(move || {
                            let _ = reply.send(result);
                        }),
                    )
                })),
            })
            .await
            .map_err(|_| StoreError::ConnectionClosed)?;
        result.await.map_err(|_| StoreError::OperationUnknown)?
    }
}

/// Synchronous cleanup follows the operation on the same connection and stack.
fn execute<T>(
    connection: &mut Connection,
    valid: Result<(), StoreError>,
    operation: impl FnOnce(&mut Connection) -> Result<T, StoreError>,
) -> (Result<T, StoreError>, bool, bool) {
    let mut panicked = false;
    let mut result = match valid {
        Err(error) => Err(error),
        Ok(()) => {
            let result =
                catch_unwind(AssertUnwindSafe(|| operation(connection))).unwrap_or_else(|_| {
                    panicked = true;
                    Err(StoreError::OperationUnknown)
                });
            if let Err(error) = connection.progress_handler(0, None::<fn() -> bool>) {
                return (Err(error.into()), false, panicked);
            }
            result
        }
    };
    if !connection.is_autocommit() {
        match connection.execute_batch("ROLLBACK") {
            Ok(()) => {
                if result.is_ok() {
                    result = Err(StoreError::InvalidTransition(
                        "database operation left an unfinished transaction".into(),
                    ));
                }
            }
            Err(cleanup) => {
                return (
                    Err(StoreError::RollbackFailed {
                        cause: Arc::new(result.err().unwrap_or(StoreError::OperationUnknown)),
                        cleanup,
                    }),
                    false,
                    panicked,
                );
            }
        }
    }
    (result, true, panicked)
}

impl OwnedConnection {
    pub(crate) fn owner_identity(&self) -> std::sync::Weak<AtomicU64> {
        Arc::downgrade(&self.writer.failures)
    }
    pub(crate) fn require_same_writer(&self, connection: &Connection) -> Result<(), StoreError> {
        if self.writer_identity != WriterIdentity::of(connection) {
            return Err(StoreError::InvalidTransition(
                "foreign physical Root writer".into(),
            ));
        }
        // Read release after comparing the handle, preventing address-reuse ABA.
        // Ingress can close while accepted jobs drain; only physical EOF/transfer
        // or unwind marks release before SQLite can be freed or transferred.
        if self.physical_released.load(Ordering::Acquire) {
            return Err(StoreError::ConnectionClosed);
        }
        Ok(())
    }
    pub(crate) fn cloned(&self) -> Self {
        Self {
            instance_id: self.instance_id,
            admission: self.admission.clone(),
            writer_identity: self.writer_identity,
            physical_released: self.physical_released.clone(),
            writer: self.writer.clone(),
            read_on_owner: self.read_on_owner,
            temporary: self.temporary,
            closed: self.closed.clone(),
            changes: self.changes.clone(),
            write_generation: self.write_generation.clone(),
            storage_feed: self.storage_feed.clone(),
            checkpoint: self.checkpoint.clone(),
            custody: self.custody.clone(),
        }
    }
    pub(crate) fn scoped(&self, custody: Custody) -> Self {
        let mut value = self.cloned();
        value.custody = Some(custody::combine(&value.custody, custody));
        value.writer.custody = value.custody.clone();
        value
    }

    pub(crate) async fn write<S: crate::writeback::Statement>(
        &self,
        statement: S,
        commits: crate::commits::CommitNotice,
    ) -> Result<S::Output, StoreError> {
        self.require_open()?;
        self.writer.write(statement, commits).await
    }
    fn require_open(&self) -> Result<(), StoreError> {
        if self.admission.accepting.load(Ordering::Acquire) {
            Ok(())
        } else {
            Err(StoreError::ConnectionClosed)
        }
    }
    pub fn subscribe_changes(&self) -> watch::Receiver<()> {
        self.changes.clone()
    }
    pub(crate) fn close_receipt(&self) -> Shared<BoxFuture<'static, Result<(), String>>> {
        self.closed.clone()
    }
    pub async fn open(
        options: OpenOptions,
        authority: ConnectionAuthority,
        initialize: impl FnOnce(&mut Connection) -> Result<(), StoreError> + Send + 'static,
    ) -> Result<Self, StoreError> {
        Self::start(options, authority, initialize, None).await
    }
    pub async fn from_temporary_connection(connection: Connection) -> Result<Self, StoreError> {
        Self::start(
            OpenOptions::temporary(),
            ConnectionAuthority::Temporary,
            |_| Ok(()),
            Some(connection),
        )
        .await
    }
    async fn start(
        options: OpenOptions,
        authority: ConnectionAuthority,
        initialize: impl FnOnce(&mut Connection) -> Result<(), StoreError> + Send + 'static,
        existing: Option<Connection>,
    ) -> Result<Self, StoreError> {
        let instance_id = new_instance_id();
        let read_on_owner = !options.worker_pool
            || options.local()
            || matches!(authority, ConnectionAuthority::Inspection { .. });
        let use_preparers =
            options.worker_pool && !matches!(authority, ConnectionAuthority::Inspection { .. });
        let temporary = options.path.as_os_str().is_empty();
        let (jobs, receiver) = async_channel::bounded(WRITE_CAPACITY + pure_reader_count() + 8);
        let (preparations, preparation_receiver) = if use_preparers {
            let (tx, rx) = async_channel::bounded::<Preparation>(WRITE_CAPACITY);
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        let reader_count = if read_on_owner {
            0
        } else {
            pure_reader_count()
        };
        let use_async_checkpoint = !read_on_owner && !options.read_only && !options.local();
        let checkpoint_coordinator =
            use_async_checkpoint.then(|| Arc::new(CheckpointCoordinator::new()));
        let writer_checkpoint = checkpoint_coordinator.clone();
        let reads = Arc::new(ReadDispatcher::new(reader_count));
        let accepting = Arc::new(AtomicBool::new(true));
        let physical_released = Arc::new(AtomicBool::new(false));
        let writer_physical_released = physical_released.clone();
        let failures = Arc::new(AtomicU64::new(0));
        let capacity = Arc::new(Semaphore::new(WRITE_CAPACITY));
        let (changed, changes) = watch::channel(());
        let write_generation = Arc::new(AtomicU64::new(0));
        let writer_generation = write_generation.clone();
        let storage_feed = Arc::new(Mutex::new(StorageChangeFeed::default()));
        let writer_storage_feed = storage_feed.clone();
        let (ready, initialized) = oneshot::channel();
        let (closed, completion) = oneshot::channel();
        let prepare_tracker = Arc::new(PrepareTracker::default());
        let writer_prepare_tracker = prepare_tracker.clone();
        let admission = Arc::new(Admission {
            accepting: accepting.clone(),
            reads: reads.clone(),
            preparations: preparations.clone(),
            writer: jobs.clone(),
        });
        let writer = WriterIngress {
            jobs: jobs.clone(),
            failures,
            capacity,
            preparations: preparations.clone(),
            prepare_tracker,
            accepting: accepting.clone(),
            custody: None,
        };
        let close_receipt = async move {
            completion
                .await
                .unwrap_or_else(|_| Err("database actor terminated without closing".into()))
        }
        .boxed()
        .shared();
        std::thread::Builder::new()
            .name("runtime-sqlite-writer".into())
            .spawn(move || {
                let authority = Arc::new(authority);
                let initialized_connection = authority.validate().and_then(|()| match existing {
                    Some(connection) => {
                        register_instance_id(&connection, instance_id)?;
                        Ok(connection)
                    }
                    None => options.open(instance_id),
                });
                let mut connection = match initialized_connection {
                    Ok(connection) => connection,
                    Err(error) => {
                        writer_physical_released.store(true, Ordering::Release);
                        let _ = ready.send(Err(error));
                        drop(authority);
                        let _ = closed.send(Ok(()));
                        return;
                    }
                };
                // Declared after SQLite so unwind marks physical release before
                // the handle can be freed and its address reused by another actor.
                let _close_ingress = CloseWriterIngress {
                    ingress: jobs.clone(),
                    physical_released: writer_physical_released.clone(),
                };
                let init = catch_unwind(AssertUnwindSafe(|| initialize(&mut connection)))
                    .unwrap_or(Err(StoreError::Initialization));
                if init.is_err() || ready.is_closed() {
                    writer_physical_released.store(true, Ordering::Release);
                    receiver.close();
                    let cleanup = close(connection, &authority, Vec::new());
                    let _ = ready.send(Err(init.err().unwrap_or(StoreError::Initialization)));
                    drop(authority);
                    let _ = closed.send(cleanup);
                    return;
                }
                let pending_storage_changes =
                    Arc::new(Mutex::new(PendingStorageChanges::default()));
                let hook_pending = pending_storage_changes.clone();
                let _ = connection.update_hook(Some(
                    move |action: rusqlite::hooks::Action, _db: &str, table: &str, rowid: i64| {
                        if let Ok(mut pending) = hook_pending.lock() {
                            pending.record(action, table, rowid);
                        }
                    },
                ));
                let mut remaining_readers = 0usize;
                let mut startup_error = None;
                let mut readers = Vec::new();
                let mut preparers = Vec::new();
                let mut checkpoint_worker = None;
                if let Some(coordinator) = writer_checkpoint.clone() {
                    if let Err(error) = connection.pragma_update(None, "wal_autocheckpoint", 0) {
                        startup_error.get_or_insert(error.into());
                    } else {
                        let hook_coord = coordinator.clone();
                        if let Err(error) = connection.wal_hook(Some(
                            move |_wal: &mut rusqlite::hooks::Wal, pages: std::ffi::c_int| {
                                hook_coord.on_wal_commit(pages);
                                Ok(())
                            },
                        )) {
                            startup_error.get_or_insert(error.into());
                        } else {
                            let ckpt_path = options.path.clone();
                            let ckpt_authority = authority.clone();
                            match std::thread::Builder::new()
                                .name("runtime-sqlite-checkpoint".into())
                                .spawn(move || {
                                    checkpoint_loop(coordinator, ckpt_path, ckpt_authority);
                                }) {
                                Ok(thread) => checkpoint_worker = Some(thread),
                                Err(error) => {
                                    let _ = connection.wal_hook(
                                        None::<
                                            fn(
                                                &mut rusqlite::hooks::Wal,
                                                std::ffi::c_int,
                                            )
                                                -> rusqlite::Result<()>,
                                        >,
                                    );
                                    let _ = connection.pragma_update(
                                        None,
                                        "wal_autocheckpoint",
                                        WAL_PASSIVE_CHECKPOINT_THRESHOLD_PAGES,
                                    );
                                    startup_error.get_or_insert(StoreError::Io(error));
                                }
                            }
                        }
                    }
                }
                if let Some(preparation_receiver) = preparation_receiver {
                    for _ in 0..prepare_thread_count() {
                        let input = preparation_receiver.clone();
                        match std::thread::Builder::new()
                            .name("runtime-sqlite-prepare".into())
                            .spawn(move || {
                                while let Ok(job) = input.recv_blocking() {
                                    let _ = catch_unwind(AssertUnwindSafe(job));
                                }
                            }) {
                            Ok(thread) => preparers.push(thread),
                            Err(error) => {
                                startup_error.get_or_insert(StoreError::Io(error));
                                accepting.store(false, Ordering::Release);
                                reads.close();
                            }
                        }
                    }
                }
                if !read_on_owner {
                    let per_reader_cache_kib = memory_budget().pool_reader_cache_kib(reader_count);
                    for index in 0..reader_count {
                        let dispatcher = reads.clone();
                        let output = jobs.clone();
                        let authority = authority.clone();
                        let mut options = options.clone();
                        options.reader_cache_kib = Some(per_reader_cache_kib);
                        let read_accepting = accepting.clone();
                        let read_checkpoint = writer_checkpoint.clone();

                        match std::thread::Builder::new()
                            .name("runtime-sqlite-reader".into())
                            .spawn(move || {
                                let result = catch_unwind(AssertUnwindSafe(|| {
                                    read_loop(
                                        index,
                                        &dispatcher,
                                        options,
                                        authority,
                                        instance_id,
                                        read_checkpoint.as_deref(),
                                    )
                                }))
                                .unwrap_or_else(|_| Err("database reader panicked".into()));
                                if result.is_err() {
                                    read_accepting.store(false, Ordering::Release);
                                    dispatcher.close();
                                }
                                dispatcher.reader_exited(index);
                                let _ = output.send_blocking(Envelope {
                                    command: Command::ReaderClosed(result),
                                    _custody: None,
                                    _permit: None,
                                });
                            }) {
                            Ok(reader) => {
                                reads.register_reader();
                                remaining_readers += 1;
                                readers.push(reader);
                            }
                            Err(error) => {
                                startup_error.get_or_insert(StoreError::Io(error));
                                accepting.store(false, Ordering::Release);
                                reads.close();
                            }
                        }
                    }
                }
                let _ = ready
                    .send(startup_error.map_or_else(|| Ok(WriterIdentity::of(&connection)), Err));
                let mut pending = None;
                let mut failure = None;
                let mut transfer = None;
                let mut retained = Vec::new();
                loop {
                    if !accepting.load(Ordering::Acquire)
                        && remaining_readers == 0
                        && writer_prepare_tracker.is_empty()
                    {
                        receiver.close();
                    }
                    let envelope = match pending
                        .take()
                        .map(Ok)
                        .unwrap_or_else(|| receiver.recv_blocking())
                    {
                        Ok(value) => value,
                        Err(_) => break,
                    };
                    let mut active = Vec::new();
                    if let Some(custody) = envelope._custody {
                        active.push(custody);
                    }
                    let mut permits = Vec::new();
                    if let Some(permit) = envelope._permit {
                        permits.push(permit);
                    }
                    if let Ok(mut pending) = pending_storage_changes.lock() {
                        pending.clear();
                    }
                    let changes_before = connection.total_changes();
                    let (clean, notify): (bool, Option<Reply>) =
                        catch_unwind(AssertUnwindSafe(|| match envelope.command {
                            Command::Run(job) => {
                                let (clean, reply) =
                                    job(&mut connection, authority.validate(), &changed);
                                (clean, Some(reply))
                            }
                            Command::Write(first) => {
                                let mut group = Vec::with_capacity(8);
                                group.push(first);
                                while group.len() < WRITE_CAPACITY {
                                    match receiver.try_recv() {
                                        Ok(Envelope {
                                            command: Command::Write(next),
                                            _custody,
                                            _permit,
                                        }) => {
                                            if let Some(custody) = _custody {
                                                active.push(custody);
                                            }
                                            if let Some(permit) = _permit {
                                                permits.push(permit);
                                            }
                                            group.push(next);
                                        }
                                        Ok(other) => {
                                            pending = Some(other);
                                            break;
                                        }
                                        Err(_) => break,
                                    }
                                }
                                let (clean, finish) = crate::writeback::commit(
                                    &mut connection,
                                    group,
                                    &|| authority.validate(),
                                    &changed,
                                );
                                (clean, Some(Box::new(finish) as Reply))
                            }
                            Command::Wake => (true, None),
                            Command::ReaderClosed(result) => {
                                remaining_readers -= 1;
                                if let Err(error) = result {
                                    failure.get_or_insert(error);
                                    accepting.store(false, Ordering::Release);
                                    reads.close();
                                    if let Some(preparations) = &preparations {
                                        preparations.close();
                                    }
                                }
                                (true, None)
                            }
                            Command::Take(reply) => {
                                accepting.store(false, Ordering::Release);
                                reads.close();
                                if let Some(preparations) = &preparations {
                                    preparations.close();
                                }
                                transfer = Some(reply);
                                (true, None)
                            }
                        }))
                        .unwrap_or_else(|_| {
                            (
                                connection.progress_handler(0, None::<fn() -> bool>).is_ok()
                                    && (connection.is_autocommit()
                                        || connection.execute_batch("ROLLBACK").is_ok()),
                                None,
                            )
                        });
                    let healthy = clean && connection.is_autocommit();
                    if healthy {
                        if connection.total_changes() != changes_before {
                            let next_gen = {
                                let mut pending = pending_storage_changes
                                    .lock()
                                    .expect("writer pending storage changes");
                                let mut feed = writer_storage_feed
                                    .lock()
                                    .expect("writer storage change feed");
                                feed.commit(&mut pending)
                            };
                            writer_generation.store(next_gen, Ordering::Release);
                        } else if let Ok(mut pending) = pending_storage_changes.lock() {
                            pending.clear();
                        }
                        drop(active);
                        drop(permits);
                        if let Some(notify) = notify {
                            notify();
                        }
                    } else {
                        retained.extend(active);
                        drop(permits);
                        failure.get_or_insert("database transaction cleanup failed".into());
                        accepting.store(false, Ordering::Release);
                        reads.close();
                        receiver.close();
                        if let Some(notify) = notify {
                            notify();
                        }
                        break;
                    }
                }
                // Stop all producers before joining workers; writer never waits for a live read job.
                reads.close();
                if let Some(preparations) = &preparations {
                    preparations.close();
                }
                let fail_unexecuted = |envelope: Envelope| {
                    if let Command::Write(unsent) = envelope.command {
                        unsent.fail_before_writer(StoreError::ConnectionClosed);
                    }
                };
                if let Some(envelope) = pending.take() {
                    fail_unexecuted(envelope);
                }
                receiver.close();
                while let Ok(envelope) = receiver.try_recv() {
                    fail_unexecuted(envelope);
                }
                drop(receiver);
                for reader in readers {
                    if reader.join().is_err() {
                        failure.get_or_insert("database reader panicked".into());
                    }
                }
                for preparer in preparers {
                    if preparer.join().is_err() {
                        failure.get_or_insert("database preparation worker panicked".into());
                    }
                }
                if let Some(coordinator) = writer_checkpoint {
                    coordinator.close();
                }
                if let Some(worker) = checkpoint_worker
                    && worker.join().is_err()
                {
                    failure.get_or_insert("database checkpoint worker panicked".into());
                }
                let _ = connection.wal_hook(
                    None::<fn(&mut rusqlite::hooks::Wal, std::ffi::c_int) -> rusqlite::Result<()>>,
                );
                let _ =
                    connection.update_hook(None::<fn(rusqlite::hooks::Action, &str, &str, i64)>);
                writer_physical_released.store(true, Ordering::Release);
                let result = if let Some(reply) = transfer {
                    if failure.is_none() {
                        match reply.send(Ok(connection)) {
                            Ok(()) => Ok(()),
                            Err(Ok(connection)) => {
                                close(connection, &authority, std::mem::take(&mut retained))
                            }
                            Err(Err(_)) => unreachable!(),
                        }
                    } else {
                        let _ = reply.send(Err(StoreError::CloseFailed(failure.clone().unwrap())));
                        close(connection, &authority, std::mem::take(&mut retained))
                    }
                } else {
                    close(connection, &authority, std::mem::take(&mut retained))
                };
                if let Err(error) = result {
                    failure.get_or_insert(error);
                }
                drop(authority);
                drop(retained);
                let _ = closed.send(failure.map_or(Ok(()), Err));
            })?;
        match initialized.await.unwrap_or(Err(StoreError::Initialization)) {
            Ok(writer_identity) => Ok(Self {
                instance_id,
                admission,
                writer_identity,
                physical_released,
                writer,
                read_on_owner,
                temporary,
                closed: close_receipt,
                changes,
                write_generation,
                storage_feed,
                checkpoint: checkpoint_coordinator,
                custody: None,
            }),
            Err(cause) => {
                admission.stop();
                match close_receipt.await.map_err(StoreError::CloseFailed) {
                    Ok(()) => Err(cause),
                    Err(cleanup) => Err(StoreError::StartupCleanupFailed {
                        cause: Box::new(cause),
                        cleanup: Box::new(cleanup),
                    }),
                }
            }
        }
    }
    pub(crate) fn instance_id(&self) -> u64 {
        self.instance_id
    }
    pub(crate) fn write_generation(&self) -> u64 {
        self.write_generation.load(Ordering::Acquire)
    }
    pub(crate) fn in_flight_writes(&self) -> usize {
        self.writer.in_flight_writes()
    }
    #[cfg(test)]
    pub(crate) async fn acquire_write_permit_for_test(&self) -> tokio::sync::OwnedSemaphorePermit {
        self.writer
            .capacity
            .clone()
            .acquire_owned()
            .await
            .expect("writer capacity semaphore open")
    }
    pub(crate) fn storage_changes_since(&self, since_generation: u64) -> StorageChangesSince {
        self.storage_feed
            .lock()
            .map(|feed| feed.changes_since(since_generation))
            .unwrap_or(StorageChangesSince::RequiresFullRescan {
                current_generation: self.write_generation(),
            })
    }
    pub async fn run<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&mut Connection) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, StoreError> {
        self.require_open()?;
        self.writer.run(operation).await
    }
    /// Run a physical VACUUM on the writer actor and invalidate incremental update_hook
    /// rowid deltas in the same serialized turn (since VACUUM renumbers implicit rowids
    /// on tables without an INTEGER PRIMARY KEY).
    pub(crate) async fn vacuum_and_reset_storage_feed(&self) -> Result<(), StoreError> {
        let feed = Arc::clone(&self.storage_feed);
        let generation = Arc::clone(&self.write_generation);
        let checkpoint = self.checkpoint.clone();
        self.run(move |connection| {
            let _checkpoint_pause = checkpoint.as_deref().map(CheckpointCoordinator::pause_and_wait);
            connection.execute_batch("VACUUM;")?;
            let mut pending = PendingStorageChanges {
                requires_full_rescan: true,
                ..PendingStorageChanges::default()
            };
            let next_gen = feed
                .lock()
                .expect("writer storage change feed")
                .commit(&mut pending);
            generation.store(next_gen, Ordering::Release);
            let has_pack_state: bool = connection.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='content_pack_state')",
                [],
                |row| row.get(0),
            )?;
            if has_pack_state {
                connection.execute(
                    "UPDATE content_pack_state SET ops_cursor_rowid = 0 WHERE singleton = 1",
                    [],
                )?;
            }
            Ok(())
        })
        .await
    }
    /// Run a best-effort TRUNCATE checkpoint on the writer while pausing the background
    /// PASSIVE checkpoint worker so they never contend on WAL_CKPT_LOCK.
    pub(crate) async fn checkpoint_truncate_best_effort(&self) -> Result<(), StoreError> {
        let checkpoint = self.checkpoint.clone();
        self.run(move |connection| {
            let _checkpoint_pause = checkpoint
                .as_deref()
                .map(CheckpointCoordinator::pause_and_wait);
            let _ = connection.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
            Ok(())
        })
        .await
    }

    /// Release excess SQLite page-cache memory on the writer and all already-opened reader
    /// connections after bulk maintenance (e.g. compact_storage) without touching unopened slots.
    pub(crate) async fn shrink_memory_all(&self) -> Result<(), StoreError> {
        self.require_open()?;
        self.run(|connection| {
            let _ = connection.execute_batch("PRAGMA shrink_memory;");
            Ok(())
        })
        .await?;
        if self.read_on_owner {
            return Ok(());
        }
        let reader_count = self.admission.reads.reader_count();
        if reader_count == 0 {
            return Ok(());
        }
        let mut receivers = Vec::with_capacity(reader_count);
        let mut jobs = Vec::with_capacity(reader_count);
        for _ in 0..reader_count {
            let (reply, receiver) = oneshot::channel();
            receivers.push(receiver);
            jobs.push(ReadJob {
                open: false,
                cancelled: None,
                _custody: self.custody.clone(),
                run: Box::new(move |db, _valid| {
                    if let Some(conn) = db.as_mut() {
                        let _ = conn.execute_batch("PRAGMA shrink_memory;");
                    }
                    (
                        true,
                        Box::new(move || {
                            let _ = reply.send(());
                        }),
                    )
                }),
            });
        }
        self.admission.reads.enqueue_targeted_all(jobs)?;
        for receiver in receivers {
            let _ = receiver.await;
        }
        Ok(())
    }
    pub(crate) fn request_shutdown(&self) {
        self.admission.stop();
    }
    pub async fn shutdown(&self) -> Result<(), StoreError> {
        self.request_shutdown();
        self.closed.clone().await.map_err(StoreError::CloseFailed)
    }
    pub async fn close(self) -> Result<(), StoreError> {
        self.shutdown().await
    }
    pub async fn into_temporary_connection(self) -> Result<Connection, StoreError> {
        if !self.temporary {
            return Err(StoreError::InvalidTransition(
                "only an anonymous database can leave its actor".into(),
            ));
        }
        self.require_open()?;
        let (reply, result) = oneshot::channel();
        self.writer
            .jobs
            .send(Envelope {
                command: Command::Take(reply),
                _custody: None,
                _permit: None,
            })
            .await
            .map_err(|_| StoreError::ConnectionClosed)?;
        let connection = result.await.map_err(|_| StoreError::OperationUnknown)??;
        self.closed.clone().await.map_err(StoreError::CloseFailed)?;
        Ok(connection)
    }
    /// Wait until every SQLite reader thread has finished any read transaction
    /// that started before this barrier was issued (QSBR reader barrier).
    pub(crate) async fn wait_reader_barrier(&self) -> Result<(), StoreError> {
        self.require_open()?;
        if self.read_on_owner {
            return Ok(());
        }
        let reader_count = self.admission.reads.reader_count();
        if reader_count == 0 {
            return Ok(());
        }
        let mut receivers = Vec::with_capacity(reader_count);
        let mut jobs = Vec::with_capacity(reader_count);
        for _ in 0..reader_count {
            let (reply, receiver) = oneshot::channel();
            receivers.push(receiver);
            jobs.push(ReadJob {
                open: false,
                cancelled: None,
                _custody: self.custody.clone(),
                run: Box::new(move |_db, _valid| {
                    (
                        true,
                        Box::new(move || {
                            let _ = reply.send(());
                        }),
                    )
                }),
            });
        }
        self.admission.reads.enqueue_targeted_all(jobs)?;
        for receiver in receivers {
            let _ = receiver.await;
        }
        Ok(())
    }

    pub(crate) async fn read<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&mut Connection) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, StoreError> {
        self.require_open()?;
        if self.read_on_owner {
            return self.run(operation).await;
        }
        let (reply, result) = oneshot::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let job_id = self.admission.reads.enqueue(ReadJob {
            open: true,
            cancelled: Some(cancelled.clone()),
            _custody: self.custody.clone(),
            run: Box::new(move |db, valid| {
                if reply.is_closed() {
                    return (true, Box::new(|| {}));
                }
                let connection = match db {
                    Some(connection) => connection,
                    None => {
                        let error = valid.err().unwrap_or(StoreError::Initialization);
                        return (
                            true,
                            Box::new(move || {
                                let _ = reply.send(Err(error));
                            }),
                        );
                    }
                };
                let (value, clean, panicked) = execute(connection, valid, operation);
                (
                    clean && !panicked,
                    Box::new(move || {
                        let _ = reply.send(value);
                    }),
                )
            }),
        })?;
        let mut cancel_guard = ReadCancelGuard {
            dispatcher: self.admission.reads.clone(),
            id: job_id,
            cancelled,
            active: true,
        };
        let outcome = result.await.map_err(|_| StoreError::OperationUnknown)?;
        cancel_guard.active = false;
        outcome
    }
}
fn read_loop(
    index: usize,
    dispatcher: &ReadDispatcher,
    mut options: OpenOptions,
    authority: Arc<ConnectionAuthority>,
    instance_id: u64,
    checkpoint: Option<&CheckpointCoordinator>,
) -> Result<(), String> {
    options.create = false;
    options.read_only = true;
    let mut connection = None;
    while let Some(ReadJob {
        open,
        cancelled,
        run,
        _custody,
    }) = dispatcher.pop(index)
    {
        if cancelled
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Acquire))
        {
            drop(run);
            drop(_custody);
            continue;
        }
        let mut valid = if open && connection.is_none() {
            authority.validate()
        } else if open {
            authority.validate_open_read()
        } else {
            Ok(())
        };
        if valid.is_ok() && open && connection.is_none() {
            valid = (|| {
                let db = options.open(instance_id)?;
                connection = Some(db);
                Ok(())
            })();
        }
        let _read_guard = if open {
            checkpoint.map(CheckpointCoordinator::enter_read)
        } else {
            None
        };
        let (clean, notify) = match catch_unwind(AssertUnwindSafe(|| run(&mut connection, valid))) {
            Ok((clean, notify)) => (clean, Some(notify)),
            Err(_) => (false, None),
        };
        if !clean && let Some(db) = connection.take() {
            let result = close(db, &authority, _custody.into_iter().collect());
            drop(_read_guard);
            if let Some(notify) = notify {
                notify();
            }
            result?;
            continue;
        }
        drop(_custody);
        drop(_read_guard);
        if let Some(notify) = notify {
            notify();
        }
    }
    if let Some(db) = connection {
        close(db, &authority, Vec::new())?;
        if let Some(ckpt) = checkpoint {
            ckpt.notify_all_readers_idle();
        }
    }
    Ok(())
}
/// Reject a linked SQLite library older than the bundled headers we compiled against
/// (e.g., if linker search order silently shadowed bundled libsqlite3.a with a host archive).
fn verify_sqlite_runtime_version(
    runtime_version: i32,
    runtime_text: &str,
    compiled_version: i32,
) -> Result<(), StoreError> {
    if runtime_version < compiled_version {
        return Err(StoreError::Io(std::io::Error::other(format!(
            "linked SQLite runtime {runtime_text} ({runtime_version}) is older than compiled headers ({compiled_version}); check linker search paths for shadowed libsqlite3"
        ))));
    }
    Ok(())
}

fn close(
    connection: Connection,
    authority: &Arc<ConnectionAuthority>,
    custody: Vec<Custody>,
) -> Result<(), String> {
    connection.close().map_err(|(connection, error)| {
        // SQLite returned a live handle. Keep its authority until process exit;
        // dropping the wrapper would merely retry close and discard another error.
        std::mem::forget((connection, authority.clone(), custody));
        error.to_string()
    })
}

type CloseReceipt = Shared<BoxFuture<'static, Result<(), String>>>;

struct ActiveSharedConnection {
    connection: std::sync::Weak<OwnedConnection>,
    closed: CloseReceipt,
    leases: usize,
}

#[derive(Default)]
struct SharedConnectionState {
    active: Option<ActiveSharedConnection>,
    closing: Option<CloseReceipt>,
}

/// Coordinates per-Root reuse of a single physical `OwnedConnection` without
/// keeping a strong reference cycle back to `RootOwner`.
pub struct SharedConnectionSlot {
    open_gate: Arc<tokio::sync::Mutex<()>>,
    state: Mutex<SharedConnectionState>,
}

impl Default for SharedConnectionSlot {
    fn default() -> Self {
        Self {
            open_gate: Arc::new(tokio::sync::Mutex::new(())),
            state: Mutex::new(SharedConnectionState::default()),
        }
    }
}

impl SharedConnectionSlot {
    pub async fn acquire<E, Fut>(
        self: &Arc<Self>,
        open: impl FnOnce() -> Fut + Send + 'static,
    ) -> Result<SharedConnectionLease, E>
    where
        E: From<StoreError> + Send + 'static,
        Fut: Future<Output = Result<OwnedConnection, E>> + Send + 'static,
    {
        if let Some(lease) = self.try_acquire_active() {
            return Ok(lease);
        }
        let guard = Arc::clone(&self.open_gate).lock_owned().await;
        loop {
            if let Some(lease) = self.try_acquire_active() {
                return Ok(lease);
            }
            let pending_close = self
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .closing
                .clone();
            if let Some(receipt) = pending_close {
                receipt
                    .await
                    .map_err(|message| E::from(StoreError::CloseFailed(message)))?;
                let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
                if state.active.is_none() {
                    state.closing = None;
                }
                continue;
            }
            break;
        }
        // Run physical initialization on an owned task holding `open_gate` so
        // cancelling the caller cannot let a second writer overlap while the
        // first SQLite thread is still initializing or shutting down.
        let slot = Arc::clone(self);
        let (tx, rx) = oneshot::channel::<Result<SharedConnectionLease, E>>();
        tokio::spawn(async move {
            let _guard = guard;
            match open().await {
                Ok(connection) => {
                    let connection = Arc::new(connection);
                    let lease = {
                        let mut state =
                            slot.state.lock().unwrap_or_else(|error| error.into_inner());
                        state.active = Some(ActiveSharedConnection {
                            connection: Arc::downgrade(&connection),
                            closed: connection.closed.clone(),
                            leases: 1,
                        });
                        state.closing = None;
                        SharedConnectionLease {
                            slot: Arc::clone(&slot),
                            state: Mutex::new(LeaseState::Open(connection)),
                        }
                    };
                    if let Err(Ok(orphaned_lease)) = tx.send(Ok(lease)) {
                        let _ = orphaned_lease.shutdown().await;
                    }
                }
                Err(error) => {
                    let _ = tx.send(Err(error));
                }
            }
        });
        match rx.await {
            Ok(result) => result,
            Err(_) => Err(E::from(StoreError::Initialization)),
        }
    }

    fn try_acquire_active(self: &Arc<Self>) -> Option<SharedConnectionLease> {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        let active = state.active.as_mut()?;
        if active.leases == 0 {
            return None;
        }
        let connection = active.connection.upgrade()?;
        active.leases += 1;
        Some(SharedConnectionLease {
            slot: Arc::clone(self),
            state: Mutex::new(LeaseState::Open(connection)),
        })
    }

    fn release_lease(&self, connection: &Arc<OwnedConnection>) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        let Some(active) = state.active.as_mut() else {
            return false;
        };
        debug_assert!(active.connection.ptr_eq(&Arc::downgrade(connection)));
        active.leases -= 1;
        if active.leases == 0 {
            let removed = state.active.take().expect("active shared connection");
            state.closing = Some(removed.closed);
            true
        } else {
            false
        }
    }
}

enum LeaseState {
    Open(Arc<OwnedConnection>),
    Closing(CloseReceipt),
}

/// Independent logical handle to a shared physical `OwnedConnection`.
/// Closing one lease revokes that handle and waits for its accepted writer jobs
/// to finish; physical shutdown happens once the final lease closes or drops.
pub struct SharedConnectionLease {
    slot: Arc<SharedConnectionSlot>,
    state: Mutex<LeaseState>,
}

impl SharedConnectionLease {
    pub async fn run<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&mut Connection) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, StoreError> {
        let connection = match &*self.state.lock().unwrap_or_else(|error| error.into_inner()) {
            LeaseState::Open(connection) => Arc::clone(connection),
            LeaseState::Closing(_) => return Err(StoreError::ConnectionClosed),
        };
        connection.run(operation).await
    }

    pub async fn shutdown(&self) -> Result<(), StoreError> {
        let receipt = {
            let mut guard = self.state.lock().unwrap_or_else(|error| error.into_inner());
            match &*guard {
                LeaseState::Closing(receipt) => receipt.clone(),
                LeaseState::Open(connection) => {
                    let connection = Arc::clone(connection);
                    let is_last = self.slot.release_lease(&connection);
                    let receipt = if is_last {
                        connection.request_shutdown();
                        connection.closed.clone()
                    } else {
                        let drain_connection = Arc::clone(&connection);
                        async move {
                            match drain_connection.run(|_| Ok(())).await {
                                Ok(()) => Ok(()),
                                Err(StoreError::ConnectionClosed) => {
                                    drain_connection.closed.clone().await
                                }
                                Err(error) => Err(error.to_string()),
                            }
                        }
                        .boxed()
                        .shared()
                    };
                    *guard = LeaseState::Closing(receipt.clone());
                    receipt
                }
            }
        };
        receipt.await.map_err(StoreError::CloseFailed)
    }

    pub async fn close(self) -> Result<(), StoreError> {
        self.shutdown().await
    }
}

impl Drop for SharedConnectionLease {
    fn drop(&mut self) {
        let connection = {
            let mut guard = self.state.lock().unwrap_or_else(|error| error.into_inner());
            match &*guard {
                LeaseState::Closing(_) => return,
                LeaseState::Open(connection) => {
                    let connection = Arc::clone(connection);
                    *guard = LeaseState::Closing(connection.closed.clone());
                    connection
                }
            }
        };
        if self.slot.release_lease(&connection) {
            connection.request_shutdown();
        }
    }
}

#[cfg(test)]
mod shared_slot_tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[tokio::test]
    async fn shared_slot_opens_once_for_concurrent_acquires_and_reopens_after_last_release() {
        let slot = Arc::new(SharedConnectionSlot::default());
        let opens = Arc::new(AtomicUsize::new(0));

        let leases = futures_util::future::join_all((0..8).map(|_| {
            let slot = Arc::clone(&slot);
            let opens = Arc::clone(&opens);
            async move {
                let opens = Arc::clone(&opens);
                slot.acquire(move || async move {
                    opens.fetch_add(1, Ordering::AcqRel);
                    OwnedConnection::open(
                        OpenOptions::memory(),
                        ConnectionAuthority::Temporary,
                        |_| Ok(()),
                    )
                    .await
                })
                .await
                .unwrap()
            }
        }))
        .await;

        assert_eq!(opens.load(Ordering::Acquire), 1);

        let mut iter = leases.into_iter();
        let first = iter.next().unwrap();
        let rest: Vec<_> = iter.collect();
        first.shutdown().await.unwrap();
        first.shutdown().await.unwrap();
        assert!(matches!(
            first.run(|_| Ok(())).await,
            Err(StoreError::ConnectionClosed)
        ));

        for lease in &rest {
            lease.run(|_| Ok(())).await.unwrap();
        }
        for lease in rest {
            lease.close().await.unwrap();
        }

        let opens_reopen = Arc::clone(&opens);
        let reopened = slot
            .acquire(move || async move {
                opens_reopen.fetch_add(1, Ordering::AcqRel);
                OwnedConnection::open(
                    OpenOptions::memory(),
                    ConnectionAuthority::Temporary,
                    |_| Ok(()),
                )
                .await
            })
            .await
            .unwrap();
        assert_eq!(opens.load(Ordering::Acquire), 2);
        reopened.run(|_| Ok(())).await.unwrap();
        reopened.close().await.unwrap();
    }

    #[tokio::test]
    async fn cancelled_cold_acquire_blocks_reopen_until_first_writer_closes() {
        let slot = Arc::new(SharedConnectionSlot::default());
        let opens = Arc::new(AtomicUsize::new(0));
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();

        let slot_first = Arc::clone(&slot);
        let opens_first = Arc::clone(&opens);
        let mut first = Box::pin(async move {
            slot_first
                .acquire(move || async move {
                    opens_first.fetch_add(1, Ordering::AcqRel);
                    OwnedConnection::open(
                        OpenOptions::memory(),
                        ConnectionAuthority::Temporary,
                        move |_| {
                            let _ = entered_tx.send(());
                            let _ = release_rx.recv();
                            Ok(())
                        },
                    )
                    .await
                })
                .await
        });

        // Poll until the first SQLite writer thread has entered initialize().
        tokio::select! {
            _ = &mut first => panic!("first acquire must wait for blocked initializer"),
            _ = entered_rx => {}
        }
        // Cancel the first acquire while the SQLite writer thread is still initializing.
        drop(first);

        let slot_second = Arc::clone(&slot);
        let opens_second = Arc::clone(&opens);
        let second = tokio::spawn(async move {
            slot_second
                .acquire(move || async move {
                    opens_second.fetch_add(1, Ordering::AcqRel);
                    OwnedConnection::open(
                        OpenOptions::memory(),
                        ConnectionAuthority::Temporary,
                        |_| Ok(()),
                    )
                    .await
                })
                .await
                .unwrap()
        });

        tokio::task::yield_now().await;
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        assert_eq!(
            opens.load(Ordering::Acquire),
            1,
            "second acquire must wait for the cancelled first writer to close"
        );

        release_tx.send(()).unwrap();
        let lease = second.await.unwrap();
        assert_eq!(opens.load(Ordering::Acquire), 2);
        lease.run(|_| Ok(())).await.unwrap();
        lease.close().await.unwrap();
    }

    #[tokio::test]
    async fn non_last_lease_shutdown_drains_cancelled_accepted_job_and_drop_reopen_waits() {
        let slot = Arc::new(SharedConnectionSlot::default());
        let open = || async {
            OwnedConnection::open(
                OpenOptions::memory(),
                ConnectionAuthority::Temporary,
                |_| Ok(()),
            )
            .await
        };
        let lease_a = slot.acquire(open).await.unwrap();
        let lease_b = slot.acquire(open).await.unwrap();

        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let finished = Arc::new(AtomicBool::new(false));
        let finished_writer = Arc::clone(&finished);

        let mut in_flight = Box::pin(lease_a.run(move |_| {
            let _ = started_tx.send(());
            let _ = release_rx.recv();
            finished_writer.store(true, Ordering::Release);
            Ok(())
        }));
        tokio::select! {
            _ = &mut in_flight => panic!("writer job must block until released"),
            _ = started_rx => {}
        }
        // Cancel caller waiting on the accepted writer job, then shut down lease_a while lease_b is open.
        drop(in_flight);

        let shutdown_a = tokio::spawn(async move { lease_a.shutdown().await });
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        assert!(
            !shutdown_a.is_finished(),
            "non-last lease shutdown must wait for previously accepted jobs to drain"
        );
        assert!(!finished.load(Ordering::Acquire));

        release_tx.send(()).unwrap();
        shutdown_a.await.unwrap().unwrap();
        assert!(finished.load(Ordering::Acquire));

        // Drop the final lease without explicit shutdown and immediately reopen on the same slot.
        drop(lease_b);
        let reopened = slot.acquire(open).await.unwrap();
        reopened.run(|_| Ok(())).await.unwrap();
        reopened.close().await.unwrap();
    }

    #[tokio::test]
    async fn off_thread_prepare_does_not_head_of_line_block_ready_writes() {
        struct SlowPrepareWrite {
            entered: Arc<std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>>,
            release: Arc<std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>>>,
        }
        impl crate::writeback::Statement for SlowPrepareWrite {
            type Value = i64;
            type Output = i64;
            const PREPARE_OFF_THREAD: bool = true;
            fn prepare(self) -> Result<Self, StoreError> {
                if let Some(tx) = self.entered.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                if let Some(rx) = self.release.lock().unwrap().take() {
                    let _ = rx.recv();
                }
                Ok(self)
            }
            fn execute(
                &self,
                connection: &Connection,
            ) -> Result<crate::writeback::Prepared<i64>, StoreError> {
                connection.execute("INSERT INTO kv(v) VALUES ('slow')", [])?;
                Ok(crate::writeback::Prepared {
                    value: connection.last_insert_rowid(),
                    changed: true,
                    notification: crate::writeback::Notification::NONE,
                })
            }
            fn committed(value: i64) -> i64 {
                value
            }
            fn isolated_rejection(_: &StoreError) -> bool {
                false
            }
        }

        struct FastReadyWrite(i64);
        impl crate::writeback::Statement for FastReadyWrite {
            type Value = i64;
            type Output = i64;
            const PREPARE_OFF_THREAD: bool = false;
            fn execute(
                &self,
                connection: &Connection,
            ) -> Result<crate::writeback::Prepared<i64>, StoreError> {
                connection.execute("INSERT INTO kv(v) VALUES (?1)", [self.0])?;
                Ok(crate::writeback::Prepared {
                    value: self.0,
                    changed: true,
                    notification: crate::writeback::Notification::NONE,
                })
            }
            fn committed(value: i64) -> i64 {
                value
            }
            fn isolated_rejection(_: &StoreError) -> bool {
                false
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("hol.sqlite");
        let conn = OwnedConnection::open(
            OpenOptions::file(&db_path).create(true).worker_pool(true),
            ConnectionAuthority::Temporary,
            |db| {
                db.execute_batch(
                    "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; CREATE TABLE kv(id INTEGER PRIMARY KEY, v TEXT);",
                )?;
                Ok(())
            },
        )
        .await
        .unwrap();

        let commits = crate::commits::CommitHub::new();
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let slow_conn = conn.cloned();
        let slow_notice = commits.notice();
        let slow_task = tokio::spawn(async move {
            slow_conn
                .write(
                    SlowPrepareWrite {
                        entered: Arc::new(std::sync::Mutex::new(Some(entered_tx))),
                        release: Arc::new(std::sync::Mutex::new(Some(release_rx))),
                    },
                    slow_notice,
                )
                .await
        });

        // Wait until the slow off-thread write is actively blocked inside prepare().
        entered_rx.await.unwrap();

        // Ready writes submitted after the slow write must commit immediately without waiting.
        for i in 1..=8 {
            let committed = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                conn.write(FastReadyWrite(i), commits.notice()),
            )
            .await
            .expect("ready write must not be head-of-line blocked by slow prepare")
            .unwrap();
            assert_eq!(committed, i);
        }

        assert!(
            !slow_task.is_finished(),
            "slow write should still be blocked in prepare"
        );
        release_tx.send(()).unwrap();
        let slow_id = slow_task.await.unwrap().unwrap();
        assert!(slow_id > 8);
        conn.close().await.unwrap();
    }

    #[tokio::test]
    async fn async_passive_checkpoint_decouples_wal_autocheckpoint_and_tunes_reader_cache() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("wal_ckpt.sqlite");
        let conn = OwnedConnection::open(
            OpenOptions::file(&db_path).create(true).worker_pool(true),
            ConnectionAuthority::Temporary,
            |db| {
                db.execute_batch(
                    "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA temp_store = FILE; PRAGMA journal_size_limit = 67108864; PRAGMA wal_autocheckpoint = 4000; CREATE TABLE blobs(id INTEGER PRIMARY KEY, b BLOB);",
                )?;
                Ok(())
            },
        )
        .await
        .unwrap();

        let writer_autockpt: i64 = conn
            .run(|db| Ok(db.query_row("PRAGMA wal_autocheckpoint", [], |r| r.get(0))?))
            .await
            .unwrap();
        assert_eq!(
            writer_autockpt, 0,
            "worker-pool writer must disable synchronous wal_autocheckpoint"
        );

        let budget = memory_budget();
        let reader_cache: i64 = conn
            .read(|db| Ok(db.query_row("PRAGMA cache_size", [], |r| r.get(0))?))
            .await
            .unwrap();
        assert!(
            (-budget.reader_max_kib..=-budget.reader_min_kib).contains(&reader_cache),
            "reader pool cache_size must be in [-{} KiB, -{} KiB], got {reader_cache}",
            budget.reader_max_kib,
            budget.reader_min_kib
        );

        // Write > 18 MiB (> 4000 4 KiB pages) across transactions to cross the async WAL watermark.
        let chunk = vec![0xA5u8; 512 * 1024];
        for _ in 0..40 {
            let payload = chunk.clone();
            conn.run(move |db| {
                db.execute("INSERT INTO blobs(b) VALUES (?1)", [&payload])?;
                Ok(())
            })
            .await
            .unwrap();
        }

        // Wait for the background checkpoint thread to flush pages into the main DB file.
        let mut flushed = false;
        for _ in 0..60 {
            let main_len = std::fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0);
            if main_len >= 12 * 1024 * 1024 {
                flushed = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(
            flushed,
            "background PASSIVE checkpoint worker must flush WAL frames to main DB"
        );

        // VACUUM and TRUNCATE must coordinate cleanly with the background checkpoint worker.
        conn.vacuum_and_reset_storage_feed().await.unwrap();
        conn.checkpoint_truncate_best_effort().await.unwrap();
        conn.shrink_memory_all().await.unwrap();
        conn.close().await.unwrap();
    }

    #[tokio::test]
    async fn off_thread_prepare_respects_run_barrier_fifo_and_shutdown_drain() {
        struct SlowOffThreadInsert {
            label: &'static str,
            entered: Arc<std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>>,
            release: Arc<std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>>>,
        }
        impl crate::writeback::Statement for SlowOffThreadInsert {
            type Value = ();
            type Output = ();
            const PREPARE_OFF_THREAD: bool = true;
            fn prepare(self) -> Result<Self, StoreError> {
                if let Some(tx) = self.entered.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                if let Some(rx) = self.release.lock().unwrap().take() {
                    let _ = rx.recv();
                }
                Ok(self)
            }
            fn execute(
                &self,
                connection: &Connection,
            ) -> Result<crate::writeback::Prepared<()>, StoreError> {
                connection.execute("INSERT INTO items(name) VALUES (?1)", [self.label])?;
                Ok(crate::writeback::Prepared {
                    value: (),
                    changed: true,
                    notification: crate::writeback::Notification::NONE,
                })
            }
            fn committed(_: ()) {}
            fn isolated_rejection(_: &StoreError) -> bool {
                false
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("fifo_barrier.sqlite");
        let conn = OwnedConnection::open(
            OpenOptions::file(&db_path).create(true).worker_pool(true),
            ConnectionAuthority::Temporary,
            |db| {
                db.execute_batch(
                    "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; CREATE TABLE items(id INTEGER PRIMARY KEY, name TEXT NOT NULL);",
                )?;
                Ok(())
            },
        )
        .await
        .unwrap();

        let commits = crate::commits::CommitHub::new();

        // Part A: query_barrier (conn.run) issued after an accepted slow off-thread write
        // must wait for that preparation to enqueue & commit and observe its row.
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let c1 = conn.cloned();
        let n1 = commits.notice();
        let slow_write = tokio::spawn(async move {
            c1.write(
                SlowOffThreadInsert {
                    label: "barrier-visible",
                    entered: Arc::new(std::sync::Mutex::new(Some(entered_tx))),
                    release: Arc::new(std::sync::Mutex::new(Some(release_rx))),
                },
                n1,
            )
            .await
        });
        entered_rx.await.unwrap();

        let c_barrier = conn.cloned();
        let barrier_task = tokio::spawn(async move {
            c_barrier
                .run(|db| {
                    let count: i64 = db.query_row(
                        "SELECT COUNT(*) FROM items WHERE name = 'barrier-visible'",
                        [],
                        |r| r.get(0),
                    )?;
                    Ok(count)
                })
                .await
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(
            !barrier_task.is_finished(),
            "run/query_barrier must wait for previously accepted off-thread preparation"
        );

        release_tx.send(()).unwrap();
        slow_write.await.unwrap().unwrap();
        let observed = barrier_task.await.unwrap().unwrap();
        assert_eq!(
            observed, 1,
            "query_barrier must observe the accepted off-thread write"
        );

        // Part B: shutdown/close while an accepted off-thread write is still preparing
        // must drain and commit it rather than dropping it with OperationUnknown.
        let (entered2_tx, entered2_rx) = tokio::sync::oneshot::channel();
        let (release2_tx, release2_rx) = std::sync::mpsc::channel();
        let c2 = conn.cloned();
        let n2 = commits.notice();
        let drain_write = tokio::spawn(async move {
            c2.write(
                SlowOffThreadInsert {
                    label: "drained-on-shutdown",
                    entered: Arc::new(std::sync::Mutex::new(Some(entered2_tx))),
                    release: Arc::new(std::sync::Mutex::new(Some(release2_rx))),
                },
                n2,
            )
            .await
        });
        entered2_rx.await.unwrap();

        let shutdown_task = tokio::spawn(async move { conn.close().await });
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(
            !shutdown_task.is_finished(),
            "shutdown must wait for accepted in-flight preparation to drain"
        );

        release2_tx.send(()).unwrap();
        drain_write.await.unwrap().unwrap();
        shutdown_task.await.unwrap().unwrap();

        // Verify the drained row persisted durably on disk.
        let verify_conn = Connection::open(&db_path).unwrap();
        let count: i64 = verify_conn
            .query_row(
                "SELECT COUNT(*) FROM items WHERE name = 'drained-on-shutdown'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
    }

    #[tokio::test]
    async fn checkpoint_converges_after_long_reader_release_and_guard_prevents_panic_deadlock() {
        // Part A: RAII CheckpointWorkerGuard clears running/conn_open and wakes pause_and_wait()
        // even if the background worker thread unwinds via panic.
        let coord = Arc::new(CheckpointCoordinator::new());
        {
            let mut guard = coord.state.lock().unwrap();
            guard.running = true;
            guard.conn_open = true;
        }
        let coord_worker = Arc::clone(&coord);
        let handle = std::thread::spawn(move || {
            let _worker_guard = CheckpointWorkerGuard {
                coordinator: &coord_worker,
                connection: None,
            };
            std::thread::sleep(Duration::from_millis(20));
            panic!("simulated checkpoint worker panic");
        });
        let paused = coord.pause_and_wait();
        drop(paused);
        assert!(
            handle.join().is_err(),
            "worker panic must propagate to join()"
        );
        {
            let guard = coord.state.lock().unwrap();
            assert!(guard.closed);
            assert!(!guard.running);
            assert!(!guard.conn_open);
        }

        // Part B: Long reader blocks PASSIVE checkpoint, then releases with zero further writes;
        // background worker must converge WAL frames into the main DB via backoff retry.
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("converge.sqlite");
        let conn = OwnedConnection::open(
            OpenOptions::file(&db_path).create(true).worker_pool(true),
            ConnectionAuthority::Temporary,
            |db| {
                db.execute_batch(
                    "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA temp_store = FILE; PRAGMA journal_size_limit = 67108864; PRAGMA wal_autocheckpoint = 4000; CREATE TABLE blobs(id INTEGER PRIMARY KEY, b BLOB);",
                )?;
                Ok(())
            },
        )
        .await
        .unwrap();

        // Pin an old WAL snapshot using an external read transaction.
        let reader_pin =
            Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        reader_pin
            .execute_batch("BEGIN DEFERRED; SELECT COUNT(*) FROM blobs;")
            .unwrap();

        let chunk = vec![0x5Au8; 512 * 1024];
        for _ in 0..40 {
            let payload = chunk.clone();
            conn.run(move |db| {
                db.execute("INSERT INTO blobs(b) VALUES (?1)", [&payload])?;
                Ok(())
            })
            .await
            .unwrap();
        }

        // Give the initial PASSIVE attempt a moment to observe the pinned reader.
        tokio::time::sleep(Duration::from_millis(120)).await;
        // Release the long reader without issuing any more writes.
        reader_pin.execute_batch("COMMIT;").unwrap();
        drop(reader_pin);

        // Background worker must automatically converge WAL frames to main DB.
        let mut converged = false;
        for _ in 0..60 {
            let main_len = std::fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0);
            if main_len >= 16 * 1024 * 1024 {
                converged = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            converged,
            "background checkpoint worker must converge after long reader releases without extra writes"
        );
        conn.close().await.unwrap();
    }

    #[tokio::test]
    async fn memory_tier_budgets_and_standalone_readonly_cache_size_stay_bounded() {
        let low = MemoryBudget::for_memory(Some(8 * GIB), false);
        assert_eq!(low.tier, MemoryTier::Low);
        assert_eq!(low.reader_pool_total_kib, 64 * 1024);
        assert_eq!(low.pack_cache_max_bytes, 64 * 1024 * 1024);
        assert_eq!(low.standalone_reader_kib, 4 * 1024);

        let ci = MemoryBudget::for_memory(Some(64 * GIB), true);
        assert_eq!(ci.tier, MemoryTier::Low);
        assert_eq!(ci.reader_pool_total_kib, 64 * 1024);

        let med = MemoryBudget::for_memory(Some(12 * GIB), false);
        assert_eq!(med.tier, MemoryTier::Medium);
        assert_eq!(med.reader_pool_total_kib, 128 * 1024);

        let high = MemoryBudget::for_memory(Some(32 * GIB), false);
        assert_eq!(high.tier, MemoryTier::High);
        assert_eq!(high.reader_pool_total_kib, 192 * 1024);
        assert_eq!(high.pack_cache_max_bytes, 192 * 1024 * 1024);
        assert_eq!(high.standalone_reader_kib, 8 * 1024);
        assert!(high.pool_reader_cache_kib(8) * 8 <= high.reader_pool_total_kib as i64);

        // Standalone non-pooled read-only open must use 4-8 MiB, never the 32 MiB pool size.
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("standalone.sqlite");
        {
            let db = Connection::open(&db_path).unwrap();
            db.execute_batch("CREATE TABLE t(x INT);").unwrap();
        }
        let ro = OwnedConnection::open(
            OpenOptions::file(&db_path).read_only(true),
            ConnectionAuthority::Temporary,
            |_| Ok(()),
        )
        .await
        .unwrap();
        let ro_cache: i64 = ro
            .run(|db| Ok(db.query_row("PRAGMA cache_size", [], |r| r.get(0))?))
            .await
            .unwrap();
        assert!(
            (-8192..=-4096).contains(&ro_cache),
            "standalone read-only cache_size must stay in [-8 MiB, -4 MiB], got {ro_cache}"
        );
        ro.close().await.unwrap();
    }

    #[test]
    fn parse_cgroup_memory_paths_walks_parent_hierarchy_and_inherits_ancestor_limit() {
        let proc_v2 = "0::/kubepods.slice/kubepods-burstable.slice/pod123\n";
        let paths_v2 = parse_cgroup_memory_paths(proc_v2);
        assert_eq!(
            paths_v2[..4],
            [
                PathBuf::from(
                    "/sys/fs/cgroup/kubepods.slice/kubepods-burstable.slice/pod123/memory.max"
                ),
                PathBuf::from("/sys/fs/cgroup/kubepods.slice/kubepods-burstable.slice/memory.max"),
                PathBuf::from("/sys/fs/cgroup/kubepods.slice/memory.max"),
                PathBuf::from("/sys/fs/cgroup/memory.max"),
            ]
        );

        let proc_v1 = "12:cpu,cpuacct:/docker/abc\n8:memory:/docker/abc\n0::/\n";
        let paths_v1 = parse_cgroup_memory_paths(proc_v1);
        assert_eq!(
            paths_v1[..3],
            [
                PathBuf::from("/sys/fs/cgroup/memory/docker/abc/memory.limit_in_bytes"),
                PathBuf::from("/sys/fs/cgroup/memory/docker/memory.limit_in_bytes"),
                PathBuf::from("/sys/fs/cgroup/memory/memory.limit_in_bytes"),
            ]
        );

        // Leaf memory.max = "max", intermediate parent sets 6 GiB, root sets 16 GiB -> inherits 6 GiB.
        let tmp = tempfile::tempdir().unwrap();
        let v2_root = tmp.path().join("v2");
        let v1_root = tmp.path().join("v1");
        let parent_dir = v2_root.join("kubepods.slice");
        let leaf_dir = parent_dir.join("pod123");
        std::fs::create_dir_all(&leaf_dir).unwrap();
        std::fs::write(v2_root.join("memory.max"), format!("{}\n", 16 * GIB)).unwrap();
        std::fs::write(parent_dir.join("memory.max"), format!("{}\n", 6 * GIB)).unwrap();
        std::fs::write(leaf_dir.join("memory.max"), "max\n").unwrap();

        let paths =
            parse_cgroup_memory_paths_under("0::/kubepods.slice/pod123\n", &v2_root, &v1_root);
        assert_eq!(read_min_cgroup_memory_limit(&paths), Some(6 * GIB));
    }

    #[tokio::test]
    async fn high_water_wal_with_pinned_reader_never_blocks_foreground_writes_and_converges() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("high_water_passive.sqlite");
        let conn = OwnedConnection::open(
            OpenOptions::file(&db_path).create(true).worker_pool(true),
            ConnectionAuthority::Temporary,
            |db| {
                db.execute_batch(
                    "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA temp_store = FILE; PRAGMA journal_size_limit = 67108864; PRAGMA wal_autocheckpoint = 4000; CREATE TABLE blobs(id INTEGER PRIMARY KEY, b BLOB); CREATE TABLE tiny(id INTEGER PRIMARY KEY, v INT);",
                )?;
                Ok(())
            },
        )
        .await
        .unwrap();

        // Pin an old WAL snapshot with an active reader on the reader pool itself so we test both
        // non-blocking foreground writes above 16,384 WAL pages and immediate reader-release convergence.
        let (pin_entered_tx, pin_entered_rx) = tokio::sync::oneshot::channel();
        let (pin_release_tx, pin_release_rx) = std::sync::mpsc::channel();
        let pin_conn = conn.cloned();
        let pin_task = tokio::spawn(async move {
            pin_conn
                .read(move |db| {
                    let tx = db.unchecked_transaction()?;
                    let _: i64 = tx.query_row("SELECT COUNT(*) FROM blobs", [], |r| r.get(0))?;
                    let _ = pin_entered_tx.send(());
                    let _ = pin_release_rx.recv();
                    tx.commit()?;
                    Ok(())
                })
                .await
        });
        pin_entered_rx.await.unwrap();

        // Push WAL past 16,384 4 KiB pages (~68 MiB) while the long reader holds the old snapshot.
        let chunk = vec![0x3Cu8; 1024 * 1024];
        for _ in 0..70 {
            let payload = chunk.clone();
            conn.run(move |db| {
                db.execute("INSERT INTO blobs(b) VALUES (?1)", [&payload])?;
                Ok(())
            })
            .await
            .unwrap();
        }

        // Foreground tiny writes above 16,384 WAL pages must stay fast (no RESTART WAL_WRITE_LOCK stall).
        let mut max_write = Duration::ZERO;
        for i in 0..20 {
            let t0 = std::time::Instant::now();
            conn.run(move |db| {
                db.execute("INSERT INTO tiny(v) VALUES (?1)", [i])?;
                Ok(())
            })
            .await
            .unwrap();
            max_write = max_write.max(t0.elapsed());
        }
        assert!(
            max_write < Duration::from_millis(150),
            "foreground write stalled behind background checkpoint while reader pinned WAL: max={max_write:?}"
        );

        // Release the long reader with zero further writes; PASSIVE worker must wake & converge WAL.
        pin_release_tx.send(()).unwrap();
        pin_task.await.unwrap().unwrap();

        let mut converged = false;
        for _ in 0..80 {
            let main_len = std::fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0);
            if main_len >= 60 * 1024 * 1024 {
                converged = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            converged,
            "background PASSIVE checkpoint must converge >64 MiB WAL after pinned reader releases"
        );
        conn.close().await.unwrap();
    }

    #[tokio::test]
    async fn short_reads_during_pinned_long_reader_do_not_bypass_converge_backoff() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("short_reads_backoff.sqlite");
        let conn = OwnedConnection::open(
            OpenOptions::file(&db_path).create(true).worker_pool(true),
            ConnectionAuthority::Temporary,
            |db| {
                db.execute_batch(
                    "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA temp_store = FILE; PRAGMA journal_size_limit = 67108864; PRAGMA wal_autocheckpoint = 4000; CREATE TABLE blobs(id INTEGER PRIMARY KEY, b BLOB);",
                )?;
                Ok(())
            },
        )
        .await
        .unwrap();

        let (pin_entered_tx, pin_entered_rx) = tokio::sync::oneshot::channel();
        let (pin_release_tx, pin_release_rx) = std::sync::mpsc::channel();
        let pin_conn = conn.cloned();
        let pin_task = tokio::spawn(async move {
            pin_conn
                .read(move |db| {
                    let tx = db.unchecked_transaction()?;
                    let _: i64 = tx.query_row("SELECT COUNT(*) FROM blobs", [], |r| r.get(0))?;
                    let _ = pin_entered_tx.send(());
                    let _ = pin_release_rx.recv();
                    tx.commit()?;
                    Ok(())
                })
                .await
        });
        pin_entered_rx.await.unwrap();

        // Cross the 4,000-page watermark so the checkpoint worker enters pending_converge.
        let chunk = vec![0x77u8; 512 * 1024];
        for _ in 0..40 {
            let payload = chunk.clone();
            conn.run(move |db| {
                db.execute("INSERT INTO blobs(b) VALUES (?1)", [&payload])?;
                Ok(())
            })
            .await
            .unwrap();
        }

        let ckpt = conn.checkpoint.as_ref().expect("checkpoint coordinator");
        // Wait for the initial blocked PASSIVE attempt to record needs_converge = true.
        for _ in 0..40 {
            if ckpt.needs_converge.load(Ordering::Acquire) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            ckpt.needs_converge.load(Ordering::Acquire),
            "pinned long reader must put checkpoint worker into pending_converge"
        );

        let attempts_before = ckpt.checkpoint_attempts.load(Ordering::Relaxed);
        // Issue 24 sequential short reads while the long reader still pins WAL.
        // Because active_reads never drops to 0, short reads must NOT wake the worker each time.
        for _ in 0..24 {
            let _: i64 = conn
                .read(|db| Ok(db.query_row("SELECT COUNT(*) FROM blobs", [], |r| r.get(0))?))
                .await
                .unwrap();
        }
        let attempts_after_short_reads = ckpt.checkpoint_attempts.load(Ordering::Relaxed);
        assert!(
            attempts_after_short_reads.saturating_sub(attempts_before) <= 2,
            "24 short reads while a long reader is active must not trigger a wakeup storm: before={attempts_before}, after={attempts_after_short_reads}"
        );

        // Release the long reader (active_reads drops to 0) -> immediate wake & convergence.
        pin_release_tx.send(()).unwrap();
        pin_task.await.unwrap().unwrap();

        let mut converged = false;
        for _ in 0..40 {
            if !ckpt.needs_converge.load(Ordering::Acquire) {
                converged = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            converged,
            "releasing the last active reader must immediately wake and converge PASSIVE checkpoint"
        );
        conn.close().await.unwrap();
    }
}
