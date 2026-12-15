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

//! Desktop self-update controller shared across macOS, Windows and Linux.

pub(crate) mod prefs;
pub(crate) mod schedule;
#[cfg(test)]
mod tests;

use self::{
    prefs::{PersistedUpdaterState, PreferencesStore, UpdaterPreferences, UpdaterPreferencesPatch},
    schedule::{
        ActiveCountdownRef, ActiveWindow, COUNTDOWN_DURATION, CountdownTiming, LocalWallTime,
        ScheduleAction, SchedulerTracker, SystemWallClock, WallClock, active_window,
    },
};
use maka_updater::{
    AvailableUpdate, BuildInfo, Channel, FetchedReleaseNotes, Progress, StagedUpdate,
};
use nsh_engine::{HostChannel, JsonValue};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    future::Future,
    path::PathBuf,
    pin::Pin,
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    runtime::Handle,
    sync::{Notify, mpsc, oneshot, watch},
};
use uuid::Uuid;

const INITIAL_CHECK_DELAY: Duration = Duration::from_secs(8);
const NIGHTLY_CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60);
const RELEASE_CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(250);
const SCHEDULER_POLL_INTERVAL: Duration = Duration::from_secs(15);
const COUNTDOWN_DRIFT_POLL_INTERVAL: Duration = Duration::from_secs(1);

