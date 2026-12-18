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

use super::{
    ActiveCountdown, Controller, IdleProbeFn, ReleaseNotesFetchFn, RuntimeHooks, Status,
    can_background_recheck,
    prefs::{
        DEFAULT_SCHEDULED_RESTART_TIME, PREFERENCES_FILE, PreferencesStore, UpdaterPreferences,
        UpdaterPreferencesPatch, parse_hh_mm,
    },
    schedule::{
        ActiveCountdownRef, BUSY_RETRY_INTERVAL, COUNTDOWN_DURATION, CountdownTiming,
        LocalWallTime, ScheduleAction, SchedulerTracker, WallClock, active_window,
    },
};
use maka_updater::{AvailableUpdate, BuildInfo, Channel};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

struct FakeClock {
    inner: Mutex<(LocalWallTime, Instant)>,
}

impl FakeClock {
    fn new(local: LocalWallTime) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new((local, Instant::now())),
        })
    }

    fn set_local(&self, local: LocalWallTime) {
        self.inner.lock().unwrap().0 = local;
    }

    fn advance_mono(&self, delta: Duration) {
        self.inner.lock().unwrap().1 += delta;
    }
}

impl WallClock for FakeClock {
    fn local_now(&self) -> LocalWallTime {
        self.inner.lock().unwrap().0
    }

    fn monotonic_now(&self) -> Instant {
        self.inner.lock().unwrap().1
    }
}

fn sample_available(version: &str) -> AvailableUpdate {
    AvailableUpdate {
        version: version.to_owned(),
        notes: None,
        highlights: None,
        highlights_localized: None,
        release_url: None,
        url: format!("https://example.invalid/maka-{version}.tar.gz"),
        sha256: None,
        size: Some(1024),
    }
}

fn test_build_info(channel: Channel) -> BuildInfo {
    BuildInfo {
        channel,
        version: "0.3.0".into(),
        repo: "apache/maka".into(),
        public_key: None,
    }
}

struct TestHarness {
    _dir: tempfile::TempDir,
    data_dir: PathBuf,
    clock: Arc<FakeClock>,
    host_idle: Arc<AtomicBool>,
    probe_calls: Arc<AtomicUsize>,
    controller: Arc<Controller>,
}

impl TestHarness {
    fn new(local: LocalWallTime, channel: Channel, can_install: bool) -> Self {
        let clock = FakeClock::new(local);
        let host_idle = Arc::new(AtomicBool::new(true));
        let probe_calls = Arc::new(AtomicUsize::new(0));
        let idle_flag = Arc::clone(&host_idle);
        let probe_counter = Arc::clone(&probe_calls);
        let is_host_idle: IdleProbeFn = Arc::new(move |_endpoint, _epoch| {
            probe_counter.fetch_add(1, Ordering::SeqCst);
            let idle = idle_flag.load(Ordering::SeqCst);
            Box::pin(async move { Ok(idle) })
        });
        Self::with_probe(
            clock,
            host_idle,
            probe_calls,
            channel,
            can_install,
            is_host_idle,
        )
    }

    fn with_custom_probe(
        local: LocalWallTime,
        make_probe: impl FnOnce(Arc<FakeClock>, Arc<AtomicUsize>) -> IdleProbeFn,
    ) -> Self {
        let clock = FakeClock::new(local);
        let host_idle = Arc::new(AtomicBool::new(true));
        let probe_calls = Arc::new(AtomicUsize::new(0));
        let is_host_idle = make_probe(Arc::clone(&clock), Arc::clone(&probe_calls));
        Self::with_probe(
            clock,
            host_idle,
            probe_calls,
            Channel::Release,
            true,
            is_host_idle,
        )
    }

    fn with_probe(
        clock: Arc<FakeClock>,
        host_idle: Arc<AtomicBool>,
        probe_calls: Arc<AtomicUsize>,
        channel: Channel,
        can_install: bool,
        is_host_idle: IdleProbeFn,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("client");
        std::fs::create_dir_all(&data_dir).unwrap();
        let (_host_tx, host_rx) = watch::channel((dir.path().join("host.sock"), Uuid::new_v4()));
        let (updating_tx, _updating_rx) = watch::channel(false);
        let (exit_tx, _exit_rx) = mpsc::unbounded_channel();
        let hooks = RuntimeHooks {
            clock: Arc::clone(&clock) as Arc<dyn WallClock>,
            is_host_idle,
            fetch_release_notes: Arc::new(|_info, _version| Box::pin(async { Ok(None) })),
            countdown_duration: COUNTDOWN_DURATION,
        };
        let controller = Controller::build(
            test_build_info(channel),
            can_install,
            dir.path().to_path_buf(),
            data_dir.clone(),
            host_rx,
            updating_tx,
            exit_tx,
            Arc::new(Mutex::new(None)),
            tokio::runtime::Handle::current(),
            hooks,
        );
        Self {
            _dir: dir,
            data_dir,
            clock,
            host_idle,
            probe_calls,
            controller,
        }
    }

    fn set_ready(&self, version: &str) {
        self.controller.update_snapshot(|state| {
            state.snapshot.status = Status::Ready;
            state.snapshot.available = Some(sample_available(version));
            state.snapshot.error = None;
        });
    }

    fn active_countdown_generation(&self) -> Option<u64> {
        self.controller
            .state
            .lock()
            .unwrap()
            .active_countdown
            .as_ref()
            .map(|active| active.generation)
    }
}

#[test]
fn prefs_backward_compat_defaults_validation_and_block_records() {
    let dir = tempfile::tempdir().unwrap();

    let store = PreferencesStore::load(dir.path());
    assert_eq!(
        store.preferences(),
        UpdaterPreferences {
            auto_check_and_download: true,
            scheduled_restart_enabled: false,
            scheduled_restart_time: DEFAULT_SCHEDULED_RESTART_TIME.into(),
        }
    );

    // Partial legacy file with unknown extra fields preserves backward compatibility.
    std::fs::write(
        dir.path().join(PREFERENCES_FILE),
        r#"{"autoCheckAndDownload":false,"legacyField":123}"#,
    )
    .unwrap();
    let store = PreferencesStore::load(dir.path());
    assert_eq!(
        store.preferences(),
        UpdaterPreferences {
            auto_check_and_download: false,
            scheduled_restart_enabled: false,
            scheduled_restart_time: "04:00".into(),
        }
    );

    // Invalid time on disk degrades safely to default 04:00.
    std::fs::write(
        dir.path().join(PREFERENCES_FILE),
        r#"{"scheduledRestartTime":"99:99"}"#,
    )
    .unwrap();
    let mut store = PreferencesStore::load(dir.path());
    assert_eq!(store.preferences().scheduled_restart_time, "04:00");

    for invalid in [
        "24:00", "04:60", "4:00", "04:00:00", "ab:cd", "", "23:99", "-1:00",
    ] {
        assert!(
            parse_hh_mm(invalid).is_err(),
            "expected {invalid:?} rejected"
        );
        assert!(
            store
                .apply_patch(UpdaterPreferencesPatch {
                    scheduled_restart_time: Some(invalid.into()),
                    ..Default::default()
                })
                .is_err()
        );
    }

    for valid in ["00:00", "23:59", "23:45", "04:00"] {
        assert!(parse_hh_mm(valid).is_ok());
        let updated = store
            .apply_patch(UpdaterPreferencesPatch {
                auto_check_and_download: Some(true),
                scheduled_restart_enabled: Some(true),
                scheduled_restart_time: Some(valid.into()),
            })
            .unwrap();
        assert_eq!(updated.scheduled_restart_time, valid);
        assert_eq!(PreferencesStore::load(dir.path()).preferences(), updated);
    }

    // Attempt and skip records block matching (version, window_date) and clear cleanly on rollback.
    let attempted = store.plan_attempt("0.4.0", "2026-12-09");
    store.commit(attempted);
    assert!(store.is_blocked_for("0.4.0", "2026-12-09"));
    assert!(!store.is_blocked_for("0.4.1", "2026-12-09"));
    assert!(!store.is_blocked_for("0.4.0", "2026-12-10"));

    assert!(
        store
            .plan_clear_attempt_if_matches("0.4.1", "2026-12-09")
            .is_none()
    );
    let cleared = store
        .plan_clear_attempt_if_matches("0.4.0", "2026-12-09")
        .expect("matching attempt clears");
    store.commit(cleared);
    assert!(!store.is_blocked_for("0.4.0", "2026-12-09"));

    let skipped = store.plan_skip("0.4.0", "2026-12-09");
    store.commit(skipped);
    assert!(store.is_blocked_for("0.4.0", "2026-12-09"));
    assert!(!store.is_blocked_for("0.4.0", "2026-12-10"));
}

#[test]
fn maintenance_window_normal_cross_midnight_and_sleep_skip() {
    assert!(active_window(LocalWallTime::from_ymd_hms(2026, 12, 9, 3, 59, 59), "04:00").is_none());
    let w_start = active_window(LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 0, 0), "04:00")
        .expect("04:00:00 inside window");
    assert_eq!(w_start.window_date, "2026-12-09");
    let w_end = active_window(LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 29, 59), "04:00")
        .expect("04:29:59 inside window");
    assert_eq!(w_end.window_date, "2026-12-09");
    assert!(active_window(LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 30, 0), "04:00").is_none());
    assert!(active_window(LocalWallTime::from_ymd_hms(2026, 12, 9, 9, 0, 0), "04:00").is_none());

    // Cross-midnight 23:45 -> [23:45, 00:15).
    assert!(
        active_window(
            LocalWallTime::from_ymd_hms(2026, 12, 9, 23, 44, 59),
            "23:45"
        )
        .is_none()
    );
    let before_midnight =
        active_window(LocalWallTime::from_ymd_hms(2026, 12, 9, 23, 50, 0), "23:45")
            .expect("23:50 inside cross-midnight window");
    assert_eq!(before_midnight.window_date, "2026-12-09");
    let after_midnight = active_window(
        LocalWallTime::from_ymd_hms(2026, 12, 10, 0, 14, 59),
        "23:45",
    )
    .expect("00:14:59 inside cross-midnight window");
    assert_eq!(after_midnight.window_date, "2026-12-09");
    assert!(active_window(LocalWallTime::from_ymd_hms(2026, 12, 10, 0, 15, 0), "23:45").is_none());

    // Year-boundary cross-midnight 23:45 on Dec 31 -> Jan 1 carries Dec 31 anchor.
    let new_year = active_window(LocalWallTime::from_ymd_hms(2027, 1, 1, 0, 5, 0), "23:45")
        .expect("00:05 on Jan 1 belongs to Dec 31 window");
    assert_eq!(new_year.window_date, "2026-12-31");
}