pub(crate) fn can_background_recheck(status: Status) -> bool {
    matches!(
        status,
        Status::Idle | Status::UpToDate | Status::Available | Status::Ready
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Status {
    Idle,
    UpToDate,
    Checking,
    Available,
    Downloading,
    Ready,
    Installing,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ScheduledCountdown {
    pub version: String,
    pub ends_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WhatsNewSnapshot {
    pub current_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_version: Option<String>,
    pub should_present: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub highlights_localized: Option<BTreeMap<String, String>>,
    pub release_url: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Snapshot {
    pub channel: Channel,
    pub current_version: String,
    pub can_install: bool,
    pub status: Status,
    pub available: Option<AvailableUpdate>,
    pub progress: Option<Progress>,
    pub error: Option<String>,
    pub preferences: UpdaterPreferences,
    pub countdown: Option<ScheduledCountdown>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub whats_new: Option<WhatsNewSnapshot>,
}

struct ActiveCountdown {
    generation: u64,
    version: String,
    timing: CountdownTiming,
}

impl ActiveCountdown {
    fn to_public(&self) -> ScheduledCountdown {
        ScheduledCountdown {
            version: self.version.clone(),
            ends_at_ms: self.timing.ends_at_ms,
        }
    }
}

pub(crate) struct State {
    #[cfg(target_os = "macos")]
    desktop_restarting: bool,
    refresh_in_flight: bool,
    pending_background_check: bool,
    snapshot: Snapshot,
    staged: Option<StagedUpdate>,
    prefs_store: PreferencesStore,
    scheduler: SchedulerTracker,
    active_countdown: Option<ActiveCountdown>,
    countdown_generation: u64,
}

impl State {
    fn desktop_restarting(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.desktop_restarting
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    pub(crate) fn scheduled_restart_allowed(&self) -> bool {
        !self.desktop_restarting()
            && self.snapshot.channel != Channel::Dev
            && self.snapshot.can_install
            && self.snapshot.preferences.auto_check_and_download
            && self.snapshot.preferences.scheduled_restart_enabled
    }

    pub(crate) fn can_run_scheduled_countdown(&self, version: &str, window: &ActiveWindow) -> bool {
        self.scheduled_restart_allowed()
            && self.snapshot.status == Status::Ready
            && window.matches_scheduled_time(&self.snapshot.preferences.scheduled_restart_time)
            && self
                .snapshot
                .available
                .as_ref()
                .is_some_and(|available| available.version == version)
            && !self
                .prefs_store
                .is_blocked_for(version, &window.window_date)
    }

    pub(crate) fn is_active_countdown_valid(&self, now: LocalWallTime, mono_now: Instant) -> bool {
        self.active_countdown.as_ref().is_some_and(|active| {
            self.can_run_scheduled_countdown(&active.version, &active.timing.window)
                && active.timing.is_on_track(now, mono_now)
        })
    }

    pub(crate) fn is_ready_older_than(&self, candidate_version: &str) -> bool {
        if self.desktop_restarting() {
            return false;
        }
        self.active_countdown.is_none()
            && self.snapshot.status == Status::Ready
            && self.staged.is_some()
            && self.snapshot.available.as_ref().is_some_and(|staged| {
                maka_updater::is_newer_version(candidate_version, &staged.version)
            })
    }

    fn snapshot(&self) -> Snapshot {
        let mut snapshot = self.snapshot.clone();
        snapshot.countdown = self
            .active_countdown
            .as_ref()
            .map(ActiveCountdown::to_public);
        snapshot
    }
}

type IdleProbeFn = Arc<
    dyn Fn(PathBuf, Uuid) -> Pin<Box<dyn Future<Output = Result<bool, String>> + Send>>
        + Send
        + Sync,
>;

type ReleaseNotesFetchFn = Arc<
    dyn Fn(
            BuildInfo,
            String,
        )
            -> Pin<Box<dyn Future<Output = Result<Option<FetchedReleaseNotes>, String>> + Send>>
        + Send
        + Sync,
>;

struct RuntimeHooks {
    clock: Arc<dyn WallClock>,
    is_host_idle: IdleProbeFn,
    fetch_release_notes: ReleaseNotesFetchFn,
    countdown_duration: Duration,
}

impl RuntimeHooks {
    fn production() -> Self {
        Self {
            clock: Arc::new(SystemWallClock),
            is_host_idle: Arc::new(|endpoint, epoch| {
                Box::pin(async move {
                    maka_updater::is_host_idle(&endpoint, epoch)
                        .await
                        .map_err(|error| error.to_string())
                })
            }),
            fetch_release_notes: Arc::new(|info, version| {
                Box::pin(async move {
                    maka_updater::fetch_release_notes(&info, &version)
                        .await
                        .map_err(|error| error.to_string())
                })
            }),
            countdown_duration: COUNTDOWN_DURATION,
        }
    }
}

struct SwapState {
    in_flight: bool,
    closing: bool,
}

struct SwapFence {
    state: Mutex<SwapState>,
    done: Condvar,
}

impl SwapFence {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(SwapState {
                in_flight: false,
                closing: false,
            }),
            done: Condvar::new(),
        })
    }

    fn try_begin(self: &Arc<Self>) -> Option<SwapGuard> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.closing {
            return None;
        }
        state.in_flight = true;
        Some(SwapGuard(Arc::clone(self)))
    }

    fn close_and_wait(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.closing = true;
        while state.in_flight {
            state = self.done.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }
}

struct SwapGuard(Arc<SwapFence>);

impl Drop for SwapGuard {
    fn drop(&mut self) {
        let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        state.in_flight = false;
        self.0.done.notify_all();
    }
}

struct DownloadSlot {
    closing: bool,
    active: Option<tokio::task::JoinHandle<()>>,
}

struct TempFileGuard(Option<PathBuf>);

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self(Some(path))
    }

    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

struct RefreshGuard(Arc<Controller>);

impl Drop for RefreshGuard {
    fn drop(&mut self) {
        self.0
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .refresh_in_flight = false;
    }
}

pub(crate) struct Controller {
    info: BuildInfo,
    root: PathBuf,
    active_host: watch::Receiver<(PathBuf, Uuid)>,
    updating: watch::Sender<bool>,
    exit: mpsc::UnboundedSender<()>,
    events: Arc<Mutex<Option<HostChannel>>>,
    runtime: Handle,
    hooks: RuntimeHooks,
    swap: Arc<SwapFence>,
    shutdown: watch::Sender<bool>,
    refresh_cancel: watch::Sender<u64>,
    countdown_cancel: watch::Sender<u64>,
    prefs_notify: Arc<Notify>,
    scheduler_notify: Arc<Notify>,
    persist_lock: tokio::sync::Mutex<()>,
    notes_fetch_lock: tokio::sync::Mutex<()>,
    downloads: Mutex<DownloadSlot>,
    state: Mutex<State>,
}

impl Controller {
    pub(crate) fn new(
        root: PathBuf,
        data_dir: PathBuf,
        active_host: watch::Receiver<(PathBuf, Uuid)>,
        updating: watch::Sender<bool>,
        exit: mpsc::UnboundedSender<()>,
        events: Arc<Mutex<Option<HostChannel>>>,
        runtime: Handle,
    ) -> Arc<Self> {
        maka_updater::remove_stale_leftovers();
        let info = BuildInfo::current();
        let can_install = info.channel != Channel::Dev && maka_updater::can_install();
        let controller = Self::build(
            info,
            can_install,
            root,
            data_dir,
            active_host,
            updating,
            exit,
            events,
            runtime.clone(),
            RuntimeHooks::production(),
        );
        if controller.info.channel != Channel::Dev {
            controller.spawn_seed_first_run_version();
            controller.spawn_background_check_loop();
            controller.spawn_scheduler_loop();
        }
        controller
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        info: BuildInfo,
        can_install: bool,
        root: PathBuf,
        data_dir: PathBuf,
        active_host: watch::Receiver<(PathBuf, Uuid)>,
        updating: watch::Sender<bool>,
        exit: mpsc::UnboundedSender<()>,
        events: Arc<Mutex<Option<HostChannel>>>,
        runtime: Handle,
        hooks: RuntimeHooks,
    ) -> Arc<Self> {
        let prefs_store = PreferencesStore::load(&data_dir);
        let preferences = prefs_store.preferences();
        let whats_new = Self::initial_whats_new(&info, &prefs_store);
        let snapshot = Snapshot {
            channel: info.channel,
            current_version: info.version.clone(),
            can_install,
            status: Status::Idle,
            available: None,
            progress: None,
            error: None,
            preferences,
            countdown: None,
            whats_new,
        };
        let (shutdown, _) = watch::channel(false);
        let (refresh_cancel, _) = watch::channel(0u64);
        let (countdown_cancel, _) = watch::channel(0u64);
        Arc::new(Self {
            info,
            root,
            active_host,
            updating,
            exit,
            events,
            runtime,
            hooks,
            swap: SwapFence::new(),
            shutdown,
            refresh_cancel,
            countdown_cancel,
            prefs_notify: Arc::new(Notify::new()),
            scheduler_notify: Arc::new(Notify::new()),
            persist_lock: tokio::sync::Mutex::new(()),
            notes_fetch_lock: tokio::sync::Mutex::new(()),
            downloads: Mutex::new(DownloadSlot {
                closing: false,
                active: None,
            }),
            state: Mutex::new(State {
                #[cfg(target_os = "macos")]
                desktop_restarting: false,
                refresh_in_flight: false,
                pending_background_check: false,
                snapshot,
                staged: None,
                prefs_store,
                scheduler: SchedulerTracker::default(),
                active_countdown: None,
                countdown_generation: 0,
            }),
        })
    }

    fn initial_whats_new(
        info: &BuildInfo,
        prefs_store: &PreferencesStore,
    ) -> Option<WhatsNewSnapshot> {
        if info.channel == Channel::Dev {
            return None;
        }
        let previous = prefs_store.last_seen_version();
        let upgraded = previous
            .filter(|prev| maka_updater::is_newer_version(&info.version, prev))
            .map(str::to_owned);
        let cached = prefs_store.cached_release_notes(&info.version);
        let release_url = cached
            .and_then(|entry| entry.url.clone())
            .unwrap_or_else(|| maka_updater::release_page_url(info, Some(&info.version)));
        // Present automatically only when an upgrade carries real user-facing highlights.
        let should_present = upgraded.is_some() && cached.is_some();
        Some(WhatsNewSnapshot {
            current_version: info.version.clone(),
            should_present,
            previous_version: upgraded,
            notes: cached.and_then(|entry| (!entry.notes.is_empty()).then(|| entry.notes.clone())),
            highlights_localized: cached.and_then(|entry| entry.highlights_localized.clone()),
            release_url,
        })
    }

    fn spawn_seed_first_run_version(self: &Arc<Self>) {
        if self.info.channel == Channel::Dev {
            return;
        }
        let needs_sync = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let presenting = guard
                .snapshot
                .whats_new
                .as_ref()
                .is_some_and(|wn| wn.should_present);
            !presenting
                && guard
                    .prefs_store
                    .plan_mark_version_seen(&self.info.version)
                    .is_some()
        };
        if !needs_sync {
            return;
        }
        let controller = Arc::clone(self);
        self.runtime.spawn(async move {
            let _ = controller.seed_first_run_version().await;
        });
    }

    pub(crate) async fn seed_first_run_version(&self) -> Result<(), String> {
        if self.info.channel == Channel::Dev {
            return Ok(());
        }
        let persist_guard = self.persist_lock.lock().await;
        let plan = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let presenting = guard
                .snapshot
                .whats_new
                .as_ref()
                .is_some_and(|wn| wn.should_present);
            if presenting {
                None
            } else {
                guard
                    .prefs_store
                    .plan_mark_version_seen(&self.info.version)
                    .map(|next| (guard.prefs_store.path().to_path_buf(), next))
            }
        };
        if let Some((path, next_state)) = plan {
            Self::persist_preferences_file(path, next_state.clone()).await?;
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.prefs_store.commit(next_state);
        }
        drop(persist_guard);
        Ok(())
    }

    pub(crate) async fn dismiss_whats_new(&self) -> Result<Snapshot, String> {
        if self.info.channel == Channel::Dev {
            return Ok(self.snapshot());
        }
        let persist_guard = self.persist_lock.lock().await;
        let plan = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .prefs_store
                .plan_mark_version_seen(&self.info.version)
                .map(|next| (guard.prefs_store.path().to_path_buf(), next))
        };
        if let Some((path, next_state)) = plan {
            Self::persist_preferences_file(path, next_state.clone()).await?;
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.prefs_store.commit(next_state);
        }
        let snapshot = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(wn) = guard.snapshot.whats_new.as_mut() {
                wn.should_present = false;
            }
            guard.snapshot()
        };
        drop(persist_guard);
        self.emit(&snapshot);
        Ok(snapshot)
    }

    pub(crate) async fn cache_release_notes(
        &self,
        version: &str,
        notes: &str,
        highlights_localized: Option<&BTreeMap<String, String>>,
        url: Option<&str>,
    ) -> Result<Snapshot, String> {
        if self.info.channel == Channel::Dev {
            return Ok(self.snapshot());
        }
        let persist_guard = self.persist_lock.lock().await;
        let plan = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .prefs_store
                .plan_cache_release_notes(version, notes, highlights_localized, url)
                .map(|next| (guard.prefs_store.path().to_path_buf(), next))
        };
        let mut changed_current = false;
        if let Some((path, next_state)) = plan {
            Self::persist_preferences_file(path, next_state.clone()).await?;
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.prefs_store.commit(next_state);
            if version == self.info.version
                && let Some((notes, localized, cached_url)) = guard
                    .prefs_store
                    .cached_release_notes(&self.info.version)
                    .map(|cached| {
                        (
                            (!cached.notes.is_empty()).then(|| cached.notes.clone()),
                            cached.highlights_localized.clone(),
                            cached.url.clone(),
                        )
                    })
                && let Some(wn) = guard.snapshot.whats_new.as_mut()
            {
                wn.notes = notes;
                wn.highlights_localized = localized;
                if let Some(cached_url) = cached_url {
                    wn.release_url = cached_url;
                }
                changed_current = true;
            }
        }
        let snapshot = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .snapshot();
        drop(persist_guard);
        if changed_current {
            self.emit(&snapshot);
        }
        Ok(snapshot)
    }

    fn spawn_cache_available_notes(self: &Arc<Self>, available: &AvailableUpdate) {
        if self.info.channel == Channel::Dev {
            return;
        }
        let highlights = available
            .highlights
            .as_deref()
            .and_then(maka_updater::truncate_release_notes);
        let highlights_localized = available
            .highlights_localized
            .as_ref()
            .and_then(maka_updater::sanitize_highlights_localized);
        if highlights.is_none() && highlights_localized.is_none() {
            return;
        }
        let version = available.version.clone();
        let release_url = available
            .release_url
            .clone()
            .unwrap_or_else(|| maka_updater::release_page_url(&self.info, Some(&version)));
        let controller = Arc::clone(self);
        self.runtime.spawn(async move {
            let _ = controller
                .cache_release_notes(
                    &version,
                    highlights.as_deref().unwrap_or(""),
                    highlights_localized.as_ref(),
                    Some(&release_url),
                )
                .await;
        });
    }

    async fn persist_available_notes_before_swap(&self) {
        if self.info.channel == Channel::Dev {
            return;
        }
        let pending = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.snapshot.available.as_ref().and_then(|available| {
                let highlights = available
                    .highlights
                    .as_deref()
                    .and_then(maka_updater::truncate_release_notes);
                let highlights_localized = available
                    .highlights_localized
                    .as_ref()
                    .and_then(maka_updater::sanitize_highlights_localized);
                if highlights.is_none() && highlights_localized.is_none() {
                    return None;
                }
                let release_url = available.release_url.clone().unwrap_or_else(|| {
                    maka_updater::release_page_url(&self.info, Some(&available.version))
                });
                Some((
                    available.version.clone(),
                    highlights,
                    highlights_localized,
                    release_url,
                ))
            })
        };
        if let Some((version, highlights, highlights_localized, release_url)) = pending {
            let _ = self
                .cache_release_notes(
                    &version,
                    highlights.as_deref().unwrap_or(""),
                    highlights_localized.as_ref(),
                    Some(&release_url),
                )
                .await;
        }
    }

    pub(crate) async fn load_release_notes(&self) -> Result<Snapshot, String> {
        let current = self.snapshot();
        if *self.shutdown.borrow()
            || self.info.channel == Channel::Dev
            || current
                .whats_new
                .as_ref()
                .is_none_or(|wn| wn.notes.is_some() || wn.highlights_localized.is_some())
        {
            return Ok(current);
        }
        let mut shutdown = self.shutdown.subscribe();
        let _fetch_guard = tokio::select! {
            biased;
            _ = shutdown.wait_for(|&closed| closed) => return Ok(self.snapshot()),
            guard = self.notes_fetch_lock.lock() => guard,
        };
        let current = self.snapshot();
        if *shutdown.borrow()
            || current
                .whats_new
                .as_ref()
                .is_none_or(|wn| wn.notes.is_some() || wn.highlights_localized.is_some())
        {
            return Ok(current);
        }
        let fetch_future =
            (self.hooks.fetch_release_notes)(self.info.clone(), self.info.version.clone());
        let fetched = tokio::select! {
            biased;
            _ = shutdown.wait_for(|&closed| closed) => return Ok(self.snapshot()),
            result = fetch_future => result?,
        };
        let Some(fetched) = fetched else {
            return Ok(self.snapshot());
        };
        if *shutdown.borrow() {
            return Ok(self.snapshot());
        }
        self.cache_release_notes(
            &fetched.version,
            &fetched.notes,
            fetched.highlights_localized.as_ref(),
            fetched.url.as_deref(),
        )
        .await
    }

    fn take_pending_background_check(&self) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut state.pending_background_check)
    }

    fn spawn_background_check_loop(self: &Arc<Self>) {
        let background = Arc::clone(self);
        let mut shutdown = self.shutdown.subscribe();
        let prefs_notify = Arc::clone(&self.prefs_notify);
        self.runtime.spawn(async move {
            let check_every = match background.info.channel {
                Channel::Nightly => NIGHTLY_CHECK_INTERVAL,
                Channel::Dev | Channel::Release => RELEASE_CHECK_INTERVAL,
            };
            let mut initial_done = false;
            loop {
                if *shutdown.borrow() {
                    return;
                }
                if !background.auto_check_and_download() {
                    tokio::select! {
                        biased;
                        _ = shutdown.wait_for(|&closed| closed) => return,
                        _ = prefs_notify.notified() => continue,
                    }
                }
                if !background.take_pending_background_check() {
                    let delay = if initial_done {
                        check_every
                    } else {
                        INITIAL_CHECK_DELAY
                    };
                    let sleep = tokio::time::sleep(delay);
                    tokio::pin!(sleep);
                    let mut disabled_while_waiting = false;
                    loop {
                        tokio::select! {
                            biased;
                            _ = shutdown.wait_for(|&closed| closed) => return,
                            _ = &mut sleep => break,
                            _ = prefs_notify.notified() => {
                                if !background.auto_check_and_download() {
                                    disabled_while_waiting = true;
                                    break;
                                }
                                if background.take_pending_background_check() {
                                    break;
                                }
                            }
                        }
                    }
                    if disabled_while_waiting || !background.auto_check_and_download() {
                        continue;
                    }
                }
                initial_done = true;
                let snapshot = background.snapshot();
                if can_background_recheck(snapshot.status) {
                    background.check(false).await;
                }
            }
        });
    }

    fn spawn_scheduler_loop(self: &Arc<Self>) {
        let controller = Arc::clone(self);
        let mut shutdown = self.shutdown.subscribe();
        let notify = Arc::clone(&self.scheduler_notify);
        self.runtime.spawn(async move {
            let mut interval = tokio::time::interval(SCHEDULER_POLL_INTERVAL);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            interval.tick().await;
            loop {
                tokio::select! {
                    biased;
                    _ = shutdown.wait_for(|&closed| closed) => return,
                    _ = notify.notified() => {}
                    _ = interval.tick() => {}
                }
                if *shutdown.borrow() {
                    return;
                }
                controller.step_scheduler().await;
            }
        });
    }

    fn auto_check_and_download(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .snapshot
            .preferences
            .auto_check_and_download
    }

    pub(crate) fn runtime(&self) -> &Handle {
        &self.runtime
    }

    pub(crate) fn snapshot(&self) -> Snapshot {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .snapshot()
    }

    fn emit(&self, snapshot: &Snapshot) {
        if let Ok(value) = serde_json::to_value(snapshot)
            && let Some(channel) = self
                .events
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
        {
            let _ = channel.send("updater.state", value);
        }
    }

    fn update_snapshot(&self, mutate: impl FnOnce(&mut State)) -> Snapshot {
        let snapshot = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            mutate(&mut guard);
            guard.snapshot()
        };
        self.emit(&snapshot);
        snapshot
    }

    async fn persist_preferences_file(
        path: PathBuf,
        next: PersistedUpdaterState,
    ) -> Result<(), String> {
        tokio::task::spawn_blocking(move || prefs::persist_state(&path, &next))
            .await
            .map_err(|error| format!("Updater preferences persistence task failed: {error}"))?
    }

    pub(crate) async fn set_preferences(
        &self,
        patch: UpdaterPreferencesPatch,
    ) -> Result<Snapshot, String> {
        let persist_guard = self.persist_lock.lock().await;
        let (path, next_state) = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let next_state = guard.prefs_store.plan_patch(patch)?;
            (guard.prefs_store.path().to_path_buf(), next_state)
        };
        Self::persist_preferences_file(path, next_state.clone()).await?;
        let (snapshot, cancel_countdown) = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let prev_auto_check = guard.snapshot.preferences.auto_check_and_download;
            guard.prefs_store.commit(next_state);
            let next_prefs = guard.prefs_store.preferences();
            guard.snapshot.preferences = next_prefs.clone();
            if !prev_auto_check && next_prefs.auto_check_and_download {
                guard.pending_background_check = true;
            } else if !next_prefs.auto_check_and_download {
                guard.pending_background_check = false;
            }
            let cancel_countdown = guard.active_countdown.as_ref().is_some_and(|active| {
                !guard.can_run_scheduled_countdown(&active.version, &active.timing.window)
            });
            if cancel_countdown {
                guard.active_countdown = None;
            }
            if !next_prefs.auto_check_and_download || !next_prefs.scheduled_restart_enabled {
                guard.scheduler.clear_busy();
            }
            (guard.snapshot(), cancel_countdown)
        };
        drop(persist_guard);
        if cancel_countdown {
            self.countdown_cancel
                .send_modify(|generation| *generation += 1);
        }
        self.emit(&snapshot);
        self.prefs_notify.notify_one();
        self.scheduler_notify.notify_one();
        Ok(snapshot)
    }

    pub(crate) async fn cancel_scheduled_restart(&self) -> Result<Snapshot, String> {
        let persist_guard = self.persist_lock.lock().await;
        let now = self.hooks.clock.local_now();
        let (path, next_state) = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.snapshot.status == Status::Installing {
                return Err("Scheduled update installation is already in progress.".into());
            }
            let target = if let Some(active) = &guard.active_countdown {
                Some((
                    active.version.clone(),
                    active.timing.window.window_date.clone(),
                ))
            } else if guard.snapshot.status == Status::Ready {
                guard.snapshot.available.as_ref().and_then(|available| {
                    active_window(now, &guard.snapshot.preferences.scheduled_restart_time)
                        .map(|window| (available.version.clone(), window.window_date))
                })
            } else {
                None
            };
            let Some((version, window_date)) = target else {
                return Ok(guard.snapshot());
            };
            (
                guard.prefs_store.path().to_path_buf(),
                guard.prefs_store.plan_skip(&version, &window_date),
            )
        };
        Self::persist_preferences_file(path, next_state.clone()).await?;
        let (snapshot, cancelled) = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.prefs_store.commit(next_state);
            let cancelled = guard.active_countdown.take().is_some();
            (guard.snapshot(), cancelled)
        };
        drop(persist_guard);
        if cancelled {
            self.countdown_cancel
                .send_modify(|generation| *generation += 1);
        }
        self.emit(&snapshot);
        self.scheduler_notify.notify_one();
        Ok(snapshot)
    }

    pub(crate) async fn step_scheduler(self: &Arc<Self>) {
        if *self.shutdown.borrow() {
            return;
        }
        let now = self.hooks.clock.local_now();
        let mono_now = self.hooks.clock.monotonic_now();
        let action = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let eligible = guard.scheduled_restart_allowed();
            let State {
                snapshot,
                prefs_store,
                scheduler,
                active_countdown,
                ..
            } = &mut *guard;
            let ready_version = snapshot.available.as_ref().map(|a| a.version.as_str());
            let active_ref = active_countdown.as_ref().map(|c| ActiveCountdownRef {
                version: &c.version,
                timing: &c.timing,
            });
            scheduler.evaluate(
                now,
                mono_now,
                eligible,
                &snapshot.preferences.scheduled_restart_time,
                snapshot.status,
                ready_version,
                |version, window_date| prefs_store.is_blocked_for(version, window_date),
                active_ref,
            )
        };

        match action {
            ScheduleAction::Noop => {}
            ScheduleAction::CancelCountdown => {
                self.cancel_active_countdown_without_skip();
            }
            ScheduleAction::TriggerCheck { window_date } => {
                {
                    let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    guard.scheduler.note_check_triggered(&window_date);
                }
                self.check(false).await;
            }
            ScheduleAction::TriggerDownload { window_date } => {
                let available = {
                    let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    guard.scheduler.note_download_triggered(&window_date);
                    if guard.snapshot.status != Status::Available || !guard.snapshot.can_install {
                        None
                    } else if let Some(available) = guard.snapshot.available.clone() {
                        guard.snapshot.status = Status::Downloading;
                        guard.snapshot.progress = Some(Progress {
                            received: 0,
                            total: available.size,
                        });
                        guard.snapshot.error = None;
                        guard.staged = None;
                        let snapshot = guard.snapshot();
                        drop(guard);
                        self.emit(&snapshot);
                        Some(available)
                    } else {
                        None
                    }
                };
                if let Some(available) = available {
                    let _ = self.spawn_download(available, false);
                }
            }
            ScheduleAction::ProbeHostIdle { version, window } => {
                let (endpoint, epoch) = self.active_host.borrow().clone();
                let idle = (self.hooks.is_host_idle)(endpoint, epoch)
                    .await
                    .unwrap_or(false);
                if idle {
                    self.begin_countdown(version, window);
                } else {
                    let busy_at = self.hooks.clock.monotonic_now();
                    self.state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .scheduler
                        .note_busy(&window.window_date, busy_at);
                }
            }
        }
    }

    fn cancel_active_countdown_without_skip(&self) {
        let snapshot = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.active_countdown.take().is_none() {
                return;
            }
            guard.snapshot()
        };
        self.countdown_cancel
            .send_modify(|generation| *generation += 1);
        self.emit(&snapshot);
    }

    fn abort_countdown_on_drift(&self, generation: u64, window_date: &str, mono_now: Instant) {
        let snapshot = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard
                .active_countdown
                .as_ref()
                .is_none_or(|active| active.generation != generation)
            {
                return;
            }
            guard.active_countdown = None;
            guard.scheduler.note_busy(window_date, mono_now);
            guard.snapshot()
        };
        self.emit(&snapshot);
    }

    fn begin_countdown(self: &Arc<Self>, version: String, window: ActiveWindow) {
        let now = self.hooks.clock.local_now();
        let mono_now = self.hooks.clock.monotonic_now();
        let duration = self.hooks.countdown_duration;
        let timing = CountdownTiming::new(window.clone(), now, mono_now, duration);
        let (snapshot, generation) = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.active_countdown.is_some()
                || !guard.can_run_scheduled_countdown(&version, &window)
                || active_window(now, &guard.snapshot.preferences.scheduled_restart_time).as_ref()
                    != Some(&window)
            {
                return;
            }
            guard.countdown_generation += 1;
            let generation = guard.countdown_generation;
            guard.active_countdown = Some(ActiveCountdown {
                generation,
                version,
                timing: timing.clone(),
            });
            (guard.snapshot(), generation)
        };
        self.emit(&snapshot);

        let controller = Arc::clone(self);
        let mut shutdown = self.shutdown.subscribe();
        let mut cancel_rx = self.countdown_cancel.subscribe();
        let _ = cancel_rx.borrow_and_update();
        let sleep_deadline = tokio::time::Instant::now() + duration;
        self.runtime.spawn(async move {
            loop {
                let remaining =
                    sleep_deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    break;
                }
                let slice = remaining.min(COUNTDOWN_DRIFT_POLL_INTERVAL);
                tokio::select! {
                    biased;
                    _ = shutdown.wait_for(|&closed| closed) => return,
                    _ = cancel_rx.changed() => return,
                    _ = tokio::time::sleep(slice) => {}
                }
                let wall_now = controller.hooks.clock.local_now();
                let mono_now = controller.hooks.clock.monotonic_now();
                if !timing.is_on_track(wall_now, mono_now) {
                    controller.abort_countdown_on_drift(
                        generation,
                        &timing.window.window_date,
                        mono_now,
                    );
                    return;
                }
            }
            controller.complete_countdown(generation).await;
        });
    }

    async fn complete_countdown(self: &Arc<Self>, generation: u64) {
        if *self.shutdown.borrow() {
            return;
        }
        let now = self.hooks.clock.local_now();
        let mono_now = self.hooks.clock.monotonic_now();
        let candidate = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let valid = guard
                .active_countdown
                .as_ref()
                .is_some_and(|active| active.generation == generation)
                && guard.is_active_countdown_valid(now, mono_now);
            if !valid {
                if guard
                    .active_countdown
                    .as_ref()
                    .is_some_and(|active| active.generation == generation)
                {
                    let active = guard.active_countdown.take().expect("checked active");
                    if !active.timing.is_on_track(now, mono_now) {
                        guard
                            .scheduler
                            .note_busy(&active.timing.window.window_date, mono_now);
                    }
                    let snapshot = guard.snapshot();
                    drop(guard);
                    self.emit(&snapshot);
                }
                return;
            }
            let active = guard.active_countdown.as_ref().expect("validated active");
            (active.version.clone(), active.timing.window.clone())
        };
        let (version, window) = candidate;

        let (endpoint, epoch) = self.active_host.borrow().clone();
        let still_idle = (self.hooks.is_host_idle)(endpoint, epoch)
            .await
            .unwrap_or(false);
        if !still_idle {
            let busy_at = self.hooks.clock.monotonic_now();
            let snapshot = {
                let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if guard
                    .active_countdown
                    .as_ref()
                    .is_none_or(|active| active.generation != generation)
                {
                    return;
                }
                guard.active_countdown = None;
                guard.scheduler.note_busy(&window.window_date, busy_at);
                guard.snapshot()
            };
            self.emit(&snapshot);
            return;
        }
        if *self.shutdown.borrow() {
            return;
        }

        enum CommitPlan {
            Abort {
                emit: Option<Snapshot>,
            },
            Proceed {
                staged: StagedUpdate,
                path: PathBuf,
                next_state: PersistedUpdaterState,
            },
        }

        let persist_guard = self.persist_lock.lock().await;
        let now_after_probe = self.hooks.clock.local_now();
        let mono_now = self.hooks.clock.monotonic_now();
        let plan = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let matches_active = guard.active_countdown.as_ref().is_some_and(|active| {
                active.generation == generation
                    && active.version == version
                    && active.timing.window == window
            });
            if !matches_active {
                CommitPlan::Abort { emit: None }
            } else {
                let invariants_hold = !*self.shutdown.borrow()
                    && guard.is_active_countdown_valid(now_after_probe, mono_now)
                    && guard.staged.is_some();

                if !invariants_hold {
                    let active = guard.active_countdown.take().expect("matched active");
                    if !active.timing.is_on_track(now_after_probe, mono_now) {
                        guard
                            .scheduler
                            .note_busy(&active.timing.window.window_date, mono_now);
                    }
                    CommitPlan::Abort {
                        emit: Some(guard.snapshot()),
                    }
                } else {
                    guard.active_countdown = None;
                    let staged = guard.staged.take().expect("validated staged update");
                    guard.snapshot.status = Status::Installing;
                    guard.snapshot.error = None;
                    let path = guard.prefs_store.path().to_path_buf();
                    let next_state = guard
                        .prefs_store
                        .plan_attempt(&version, &window.window_date);
                    CommitPlan::Proceed {
                        staged,
                        path,
                        next_state,
                    }
                }
            }
        };

        let (staged, path, next_state) = match plan {
            CommitPlan::Abort { emit } => {
                drop(persist_guard);
                if let Some(snapshot) = emit {
                    self.emit(&snapshot);
                }
                return;
            }
            CommitPlan::Proceed {
                staged,
                path,
                next_state,
            } => (staged, path, next_state),
        };

        if let Err(error) = Self::persist_preferences_file(path, next_state.clone()).await {
            let shutdown = *self.shutdown.borrow();
            if shutdown {
                drop(persist_guard);
                let _ = tokio::task::spawn_blocking(move || drop(staged)).await;
                return;
            }
            let snapshot = {
                let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                guard.staged = Some(staged);
                guard.snapshot.status = Status::Ready;
                guard.snapshot.error = Some(error);
                guard.snapshot()
            };
            drop(persist_guard);
            self.emit(&snapshot);
            return;
        }

        let installing_snapshot = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.prefs_store.commit(next_state);
            guard.snapshot()
        };
        drop(persist_guard);

        if *self.shutdown.borrow() {
            let _ = tokio::task::spawn_blocking(move || drop(staged)).await;
            return;
        }
        self.emit(&installing_snapshot);

        let _ = self
            .install_and_restart_scheduled(staged, &version, &window.window_date)
            .await;
    }

    pub(crate) async fn check(self: &Arc<Self>, user_initiated: bool) -> Snapshot {
        if self.info.channel == Channel::Dev {
            return self.snapshot();
        }
        if !user_initiated && !self.auto_check_and_download() {
            return self.snapshot();
        }
        let refresh = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.snapshot.status == Status::Ready {
                if guard.refresh_in_flight || guard.active_countdown.is_some() {
                    return guard.snapshot();
                }
                let Some(staged_version) = guard
                    .snapshot
                    .available
                    .as_ref()
                    .map(|available| available.version.clone())
                else {
                    return guard.snapshot();
                };
                guard.refresh_in_flight = true;
                Some((
                    staged_version,
                    RefreshGuard(Arc::clone(self)),
                    self.refresh_cancel.subscribe(),
                ))
            } else {
                if matches!(
                    guard.snapshot.status,
                    Status::Checking | Status::Downloading | Status::Installing
                ) {
                    return guard.snapshot();
                }
                guard.snapshot.status = Status::Checking;
                guard.snapshot.error = None;
                let snapshot = guard.snapshot();
                drop(guard);
                self.emit(&snapshot);
                None
            }
        };

        let result = maka_updater::check(&self.info)
            .await
            .map_err(|error| error.to_string());
        let can_install = matches!(&result, Ok(Some(_))) && maka_updater::can_install();
        if let Some((staged_version, refresh_guard, cancel)) = refresh {
            if self.auto_check_and_download()
                && !cancel.has_changed().unwrap_or(true)
                && let Some(newer) = self.plan_ready_refresh(&staged_version, result, can_install)
            {
                let _ = self.spawn_refresh_download(newer, refresh_guard, cancel);
            }
            return self.snapshot();
        }
        let (snapshot, auto_download) =
            self.apply_check_result(result, can_install, user_initiated);
        if let Some(available) = snapshot.available.as_ref() {
            self.spawn_cache_available_notes(available);
        }
        if let Some(available) = auto_download {
            let _ = self.spawn_download(available, user_initiated);
        }
        snapshot
    }

    fn plan_ready_refresh(
        &self,
        staged_version: &str,
        result: Result<Option<AvailableUpdate>, String>,
        can_install: bool,
    ) -> Option<AvailableUpdate> {
        let Ok(Some(available)) = result else {
            return None;
        };
        if !can_install || !maka_updater::is_newer_version(&available.version, staged_version) {
            return None;
        }
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let still_stale = guard.active_countdown.is_none()
            && guard.snapshot.status == Status::Ready
            && guard.staged.is_some()
            && guard.snapshot.available.as_ref().is_some_and(|staged| {
                maka_updater::is_newer_version(&available.version, &staged.version)
            });
        still_stale.then_some(available)
    }

    fn apply_check_result(
        &self,
        result: Result<Option<AvailableUpdate>, String>,
        can_install: bool,
        user_initiated: bool,
    ) -> (Snapshot, Option<AvailableUpdate>) {
        let auto_download_enabled = self.auto_check_and_download();
        match result {
            Ok(Some(available)) if can_install && auto_download_enabled => {
                let to_download = available.clone();
                let snapshot = self.update_snapshot(|state| {
                    state.staged = None;
                    state.snapshot.can_install = true;
                    state.snapshot.status = Status::Downloading;
                    state.snapshot.available = Some(available);
                    state.snapshot.progress = Some(Progress {
                        received: 0,
                        total: to_download.size,
                    });
                    state.snapshot.error = None;
                });
                (snapshot, Some(to_download))
            }
            Ok(Some(available)) => {
                let snapshot = self.update_snapshot(|state| {
                    state.snapshot.can_install = can_install;
                    state.snapshot.status = Status::Available;
                    state.snapshot.available = Some(available);
                    state.snapshot.progress = None;
                    state.snapshot.error = None;
                });
                (snapshot, None)
            }
            Ok(None) => {
                let snapshot = self.update_snapshot(|state| {
                    state.snapshot.status = Status::UpToDate;
                    state.snapshot.available = None;
                    state.snapshot.progress = None;
                    state.snapshot.error = None;
                });
                (snapshot, None)
            }
            Err(message) => {
                let snapshot = if !user_initiated {
                    // Background checks stay quiet on transient network/offline failures.
                    self.update_snapshot(|state| {
                        state.snapshot.status = Status::Idle;
                        state.snapshot.progress = None;
                        state.snapshot.error = None;
                    })
                } else {
                    self.update_snapshot(|state| {
                        state.snapshot.status = Status::Error;
                        state.snapshot.progress = None;
                        state.snapshot.error = Some(message);
                    })
                };
                (snapshot, None)
            }
        }
    }

    pub(crate) async fn download(self: &Arc<Self>) -> Result<Snapshot, String> {
        if *self.shutdown.borrow() {
            return Err("Desktop is exiting; update download cancelled.".into());
        }
        let available = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.snapshot.status == Status::Ready {
                return Ok(guard.snapshot());
            }
            if matches!(
                guard.snapshot.status,
                Status::Downloading | Status::Installing
            ) {
                return Err("An update operation is already in progress.".into());
            }
            let Some(available) = guard.snapshot.available.clone() else {
                return Err("No update is currently available.".into());
            };
            guard.snapshot.status = Status::Downloading;
            guard.snapshot.progress = Some(Progress {
                received: 0,
                total: available.size,
            });
            guard.snapshot.error = None;
            guard.staged = None;
            let snapshot = guard.snapshot();
            drop(guard);
            self.emit(&snapshot);
            available
        };

        let Some(result_rx) = self.spawn_download(available, true) else {
            return Err("Desktop is exiting; update download cancelled.".into());
        };
        result_rx
            .await
            .unwrap_or_else(|_| Err("Update download task stopped unexpectedly.".into()))
    }

    fn spawn_download(
        self: &Arc<Self>,
        available: AvailableUpdate,
        user_initiated: bool,
    ) -> Option<oneshot::Receiver<Result<Snapshot, String>>> {
        let downloader = Arc::clone(self);
        self.spawn_download_task(async move {
            downloader.perform_download(available, user_initiated).await
        })
    }

    fn spawn_refresh_download(
        self: &Arc<Self>,
        available: AvailableUpdate,
        refresh_guard: RefreshGuard,
        cancel: watch::Receiver<u64>,
    ) -> Option<oneshot::Receiver<Result<Snapshot, String>>> {
        let downloader = Arc::clone(self);
        self.spawn_download_task(async move {
            let _refresh_guard = refresh_guard;
            downloader.perform_refresh_download(available, cancel).await
        })
    }

    fn spawn_download_task<F>(
        &self,
        future: F,
    ) -> Option<oneshot::Receiver<Result<Snapshot, String>>>
    where
        F: Future<Output = Result<Snapshot, String>> + Send + 'static,
    {
        let mut slot = self.downloads.lock().unwrap_or_else(|e| e.into_inner());
        if slot.closing {
            return None;
        }
        let (tx, rx) = oneshot::channel();
        let handle = self.runtime.spawn(async move {
            let _ = tx.send(future.await);
        });
        slot.active = Some(handle);
        Some(rx)
    }

    async fn perform_download(
        self: &Arc<Self>,
        available: AvailableUpdate,
        user_initiated: bool,
    ) -> Result<Snapshot, String> {
        let installation = match maka_updater::current_installation() {
            Ok(install) if install.can_install() => install,
            Ok(_) => {
                let message =
                    "This installation directory is read-only; download the update manually."
                        .to_owned();
                self.fail_download(user_initiated, &message, true);
                return Err(message);
            }
            Err(error) => {
                let message = error.to_string();
                self.fail_download(user_initiated, &message, false);
                return Err(message);
            }
        };

        let download_dir = std::env::temp_dir().join("maka-updates");
        self.perform_download_with(
            available,
            user_initiated,
            download_dir,
            move |archive| async move {
                maka_updater::stage(installation, archive)
                    .await
                    .map_err(|error| error.to_string())
            },
        )
        .await
    }

    async fn perform_download_with<S, Fut>(
        self: &Arc<Self>,
        available: AvailableUpdate,
        user_initiated: bool,
        download_dir: PathBuf,
        stage: S,
    ) -> Result<Snapshot, String>
    where
        S: FnOnce(PathBuf) -> Fut,
        Fut: Future<Output = Result<StagedUpdate, String>>,
    {
        let mut shutdown = self.shutdown.subscribe();
        if *shutdown.borrow() {
            return Err("Update cancelled during shutdown.".into());
        }

        let mut last_emit = Instant::now() - PROGRESS_EMIT_INTERVAL;
        // Cancel only the in-flight HTTP transfer on shutdown so its `.part` guard cleans up
        // promptly; once staging begins, shutdown waits for unpack and archive removal together.
        let download_result = tokio::select! {
            biased;
            _ = shutdown.wait_for(|&closed| closed) => {
                return Err("Update cancelled during shutdown.".into());
            }
            result = maka_updater::download(&available, &download_dir, |progress| {
                let finished = progress
                    .total
                    .is_some_and(|total| progress.received >= total);
                if finished || last_emit.elapsed() >= PROGRESS_EMIT_INTERVAL {
                    last_emit = Instant::now();
                    let snapshot = {
                        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                        guard.snapshot.progress = Some(progress);
                        guard.snapshot()
                    };
                    self.emit(&snapshot);
                }
            }) => result,
        };
        let archive = match download_result {
            Ok(path) => path,
            Err(error) => {
                let message = error.to_string();
                self.fail_download(user_initiated, &message, false);
                return Err(message);
            }
        };
        let mut archive_guard = TempFileGuard::new(archive.clone());
        if *shutdown.borrow() {
            let _ = tokio::fs::remove_file(&archive).await;
            archive_guard.disarm();
            return Err("Update cancelled during shutdown.".into());
        }

        let staged_result = stage(archive.clone()).await;
        // stage() unpacks into its own scratch directory and no longer references the archive;
        // remove it immediately so deferring restart or exiting during staging leaves no stale
        // downloads behind.
        let _ = tokio::fs::remove_file(&archive).await;
        archive_guard.disarm();
        let staged = match staged_result {
            Ok(staged) => staged,
            Err(message) => {
                if *shutdown.borrow() {
                    return Err("Update cancelled during shutdown.".into());
                }
                self.fail_download(user_initiated, &message, false);
                return Err(message);
            }
        };

        if *shutdown.borrow() {
            let _ = tokio::task::spawn_blocking(move || drop(staged)).await;
            return Err("Update cancelled during shutdown.".into());
        }

        let snapshot = self.update_snapshot(|state| {
            state.staged = Some(staged);
            state.snapshot.status = Status::Ready;
            state.snapshot.progress = None;
            state.snapshot.error = None;
        });
        // Wake the scheduled-restart controller immediately in case we are inside
        // an active maintenance window and waiting for download completion.
        self.scheduler_notify.notify_one();
        Ok(snapshot)
    }

    async fn perform_refresh_download(
        self: &Arc<Self>,
        available: AvailableUpdate,
        cancel: watch::Receiver<u64>,
    ) -> Result<Snapshot, String> {
        let Ok(installation) = maka_updater::current_installation() else {
            return Ok(self.snapshot());
        };
        if !installation.can_install() {
            return Ok(self.snapshot());
        }

        let download_dir = std::env::temp_dir().join("maka-updates");
        self.perform_refresh_download_with(
            available,
            download_dir,
            cancel,
            move |archive| async move {
                maka_updater::stage(installation, archive)
                    .await
                    .map_err(|error| error.to_string())
            },
        )
        .await
    }

    async fn perform_refresh_download_with<S, Fut>(
        self: &Arc<Self>,
        available: AvailableUpdate,
        download_dir: PathBuf,
        mut cancel: watch::Receiver<u64>,
        stage: S,
    ) -> Result<Snapshot, String>
    where
        S: FnOnce(PathBuf) -> Fut,
        Fut: Future<Output = Result<StagedUpdate, String>>,
    {
        let mut shutdown = self.shutdown.subscribe();
        if *shutdown.borrow() || cancel.has_changed().unwrap_or(true) {
            return Ok(self.snapshot());
        }

        // Keep the existing Ready update intact across both download and staging;
        // each stage() unpacks into its own scratch directory so any failure leaves
        // the previously staged build installable.
        let download_result = tokio::select! {
            biased;
            _ = shutdown.wait_for(|&closed| closed) => {
                return Ok(self.snapshot());
            }
            _ = cancel.changed() => {
                return Ok(self.snapshot());
            }
            result = maka_updater::download(&available, &download_dir, |_| {}) => result,
        };
        let archive = match download_result {
            Ok(path) => path,
            Err(_) => return Ok(self.snapshot()),
        };
        let mut archive_guard = TempFileGuard::new(archive.clone());
        let still_needed = !*shutdown.borrow()
            && !cancel.has_changed().unwrap_or(true)
            && self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_ready_older_than(&available.version);
        if !still_needed {
            let _ = tokio::fs::remove_file(&archive).await;
            archive_guard.disarm();
            return Ok(self.snapshot());
        }

        let staged_result = stage(archive.clone()).await;
        let _ = tokio::fs::remove_file(&archive).await;
        archive_guard.disarm();
        let new_staged = match staged_result {
            Ok(staged) => staged,
            Err(_) => return Ok(self.snapshot()),
        };

        if *shutdown.borrow() || cancel.has_changed().unwrap_or(true) {
            let _ = tokio::task::spawn_blocking(move || drop(new_staged)).await;
            return Ok(self.snapshot());
        }

        let (snapshot, replaced, unused) = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.is_ready_older_than(&available.version) {
                let old_staged = guard.staged.replace(new_staged);
                guard.snapshot.available = Some(available);
                guard.snapshot.progress = None;
                guard.snapshot.error = None;
                (guard.snapshot(), old_staged, None)
            } else {
                (guard.snapshot(), None, Some(new_staged))
            }
        };

        if let Some(unused) = unused {
            let _ = tokio::task::spawn_blocking(move || drop(unused)).await;
            return Ok(snapshot);
        }
        if let Some(available) = snapshot.available.as_ref() {
            self.spawn_cache_available_notes(available);
        }
        self.emit(&snapshot);
        self.scheduler_notify.notify_one();
        if let Some(old_staged) = replaced {
            let _ = tokio::task::spawn_blocking(move || drop(old_staged)).await;
        }
        Ok(snapshot)
    }

    fn fail_download(&self, user_initiated: bool, message: &str, read_only: bool) {
        if read_only {
            self.update_snapshot(|state| {
                state.snapshot.can_install = false;
                state.snapshot.progress = None;
                if user_initiated {
                    state.snapshot.status = Status::Error;
                    state.snapshot.error = Some(message.to_owned());
                } else {
                    state.snapshot.status = Status::Available;
                    state.snapshot.error = None;
                }
            });
            return;
        }
        if !user_initiated {
            // Silent background download failures reset to Idle so the periodic timer can retry.
            self.update_snapshot(|state| {
                state.snapshot.status = Status::Idle;
                state.snapshot.available = None;
                state.snapshot.progress = None;
                state.snapshot.error = None;
            });
            return;
        }
        self.update_snapshot(|state| {
            state.snapshot.status = Status::Error;
            state.snapshot.progress = None;
            state.snapshot.error = Some(message.to_owned());
        });
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn reserve_desktop_restart(&self) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.desktop_restarting || state.snapshot.status == Status::Installing {
            return false;
        }
        state.desktop_restarting = true;
        true
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn cancel_desktop_restart(&self) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .desktop_restarting = false;
    }

    pub(crate) async fn install_and_restart(&self) -> Result<(), String> {
        let (staged, had_countdown) = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            #[cfg(target_os = "macos")]
            if guard.desktop_restarting {
                return Err("The desktop is restarting.".into());
            }
            if guard.snapshot.status != Status::Ready {
                return Err("No verified update is ready to install.".into());
            }
            let Some(staged) = guard.staged.take() else {
                return Err("No staged update found.".into());
            };
            let had_countdown = guard.active_countdown.take().is_some();
            guard.snapshot.status = Status::Installing;
            guard.snapshot.error = None;
            let snapshot = guard.snapshot();
            drop(guard);
            self.emit(&snapshot);
            (staged, had_countdown)
        };
        if had_countdown {
            self.countdown_cancel
                .send_modify(|generation| *generation += 1);
        }
        self.refresh_cancel
            .send_modify(|generation| *generation += 1);

        self.persist_available_notes_before_swap().await;

        // Confirm the staged directory is still intact on disk before stopping the Host.
        if !staged.scratch_dir().is_dir() {
            let _ = tokio::task::spawn_blocking(move || drop(staged)).await;
            let message =
                "Staged update files are no longer on disk; please download the update again."
                    .to_owned();
            self.set_error(&message);
            return Err(message);
        }

        // Pause Host reconnection before stopping the Host so follow() does not
        // spawn the old Host binary while we swap files; clearing resumes it on failure.
        self.updating.send_replace(true);

        let (endpoint, epoch) = self.active_host.borrow().clone();
        let lease = match maka_updater::stop_host(&self.root, &endpoint, epoch).await {
            Ok(lease) => lease,
            Err(error) => {
                self.updating.send_replace(false);
                let message = error.to_string();
                self.update_snapshot(|state| {
                    state.staged = Some(staged);
                    state.snapshot.status = Status::Ready;
                    state.snapshot.error = Some(message.clone());
                });
                return Err(message);
            }
        };

        self.finish_swap_and_relaunch(staged, lease).await
    }

    async fn rollback_busy_scheduled_attempt(
        &self,
        staged: StagedUpdate,
        version: &str,
        window_date: &str,
    ) {
        let persist_guard = self.persist_lock.lock().await;
        let plan = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .prefs_store
                .plan_clear_attempt_if_matches(version, window_date)
                .map(|next_state| (guard.prefs_store.path().to_path_buf(), next_state))
        };
        let committed = match plan {
            Some((path, next_state)) => {
                match Self::persist_preferences_file(path, next_state.clone()).await {
                    Ok(()) => Some(next_state),
                    Err(error) => {
                        eprintln!(
                            "maka-desktop-shell: failed to clear scheduled restart attempt: {error}"
                        );
                        None
                    }
                }
            }
            None => None,
        };
        let busy_at = self.hooks.clock.monotonic_now();
        let shutdown = *self.shutdown.borrow();
        let (snapshot, dropped_staged) = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(next_state) = committed {
                guard.prefs_store.commit(next_state);
            }
            let dropped_staged = if shutdown {
                Some(staged)
            } else {
                guard.staged = Some(staged);
                None
            };
            guard.scheduler.note_busy(window_date, busy_at);
            guard.snapshot.status = Status::Ready;
            guard.snapshot.error = None;
            (guard.snapshot(), dropped_staged)
        };
        drop(persist_guard);
        if let Some(staged) = dropped_staged {
            let _ = tokio::task::spawn_blocking(move || drop(staged)).await;
        }
        self.emit(&snapshot);
    }

    async fn install_and_restart_scheduled(
        &self,
        staged: StagedUpdate,
        version: &str,
        window_date: &str,
    ) -> Result<(), String> {
        self.refresh_cancel
            .send_modify(|generation| *generation += 1);

        self.persist_available_notes_before_swap().await;

        if !staged.scratch_dir().is_dir() {
            let _ = tokio::task::spawn_blocking(move || drop(staged)).await;
            let message =
                "Staged update files are no longer on disk; please download the update again."
                    .to_owned();
            self.set_error(&message);
            return Err(message);
        }

        self.updating.send_replace(true);

        let (endpoint, epoch) = self.active_host.borrow().clone();
        // Scheduled auto-restart MUST NOT interrupt active runs, workers, or goals.
        let lease = match maka_updater::try_stop_host_if_idle(&self.root, &endpoint, epoch).await {
            Ok(Some(lease)) => lease,
            Ok(None) => {
                self.updating.send_replace(false);
                self.rollback_busy_scheduled_attempt(staged, version, window_date)
                    .await;
                return Ok(());
            }
            Err(error) => {
                self.updating.send_replace(false);
                let message = error.to_string();
                self.update_snapshot(|state| {
                    state.staged = Some(staged);
                    state.snapshot.status = Status::Ready;
                    state.snapshot.error = Some(message.clone());
                });
                return Err(message);
            }
        };

        self.finish_swap_and_relaunch(staged, lease).await
    }

    async fn finish_swap_and_relaunch(
        &self,
        staged: StagedUpdate,
        lease: maka_updater::RootLease,
    ) -> Result<(), String> {
        // Admit the swap only if desktop shutdown has not begun, then move both
        // the Root writer lease and SwapGuard into the blocking swap thread so
        // async cancellation cannot release the lease early.
        let Some(swap_guard) = self.swap.try_begin() else {
            drop(staged);
            drop(lease);
            self.updating.send_replace(false);
            return Err(
                "Desktop is exiting; update installation cancelled before file swap.".into(),
            );
        };
        let new_executable =
            match maka_updater::finish_with_guard(staged, (lease, swap_guard)).await {
                Ok(path) => path,
                Err(error) => {
                    self.updating.send_replace(false);
                    let message = error.to_string();
                    self.set_error(&message);
                    return Err(message);
                }
            };
        if let Err(error) = maka_updater::spawn_restarted_desktop(&new_executable, Some(&self.root))
        {
            self.updating.send_replace(false);
            let message = format!(
                "Update installed, but failed to relaunch automatically ({error}). Please restart Maka."
            );
            self.set_error(&message);
            return Err(message);
        }
        let _ = self.exit.send(());
        Ok(())
    }

    fn set_error(&self, message: &str) {
        self.update_snapshot(|state| {
            state.snapshot.status = Status::Error;
            state.snapshot.error = Some(message.to_owned());
        });
    }

    /// Closes admission for any new filesystem swap or download, waits for any
    /// in-flight swap to release its `RootLease`, cancels an active HTTP download
    /// so its `.part` file is cleaned up, and lets an in-progress stage finish
    /// unpacking and delete its downloaded archive before runtime shutdown.
    pub(crate) fn wait_for_in_flight_swap(&self) {
        self.swap.close_and_wait();
        let download = {
            let mut slot = self.downloads.lock().unwrap_or_else(|e| e.into_inner());
            slot.closing = true;
            slot.active.take()
        };
        self.shutdown.send_replace(true);
        self.countdown_cancel
            .send_modify(|generation| *generation += 1);
        self.prefs_notify.notify_one();
        self.scheduler_notify.notify_one();
        if let Some(handle) = download {
            if tokio::runtime::Handle::try_current().is_err() {
                let _ = self.runtime.block_on(handle);
            } else {
                let runtime = self.runtime.clone();
                let _ = std::thread::spawn(move || {
                    let _ = runtime.block_on(handle);
                })
                .join();
            }
        }
        let staged = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .staged
            .take();
        drop(staged);
    }

    pub(crate) fn snapshot_json(&self) -> JsonValue {
        serde_json::to_value(self.snapshot()).unwrap_or(JsonValue::Null)
    }
}