#[test]
fn in_window_sleep_wake_drift_aborts_on_both_windows_and_macos_linux() {
    let start_wall = LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 1, 0);
    let start_mono = Instant::now();
    let window = active_window(start_wall, "04:00").expect("04:01 inside 04:00-04:30 window");
    let timing = CountdownTiming::new(window.clone(), start_wall, start_mono, COUNTDOWN_DURATION);

    // Normal progression, exact completion, small probe overhead, and window-end grace stay valid.
    assert!(timing.is_on_track(
        LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 1, 30),
        start_mono + Duration::from_secs(30),
    ));
    assert!(timing.is_on_track(
        LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 2, 0),
        start_mono + Duration::from_secs(60),
    ));
    assert!(timing.is_on_track(
        LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 2, 5),
        start_mono + Duration::from_secs(65),
    ));

    let late_start_wall = LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 29, 30);
    let late_timing = CountdownTiming::new(
        window.clone(),
        late_start_wall,
        start_mono,
        COUNTDOWN_DURATION,
    );
    assert!(late_timing.is_on_track(
        LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 30, 30),
        start_mono + Duration::from_secs(60),
    ));

    // Sleep at 04:01:10, wake at 04:15:00 (still inside the 04:00-04:30 window).
    let wake_in_window = LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 15, 0);

    // Case 1 (Windows): monotonic clock advances across sleep by 14 minutes (840s).
    let windows_mono = start_mono + Duration::from_secs(14 * 60);
    assert!(
        !timing.is_on_track(wake_in_window, windows_mono),
        "Windows wake at 04:15 must abort because ends_at_ms (04:02) is long past"
    );
    let mut tracker_win = SchedulerTracker::default();
    assert_eq!(
        tracker_win.evaluate(
            wake_in_window,
            windows_mono,
            true,
            "04:00",
            Status::Ready,
            Some("0.4.0"),
            |_, _| false,
            Some(ActiveCountdownRef {
                version: "0.4.0",
                timing: &timing,
            }),
        ),
        ScheduleAction::CancelCountdown
    );
    // Backoff suppresses an immediate surprise retry right after waking, then probes fresh after 2m.
    assert_eq!(
        tracker_win.evaluate(
            wake_in_window,
            windows_mono + Duration::from_secs(30),
            true,
            "04:00",
            Status::Ready,
            Some("0.4.0"),
            |_, _| false,
            None,
        ),
        ScheduleAction::Noop
    );
    assert_eq!(
        tracker_win.evaluate(
            LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 17, 0),
            windows_mono + BUSY_RETRY_INTERVAL,
            true,
            "04:00",
            Status::Ready,
            Some("0.4.0"),
            |_, _| false,
            None,
        ),
        ScheduleAction::ProbeHostIdle {
            version: "0.4.0".into(),
            window: window.clone(),
        }
    );

    // Case 2 (macOS / Linux): monotonic clock paused at 10s during sleep, waking at 04:15:00.
    let unix_mono = start_mono + Duration::from_secs(10);
    assert!(
        !timing.is_on_track(wake_in_window, unix_mono),
        "macOS/Linux wake at 04:15 must abort instead of leaving the banner stuck at 0s"
    );
    let mut tracker_unix = SchedulerTracker::default();
    assert_eq!(
        tracker_unix.evaluate(
            wake_in_window,
            unix_mono,
            true,
            "04:00",
            Status::Ready,
            Some("0.4.0"),
            |_, _| false,
            Some(ActiveCountdownRef {
                version: "0.4.0",
                timing: &timing,
            }),
        ),
        ScheduleAction::CancelCountdown
    );

    // Case 3 (macOS / Linux short sleep): slept 30s (04:01:10 -> 04:01:40) before ends_at_ms.
    // Wall elapsed (40s) diverged from mono elapsed (10s) by 30s > 15s tolerance.
    assert!(
        !timing.is_on_track(
            LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 1, 40),
            start_mono + Duration::from_secs(10),
        ),
        "short macOS/Linux sleep that shifts wall vs mono > 15s must abort"
    );

    // Case 4: Backward wall-clock jump > 15s also aborts.
    assert!(!timing.is_on_track(
        LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 0, 40),
        start_mono + Duration::from_secs(10),
    ));

    // Case 5: Wake outside the window (09:00) aborts and does not retry.
    let wake_outside = LocalWallTime::from_ymd_hms(2026, 12, 9, 9, 0, 0);
    let outside_mono = start_mono + Duration::from_secs(5 * 60 * 60);
    assert!(!timing.is_on_track(wake_outside, outside_mono));
    assert_eq!(
        tracker_win.evaluate(
            wake_outside,
            outside_mono + BUSY_RETRY_INTERVAL,
            true,
            "04:00",
            Status::Ready,
            Some("0.4.0"),
            |_, _| false,
            None,
        ),
        ScheduleAction::Noop
    );
}

#[test]
fn scheduler_pure_busy_backoff_and_window_trigger_decisions() {
    let mut tracker = SchedulerTracker::default();
    let now = LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 5, 0);
    let mono0 = Instant::now();

    // Idle inside window triggers a check once per window date.
    assert_eq!(
        tracker.evaluate(
            now,
            mono0,
            true,
            "04:00",
            Status::Idle,
            None,
            |_, _| false,
            None
        ),
        ScheduleAction::TriggerCheck {
            window_date: "2026-12-09".into()
        }
    );
    tracker.note_check_triggered("2026-12-09");
    assert_eq!(
        tracker.evaluate(
            now,
            mono0,
            true,
            "04:00",
            Status::Idle,
            None,
            |_, _| false,
            None
        ),
        ScheduleAction::Noop
    );

    // Available inside window triggers download once per window date.
    assert_eq!(
        tracker.evaluate(
            now,
            mono0,
            true,
            "04:00",
            Status::Available,
            Some("0.4.0"),
            |_, _| false,
            None,
        ),
        ScheduleAction::TriggerDownload {
            window_date: "2026-12-09".into()
        }
    );
    tracker.note_download_triggered("2026-12-09");
    assert_eq!(
        tracker.evaluate(
            now,
            mono0,
            true,
            "04:00",
            Status::Available,
            Some("0.4.0"),
            |_, _| false,
            None,
        ),
        ScheduleAction::Noop
    );

    // Ready inside window requests Host idle probe; busy triggers 2-minute backoff.
    let expected_window = active_window(now, "04:00").unwrap();
    assert_eq!(
        tracker.evaluate(
            now,
            mono0,
            true,
            "04:00",
            Status::Ready,
            Some("0.4.0"),
            |_, _| false,
            None,
        ),
        ScheduleAction::ProbeHostIdle {
            version: "0.4.0".into(),
            window: expected_window.clone(),
        }
    );
    tracker.note_busy("2026-12-09", mono0);
    assert_eq!(
        tracker.evaluate(
            now,
            mono0 + Duration::from_secs(60),
            true,
            "04:00",
            Status::Ready,
            Some("0.4.0"),
            |_, _| false,
            None,
        ),
        ScheduleAction::Noop
    );
    assert_eq!(
        tracker.evaluate(
            now,
            mono0 + BUSY_RETRY_INTERVAL,
            true,
            "04:00",
            Status::Ready,
            Some("0.4.0"),
            |_, _| false,
            None,
        ),
        ScheduleAction::ProbeHostIdle {
            version: "0.4.0".into(),
            window: expected_window.clone(),
        }
    );

    // Blocked version/date suppresses probe.
    assert_eq!(
        tracker.evaluate(
            now,
            mono0 + BUSY_RETRY_INTERVAL,
            true,
            "04:00",
            Status::Ready,
            Some("0.4.0"),
            |v, d| v == "0.4.0" && d == "2026-12-09",
            None,
        ),
        ScheduleAction::Noop
    );

    // Changing scheduled time away from active countdown cancels it.
    let timing = CountdownTiming::new(expected_window, now, mono0, COUNTDOWN_DURATION);
    assert_eq!(
        tracker.evaluate(
            now,
            mono0,
            true,
            "05:00",
            Status::Ready,
            Some("0.4.0"),
            |_, _| false,
            Some(ActiveCountdownRef {
                version: "0.4.0",
                timing: &timing,
            }),
        ),
        ScheduleAction::CancelCountdown
    );

    // Becoming ineligible cancels an active countdown.
    assert_eq!(
        tracker.evaluate(
            now,
            mono0,
            false,
            "04:00",
            Status::Ready,
            Some("0.4.0"),
            |_, _| false,
            Some(ActiveCountdownRef {
                version: "0.4.0",
                timing: &timing,
            }),
        ),
        ScheduleAction::CancelCountdown
    );
}

#[tokio::test]
async fn background_recheck_allows_available_and_reenabling_wakes_loop() {
    assert!(can_background_recheck(Status::Idle));
    assert!(can_background_recheck(Status::UpToDate));
    assert!(can_background_recheck(Status::Available));
    assert!(can_background_recheck(Status::Ready));
    assert!(!can_background_recheck(Status::Checking));
    assert!(!can_background_recheck(Status::Downloading));
    assert!(!can_background_recheck(Status::Installing));
    assert!(!can_background_recheck(Status::Error));

    let h = TestHarness::new(
        LocalWallTime::from_ymd_hms(2026, 12, 9, 12, 0, 0),
        Channel::Release,
        true,
    );
    assert!(!h.controller.take_pending_background_check());

    // Disabling autoCheckAndDownload does not request an immediate check.
    h.controller
        .set_preferences(UpdaterPreferencesPatch {
            auto_check_and_download: Some(false),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(!h.controller.take_pending_background_check());

    // Manual check lands on Available with can_install == true.
    h.controller.update_snapshot(|state| {
        state.snapshot.status = Status::Available;
        state.snapshot.can_install = true;
        state.snapshot.available = Some(sample_available("0.4.0"));
    });
    assert!(can_background_recheck(h.controller.snapshot().status));

    // Re-enabling autoCheckAndDownload arms an immediate background check wakeup.
    h.controller
        .set_preferences(UpdaterPreferencesPatch {
            auto_check_and_download: Some(true),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(h.controller.take_pending_background_check());
    assert!(!h.controller.take_pending_background_check());

    // Unrelated preference edits do not trigger spurious immediate background checks.
    h.controller
        .set_preferences(UpdaterPreferencesPatch {
            scheduled_restart_time: Some("03:30".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(!h.controller.take_pending_background_check());
}

#[tokio::test]
async fn state_countdown_eligibility_is_single_source_of_truth() {
    let start_wall = LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 1, 0);
    let h = TestHarness::new(start_wall, Channel::Release, true);
    h.set_ready("0.4.0");
    h.controller
        .set_preferences(UpdaterPreferencesPatch {
            auto_check_and_download: Some(true),
            scheduled_restart_enabled: Some(true),
            scheduled_restart_time: Some("04:00".into()),
        })
        .await
        .unwrap();

    let window = active_window(start_wall, "04:00").unwrap();
    let start_mono = h.clock.monotonic_now();
    {
        let mut guard = h.controller.state.lock().unwrap();
        assert!(guard.scheduled_restart_allowed());
        assert!(guard.can_run_scheduled_countdown("0.4.0", &window));
        assert!(!guard.can_run_scheduled_countdown("0.5.0", &window));

        guard.active_countdown = Some(ActiveCountdown {
            generation: 1,
            version: "0.4.0".into(),
            timing: CountdownTiming::new(
                window.clone(),
                start_wall,
                start_mono,
                COUNTDOWN_DURATION,
            ),
        });
        assert!(guard.is_active_countdown_valid(start_wall, start_mono));

        #[cfg(target_os = "macos")]
        {
            guard.desktop_restarting = true;
            assert!(!guard.scheduled_restart_allowed());
            assert!(!guard.can_run_scheduled_countdown("0.4.0", &window));
            assert!(!guard.is_active_countdown_valid(start_wall, start_mono));
            guard.desktop_restarting = false;
            assert!(guard.is_active_countdown_valid(start_wall, start_mono));
        }

        // Sleep drift invalidates active countdown through the same single check.
        assert!(!guard.is_active_countdown_valid(
            LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 15, 0),
            start_mono + Duration::from_secs(14 * 60),
        ));
        assert!(!guard.is_active_countdown_valid(
            LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 15, 0),
            start_mono + Duration::from_secs(10),
        ));
    }
}

#[tokio::test]
async fn countdown_skip_this_time_blocks_rest_of_cross_midnight_window() {
    let h = TestHarness::new(
        LocalWallTime::from_ymd_hms(2026, 12, 9, 23, 50, 0),
        Channel::Release,
        true,
    );
    h.set_ready("0.4.0");
    h.controller
        .set_preferences(UpdaterPreferencesPatch {
            auto_check_and_download: Some(true),
            scheduled_restart_enabled: Some(true),
            scheduled_restart_time: Some("23:45".into()),
        })
        .await
        .unwrap();

    h.controller.step_scheduler().await;
    let snap = h.controller.snapshot();
    assert_eq!(
        snap.countdown.as_ref().map(|c| c.version.as_str()),
        Some("0.4.0")
    );
    assert_eq!(
        snap.countdown.as_ref().map(|c| c.ends_at_ms),
        Some(h.clock.local_now().unix_ms + COUNTDOWN_DURATION.as_millis() as i64)
    );

    let cancelled = h.controller.cancel_scheduled_restart().await.unwrap();
    assert!(cancelled.countdown.is_none());
    assert_eq!(cancelled.status, Status::Ready);

    // Persisted skip blocks both before and after midnight in the same window.
    let reloaded = PreferencesStore::load(&h.data_dir);
    assert!(reloaded.is_blocked_for("0.4.0", "2026-12-09"));

    h.clock
        .set_local(LocalWallTime::from_ymd_hms(2026, 12, 10, 0, 5, 0));
    h.controller.step_scheduler().await;
    assert!(h.controller.snapshot().countdown.is_none());

    // Next night's window is eligible again.
    h.clock
        .set_local(LocalWallTime::from_ymd_hms(2026, 12, 10, 23, 50, 0));
    h.controller.step_scheduler().await;
    assert_eq!(
        h.controller
            .snapshot()
            .countdown
            .as_ref()
            .map(|c| c.version.as_str()),
        Some("0.4.0")
    );
}

#[tokio::test]
async fn master_switch_and_time_change_cancel_countdown_without_skip() {
    let h = TestHarness::new(
        LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 5, 0),
        Channel::Release,
        true,
    );
    h.set_ready("0.4.0");
    h.controller
        .set_preferences(UpdaterPreferencesPatch {
            auto_check_and_download: Some(true),
            scheduled_restart_enabled: Some(true),
            scheduled_restart_time: Some("04:00".into()),
        })
        .await
        .unwrap();

    h.controller.step_scheduler().await;
    assert!(h.controller.snapshot().countdown.is_some());

    // Turning off master switch cancels countdown immediately without recording a skip.
    let updated = h
        .controller
        .set_preferences(UpdaterPreferencesPatch {
            auto_check_and_download: Some(false),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(updated.countdown.is_none());
    assert!(!updated.preferences.auto_check_and_download);
    assert!(!PreferencesStore::load(&h.data_dir).is_blocked_for("0.4.0", "2026-12-09"));

    // Re-enabling starts a fresh countdown; shifting scheduled time earlier cancels it.
    h.controller
        .set_preferences(UpdaterPreferencesPatch {
            auto_check_and_download: Some(true),
            ..Default::default()
        })
        .await
        .unwrap();
    h.controller.step_scheduler().await;
    assert!(h.controller.snapshot().countdown.is_some());

    let shifted = h
        .controller
        .set_preferences(UpdaterPreferencesPatch {
            scheduled_restart_time: Some("03:50".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(shifted.countdown.is_none());
}

#[tokio::test]
async fn step_scheduler_and_complete_countdown_abort_on_in_window_sleep_or_busy() {
    // 1. Windows in-window sleep jump detected by step_scheduler.
    let h = TestHarness::new(
        LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 1, 0),
        Channel::Release,
        true,
    );
    h.set_ready("0.4.0");
    h.controller
        .set_preferences(UpdaterPreferencesPatch {
            auto_check_and_download: Some(true),
            scheduled_restart_enabled: Some(true),
            scheduled_restart_time: Some("04:00".into()),
        })
        .await
        .unwrap();
    h.controller.step_scheduler().await;
    assert!(h.controller.snapshot().countdown.is_some());

    h.clock
        .set_local(LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 15, 0));
    h.clock.advance_mono(Duration::from_secs(14 * 60));
    h.controller.step_scheduler().await;
    assert!(h.controller.snapshot().countdown.is_none());
    assert_eq!(h.controller.snapshot().status, Status::Ready);
    assert!(!PreferencesStore::load(&h.data_dir).is_blocked_for("0.4.0", "2026-12-09"));

    // Backoff suppresses immediate re-arm right after wake; fresh countdown starts after 2m.
    h.controller.step_scheduler().await;
    assert!(h.controller.snapshot().countdown.is_none());
    h.clock
        .set_local(LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 17, 0));
    h.clock.advance_mono(BUSY_RETRY_INTERVAL);
    h.controller.step_scheduler().await;
    assert!(h.controller.snapshot().countdown.is_some());

    // 2. macOS/Linux in-window sleep jump (mono paused) detected by complete_countdown directly.
    let generation = h.active_countdown_generation().unwrap();
    h.clock
        .set_local(LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 25, 0));
    h.clock.advance_mono(Duration::from_secs(10));
    h.controller.complete_countdown(generation).await;
    assert!(h.controller.snapshot().countdown.is_none());
    assert_eq!(h.controller.snapshot().status, Status::Ready);

    // 3. Second idle probe returning busy aborts cleanly without persisting an attempt.
    let h2 = TestHarness::new(
        LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 1, 0),
        Channel::Release,
        true,
    );
    h2.set_ready("0.4.0");
    h2.controller
        .set_preferences(UpdaterPreferencesPatch {
            auto_check_and_download: Some(true),
            scheduled_restart_enabled: Some(true),
            scheduled_restart_time: Some("04:00".into()),
        })
        .await
        .unwrap();
    h2.controller.step_scheduler().await;
    let gen2 = h2.active_countdown_generation().unwrap();
    h2.host_idle.store(false, Ordering::SeqCst);
    h2.clock
        .set_local(LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 2, 0));
    h2.clock.advance_mono(COUNTDOWN_DURATION);
    h2.controller.complete_countdown(gen2).await;
    assert!(h2.controller.snapshot().countdown.is_none());
    assert_eq!(h2.controller.snapshot().status, Status::Ready);
    assert_eq!(h2.probe_calls.load(Ordering::SeqCst), 2);
    assert!(!PreferencesStore::load(&h2.data_dir).is_blocked_for("0.4.0", "2026-12-09"));

    // 4. Sleep occurring DURING the second idle probe aborts after the probe returns.
    let h3 = TestHarness::with_custom_probe(
        LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 1, 0),
        |clock, probe_calls| {
            Arc::new(move |_endpoint, _epoch| {
                let call = probe_calls.fetch_add(1, Ordering::SeqCst) + 1;
                let clock = Arc::clone(&clock);
                Box::pin(async move {
                    if call == 2 {
                        clock.set_local(LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 20, 0));
                        clock.advance_mono(Duration::from_secs(18 * 60));
                    }
                    Ok(true)
                })
            })
        },
    );
    h3.set_ready("0.4.0");
    h3.controller
        .set_preferences(UpdaterPreferencesPatch {
            auto_check_and_download: Some(true),
            scheduled_restart_enabled: Some(true),
            scheduled_restart_time: Some("04:00".into()),
        })
        .await
        .unwrap();
    h3.controller.step_scheduler().await;
    let gen3 = h3.active_countdown_generation().unwrap();
    h3.clock
        .set_local(LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 2, 0));
    h3.clock.advance_mono(COUNTDOWN_DURATION);
    h3.controller.complete_countdown(gen3).await;
    assert!(h3.controller.snapshot().countdown.is_none());
    assert_eq!(h3.controller.snapshot().status, Status::Ready);
    assert!(!PreferencesStore::load(&h3.data_dir).is_blocked_for("0.4.0", "2026-12-09"));
}

#[tokio::test]
async fn dev_channel_and_non_installable_never_trigger_scheduled_restart() {
    for (channel, can_install) in [(Channel::Dev, true), (Channel::Release, false)] {
        let h = TestHarness::new(
            LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 5, 0),
            channel,
            can_install,
        );
        h.set_ready("0.4.0");
        h.controller
            .set_preferences(UpdaterPreferencesPatch {
                auto_check_and_download: Some(true),
                scheduled_restart_enabled: Some(true),
                scheduled_restart_time: Some("04:00".into()),
            })
            .await
            .unwrap();
        h.controller.step_scheduler().await;
        assert!(h.controller.snapshot().countdown.is_none());
        assert_eq!(h.probe_calls.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn installing_rejects_skip_and_persist_failure_preserves_countdown() {
    let h = TestHarness::new(
        LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 5, 0),
        Channel::Release,
        true,
    );
    h.set_ready("0.4.0");
    h.controller
        .set_preferences(UpdaterPreferencesPatch {
            auto_check_and_download: Some(true),
            scheduled_restart_enabled: Some(true),
            scheduled_restart_time: Some("04:00".into()),
        })
        .await
        .unwrap();
    h.controller.step_scheduler().await;
    assert!(h.controller.snapshot().countdown.is_some());

    // Refresh overwrite is blocked while countdown is active.
    assert!(
        !h.controller
            .state
            .lock()
            .unwrap()
            .is_ready_older_than("0.4.1")
    );

    // Replace preferences file with a directory so atomic persist fails cleanly.
    let prefs_path = h.data_dir.join(PREFERENCES_FILE);
    std::fs::remove_file(&prefs_path).unwrap();
    std::fs::create_dir(&prefs_path).unwrap();

    assert!(h.controller.cancel_scheduled_restart().await.is_err());
    assert_eq!(
        h.controller
            .snapshot()
            .countdown
            .as_ref()
            .map(|c| c.version.as_str()),
        Some("0.4.0")
    );
    assert!(
        h.controller
            .set_preferences(UpdaterPreferencesPatch {
                scheduled_restart_time: Some("05:00".into()),
                ..Default::default()
            })
            .await
            .is_err()
    );
    assert_eq!(
        h.controller.snapshot().preferences.scheduled_restart_time,
        "04:00"
    );

    // Once Installing begins, cancel_scheduled_restart rejects cleanly.
    h.controller.update_snapshot(|state| {
        state.active_countdown = None;
        state.snapshot.status = Status::Installing;
    });
    assert!(h.controller.cancel_scheduled_restart().await.is_err());
    assert_eq!(h.controller.snapshot().status, Status::Installing);
}

fn build_controller_in(
    root: &std::path::Path,
    data_dir: &std::path::Path,
    version: &str,
    channel: Channel,
) -> Arc<Controller> {
    build_controller_with_notes_fetch(
        root,
        data_dir,
        version,
        channel,
        Arc::new(|_info, _version| Box::pin(async { Ok(None) })),
    )
}

fn build_controller_with_notes_fetch(
    root: &std::path::Path,
    data_dir: &std::path::Path,
    version: &str,
    channel: Channel,
    fetch_release_notes: ReleaseNotesFetchFn,
) -> Arc<Controller> {
    let clock = FakeClock::new(LocalWallTime::from_ymd_hms(2026, 4, 15, 10, 0, 0));
    let is_host_idle: IdleProbeFn = Arc::new(|_endpoint, _epoch| Box::pin(async { Ok(true) }));
    let (_host_tx, host_rx) = watch::channel((root.join("host.sock"), Uuid::new_v4()));
    let (updating_tx, _updating_rx) = watch::channel(false);
    let (exit_tx, _exit_rx) = mpsc::unbounded_channel();
    let hooks = RuntimeHooks {
        clock,
        is_host_idle,
        fetch_release_notes,
        countdown_duration: COUNTDOWN_DURATION,
    };
    Controller::build(
        BuildInfo {
            channel,
            version: version.to_owned(),
            repo: "apache/maka".into(),
            public_key: None,
        },
        true,
        root.to_path_buf(),
        data_dir.to_path_buf(),
        host_rx,
        updating_tx,
        exit_tx,
        Arc::new(Mutex::new(None)),
        tokio::runtime::Handle::current(),
        hooks,
    )
}

#[tokio::test]
async fn whats_new_lifecycle_covers_first_install_upgrade_silent_nightly_and_dev_isolation() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("client");
    std::fs::create_dir_all(&data_dir).unwrap();

    // Fresh install stays silent and seeds last_seen_version on disk.
    let v1 = build_controller_in(dir.path(), &data_dir, "0.3.0", Channel::Release);
    let wn1 = v1.snapshot().whats_new.expect("release snapshot");
    assert!(!wn1.should_present);
    assert_eq!(wn1.previous_version, None);
    assert_eq!(wn1.current_version, "0.3.0");
    assert_eq!(
        wn1.release_url,
        "https://github.com/apache/maka/releases/tag/v0.3.0-incubating"
    );
    v1.seed_first_run_version().await.unwrap();

    // Upgrade without user-facing highlights stays silent and advances last_seen_version quietly.
    let v1_patch = build_controller_in(dir.path(), &data_dir, "0.3.1", Channel::Release);
    assert!(!v1_patch.snapshot().whats_new.unwrap().should_present);
    v1_patch.seed_first_run_version().await.unwrap();
    assert_eq!(
        PreferencesStore::load(&data_dir).last_seen_version(),
        Some("0.3.1")
    );

    // Cache user-facing highlights for upcoming 0.4.0 before upgrade restart.
    v1_patch
        .cache_release_notes(
            "0.4.0",
            "## Highlights\n- Faster startup\n- Improved workspace preview",
            None,
            Some("https://github.com/apache/maka/releases/tag/v0.4.0-incubating"),
        )
        .await
        .unwrap();

    // Upgrade to 0.4.0 presents once with pre-cached highlights available offline at 0ms.
    let v2 = build_controller_in(dir.path(), &data_dir, "0.4.0", Channel::Release);
    let wn2 = v2.snapshot().whats_new.expect("upgraded release snapshot");
    assert!(wn2.should_present);
    assert_eq!(wn2.previous_version.as_deref(), Some("0.3.1"));
    assert_eq!(
        wn2.notes.as_deref(),
        Some("## Highlights\n- Faster startup\n- Improved workspace preview")
    );

    // Dismissing persists last_seen_version = 0.4.0 so subsequent restarts stay silent.
    let dismissed = v2.dismiss_whats_new().await.unwrap();
    assert!(!dismissed.whats_new.unwrap().should_present);
    let v2_again = build_controller_in(dir.path(), &data_dir, "0.4.0", Channel::Release);
    assert!(!v2_again.snapshot().whats_new.unwrap().should_present);

    // Downgrade to 0.3.5 stays silent and preserves the 0.4.0 high-water mark even if dismissed.
    let downgrade = build_controller_in(dir.path(), &data_dir, "0.3.5", Channel::Release);
    assert!(!downgrade.snapshot().whats_new.unwrap().should_present);
    downgrade.dismiss_whats_new().await.unwrap();
    assert_eq!(
        PreferencesStore::load(&data_dir).last_seen_version(),
        Some("0.4.0")
    );

    // Channel::Dev is completely isolated: whats_new is None and never mutates Nightly high-water mark.
    let nightly_dir = tempfile::tempdir().unwrap();
    let nightly_data = nightly_dir.path().join("client");
    std::fs::create_dir_all(&nightly_data).unwrap();
    let n1 = build_controller_in(
        nightly_dir.path(),
        &nightly_data,
        "0.3.0-nightly.20261210.80",
        Channel::Nightly,
    );
    n1.seed_first_run_version().await.unwrap();

    // Local Dev build carries bare 0.3.0 (> 0.3.0-nightly.* in SemVer) and must not pollute state.
    let dev = build_controller_in(nightly_dir.path(), &nightly_data, "0.3.0", Channel::Dev);
    assert!(dev.snapshot().whats_new.is_none());
    dev.seed_first_run_version().await.unwrap();
    dev.dismiss_whats_new().await.unwrap();
    assert_eq!(
        PreferencesStore::load(&nightly_data).last_seen_version(),
        Some("0.3.0-nightly.20261210.80")
    );

    // Routine Nightly upgrade with no highlights stays silent; upgrade with highlights presents.
    let n2_quiet = build_controller_in(
        nightly_dir.path(),
        &nightly_data,
        "0.3.0-nightly.20261211.81",
        Channel::Nightly,
    );
    assert!(!n2_quiet.snapshot().whats_new.unwrap().should_present);
    n1.cache_release_notes(
        "0.3.0-nightly.20261212.82",
        "- Notable nightly change",
        None,
        Some("https://github.com/apache/maka/releases/tag/nightly"),
    )
    .await
    .unwrap();
    let n3 = build_controller_in(
        nightly_dir.path(),
        &nightly_data,
        "0.3.0-nightly.20261212.82",
        Channel::Nightly,
    );
    assert!(n3.snapshot().whats_new.unwrap().should_present);
}

#[tokio::test]
async fn load_release_notes_deduplicates_concurrent_fetches_and_respects_shutdown() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("client");
    std::fs::create_dir_all(&data_dir).unwrap();

    let calls = Arc::new(AtomicUsize::new(0));
    let calls_ref = Arc::clone(&calls);
    let release_gate = Arc::new(tokio::sync::Notify::new());
    let started = Arc::new(tokio::sync::Notify::new());
    let release_gate_ref = Arc::clone(&release_gate);
    let started_ref = Arc::clone(&started);

    let controller = build_controller_with_notes_fetch(
        dir.path(),
        &data_dir,
        "0.4.0",
        Channel::Release,
        Arc::new(move |_info, version| {
            let calls = Arc::clone(&calls_ref);
            let gate = Arc::clone(&release_gate_ref);
            let started = Arc::clone(&started_ref);
            Box::pin(async move {
                calls.fetch_add(1, Ordering::SeqCst);
                started.notify_one();
                gate.notified().await;
                Ok(Some(maka_updater::FetchedReleaseNotes {
                    version,
                    notes: "- Single-flight notes".into(),
                    highlights_localized: Some(std::collections::BTreeMap::from([(
                        "zh-CN".into(),
                        "- 单飞加载中文更新日志".into(),
                    )])),
                    url: Some(
                        "https://github.com/apache/maka/releases/tag/v0.4.0-incubating".into(),
                    ),
                }))
            })
        }),
    );

    let c1 = Arc::clone(&controller);
    let c2 = Arc::clone(&controller);
    let t1 = tokio::spawn(async move { c1.load_release_notes().await });
    started.notified().await;
    let t2 = tokio::spawn(async move { c2.load_release_notes().await });
    tokio::task::yield_now().await;
    release_gate.notify_waiters();

    let s1 = t1.await.unwrap().unwrap();
    let s2 = t2.await.unwrap().unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        s1.whats_new.as_ref().and_then(|wn| wn.notes.as_deref()),
        Some("- Single-flight notes")
    );
    assert_eq!(
        s1.whats_new
            .as_ref()
            .and_then(|wn| wn.highlights_localized.as_ref())
            .and_then(|map| map.get("zh-CN"))
            .map(String::as_str),
        Some("- 单飞加载中文更新日志")
    );
    assert_eq!(s1.whats_new, s2.whats_new);

    // Shutdown cancels an in-flight notes fetch without stalling or overwriting notes.
    let dir2 = tempfile::tempdir().unwrap();
    let data_dir2 = dir2.path().join("client");
    std::fs::create_dir_all(&data_dir2).unwrap();
    let started2 = Arc::new(tokio::sync::Notify::new());
    let started2_ref = Arc::clone(&started2);
    let controller2 = build_controller_with_notes_fetch(
        dir2.path(),
        &data_dir2,
        "0.5.0",
        Channel::Release,
        Arc::new(move |_info, _version| {
            let started = Arc::clone(&started2_ref);
            Box::pin(async move {
                started.notify_one();
                std::future::pending::<Result<Option<maka_updater::FetchedReleaseNotes>, String>>()
                    .await
            })
        }),
    );

    let c3 = Arc::clone(&controller2);
    let task = tokio::spawn(async move { c3.load_release_notes().await });
    started2.notified().await;
    controller2.shutdown.send_replace(true);
    let cancelled = tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .expect("load_release_notes should exit promptly on shutdown")
        .unwrap()
        .unwrap();
    assert_eq!(cancelled.whats_new.and_then(|wn| wn.notes), None);
}

#[tokio::test]
async fn cached_release_notes_stores_single_entry_and_rejects_unsafe_urls() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("client");
    std::fs::create_dir_all(&data_dir).unwrap();
    let controller = build_controller_in(dir.path(), &data_dir, "0.5.0", Channel::Release);

    controller
        .cache_release_notes(
            "0.4.0",
            "Old notes",
            None,
            Some("https://github.com/apache/maka/releases/tag/v0.4.0-incubating"),
        )
        .await
        .unwrap();
    let localized = std::collections::BTreeMap::from([
        ("zh_cn".to_owned(), "- 中文更新亮点".to_owned()),
        ("invalid key!".to_owned(), "- ignored".to_owned()),
    ]);
    controller
        .cache_release_notes(
            "0.6.0",
            "New notes",
            Some(&localized),
            Some("javascript:alert(1)"),
        )
        .await
        .unwrap();

    let raw: serde_json::Value =
        serde_json::from_slice(&std::fs::read(data_dir.join(PREFERENCES_FILE)).unwrap()).unwrap();
    let entry = raw["cachedReleaseNotes"].as_object().unwrap();
    assert_eq!(entry["version"], "0.6.0");
    assert_eq!(entry["notes"], "New notes");
    assert_eq!(entry["highlightsLocalized"]["zh-CN"], "- 中文更新亮点");
    assert!(entry["highlightsLocalized"].get("invalid key!").is_none());
    assert!(entry.get("url").is_none());

    // Reloading persisted localized cache populates WhatsNewSnapshot.highlights_localized.
    let reloaded = build_controller_in(dir.path(), &data_dir, "0.6.0", Channel::Release);
    let wn = reloaded.snapshot().whats_new.expect("whats_new");
    assert_eq!(wn.notes.as_deref(), Some("New notes"));
    assert_eq!(
        wn.highlights_localized,
        Some(std::collections::BTreeMap::from([(
            "zh-CN".into(),
            "- 中文更新亮点".into()
        )]))
    );

    // Legacy desktop-updater.json without highlightsLocalized loads cleanly.
    let legacy_dir = tempfile::tempdir().unwrap();
    let legacy_data = legacy_dir.path().join("client");
    std::fs::create_dir_all(&legacy_data).unwrap();
    std::fs::write(
        legacy_data.join(PREFERENCES_FILE),
        r#"{"lastSeenVersion":"0.3.0","cachedReleaseNotes":{"version":"0.4.0","notes":"- Legacy English only"}}"#,
    )
    .unwrap();
    let legacy = build_controller_in(legacy_dir.path(), &legacy_data, "0.4.0", Channel::Release);
    let legacy_wn = legacy.snapshot().whats_new.expect("legacy whats_new");
    assert!(legacy_wn.should_present);
    assert_eq!(legacy_wn.notes.as_deref(), Some("- Legacy English only"));
    assert_eq!(legacy_wn.highlights_localized, None);
}
