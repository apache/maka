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
    Controller, RuntimeHooks, ScheduledStopOutcome, Status,
    prefs::{
        DEFAULT_SCHEDULED_RESTART_TIME, PREFERENCES_FILE, PreferencesStore, UpdaterPreferences,
        UpdaterPreferencesPatch, parse_hh_mm,
    },
    schedule::{
        BUSY_RETRY_INTERVAL, LocalWallTime, ScheduleAction, SchedulerTracker, WallClock,
        active_window,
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
    install_calls: Arc<AtomicUsize>,
    exit_rx: mpsc::UnboundedReceiver<()>,
    controller: Arc<Controller>,
}

impl TestHarness {
    fn new(
        local: LocalWallTime,
        channel: Channel,
        can_install: bool,
        install_result: Arc<Mutex<Result<ScheduledStopOutcome, String>>>,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("client");
        std::fs::create_dir_all(&data_dir).unwrap();
        let clock = FakeClock::new(local);
        let host_idle = Arc::new(AtomicBool::new(true));
        let probe_calls = Arc::new(AtomicUsize::new(0));
        let install_calls = Arc::new(AtomicUsize::new(0));
        let (_host_tx, host_rx) = watch::channel((dir.path().join("host.sock"), Uuid::new_v4()));
        let (updating_tx, _updating_rx) = watch::channel(false);
        let (exit_tx, exit_rx) = mpsc::unbounded_channel();

        let idle_flag = Arc::clone(&host_idle);
        let probe_counter = Arc::clone(&probe_calls);
        let install_counter = Arc::clone(&install_calls);
        let hooks = RuntimeHooks {
            clock: Arc::clone(&clock) as Arc<dyn WallClock>,
            is_host_idle: Arc::new(move |_endpoint, _epoch| {
                probe_counter.fetch_add(1, Ordering::SeqCst);
                let idle = idle_flag.load(Ordering::SeqCst);
                Box::pin(async move { Ok(idle) })
            }),
            countdown_duration: Duration::from_millis(60),
            scheduled_install_override: Some(Arc::new(move |_version, _date| {
                install_counter.fetch_add(1, Ordering::SeqCst);
                let outcome = install_result.lock().unwrap().clone();
                Box::pin(async move { outcome })
            })),
        };
        let controller = Controller::build(
            test_build_info(channel),
            can_install,
            dir.path().join("root"),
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
            install_calls,
            exit_rx,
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
}

#[test]
fn prefs_backward_compat_defaults_and_strict_time_validation() {
    let dir = tempfile::tempdir().unwrap();

    // Missing file yields defaults.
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

    // Strict validation rejects malformed times via apply_patch.
    for invalid in [
        "24:00", "04:60", "4:00", "04:00:00", "ab:cd", "", "23:99", "-1:00",
    ] {
        assert!(
            parse_hh_mm(invalid).is_err(),
            "expected {invalid:?} to be rejected"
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

    // Valid boundaries persist and reload cleanly.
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
        let reloaded = PreferencesStore::load(dir.path());
        assert_eq!(reloaded.preferences(), updated);
    }
}

#[test]
fn maintenance_window_normal_cross_midnight_and_sleep_skip() {
    // Standard 04:00 -> [04:00, 04:30).
    assert!(active_window(LocalWallTime::from_ymd_hms(2026, 12, 9, 3, 59, 59), "04:00").is_none());
    let w_start = active_window(LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 0, 0), "04:00")
        .expect("04:00:00 inside window");
    assert_eq!(w_start.window_date, "2026-12-09");
    let w_end = active_window(LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 29, 59), "04:00")
        .expect("04:29:59 inside window");
    assert_eq!(w_end.window_date, "2026-12-09");
    assert!(active_window(LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 30, 0), "04:00").is_none());

    // Waking up at 09:00 after sleeping past the 04:00 window must NOT trigger catch-up restart.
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

    // Year rollover 2026-12-31 23:45 -> 2027-01-01 00:15.
    let new_year = active_window(LocalWallTime::from_ymd_hms(2027, 1, 1, 0, 10, 0), "23:45")
        .expect("00:10 on Jan 1 inside Dec 31 cross-midnight window");
    assert_eq!(new_year.window_date, "2026-12-31");
}

#[test]
fn scheduler_pure_busy_backoff_and_window_trigger_decisions() {
    let mut tracker = SchedulerTracker::default();
    let prefs = UpdaterPreferences {
        auto_check_and_download: true,
        scheduled_restart_enabled: true,
        scheduled_restart_time: "04:00".into(),
    };
    let t0 = Instant::now();
    let in_window = LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 5, 0);

    // Entering window in Idle triggers a single check for the window.
    assert_eq!(
        tracker.evaluate(
            in_window,
            t0,
            Channel::Release,
            true,
            &prefs,
            Status::Idle,
            None,
            |_, _| false,
            None,
        ),
        ScheduleAction::TriggerCheck {
            window_date: "2026-12-09".into()
        }
    );
    tracker.note_check_triggered("2026-12-09");
    assert_eq!(
        tracker.evaluate(
            in_window,
            t0,
            Channel::Release,
            true,
            &prefs,
            Status::UpToDate,
            None,
            |_, _| false,
            None,
        ),
        ScheduleAction::Noop
    );

    // Available triggers download once.
    assert_eq!(
        tracker.evaluate(
            in_window,
            t0,
            Channel::Release,
            true,
            &prefs,
            Status::Available,
            Some("0.4.0"),
            |_, _| false,
            None,
        ),
        ScheduleAction::TriggerDownload {
            window_date: "2026-12-09".into()
        }
    );

    // Ready probes idle; once noted busy, waits 2 minutes before retrying.
    assert!(matches!(
        tracker.evaluate(
            in_window,
            t0,
            Channel::Release,
            true,
            &prefs,
            Status::Ready,
            Some("0.4.0"),
            |_, _| false,
            None,
        ),
        ScheduleAction::ProbeHostIdle { .. }
    ));
    tracker.note_busy("2026-12-09", t0);
    assert_eq!(
        tracker.evaluate(
            in_window,
            t0 + Duration::from_secs(60),
            Channel::Release,
            true,
            &prefs,
            Status::Ready,
            Some("0.4.0"),
            |_, _| false,
            None,
        ),
        ScheduleAction::Noop
    );
    assert!(matches!(
        tracker.evaluate(
            in_window,
            t0 + BUSY_RETRY_INTERVAL,
            Channel::Release,
            true,
            &prefs,
            Status::Ready,
            Some("0.4.0"),
            |_, _| false,
            None,
        ),
        ScheduleAction::ProbeHostIdle { .. }
    ));

    // Past 04:30 window defers cleanly until next day's window.
    let past_window = LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 30, 0);
    assert_eq!(
        tracker.evaluate(
            past_window,
            t0 + Duration::from_secs(30 * 60),
            Channel::Release,
            true,
            &prefs,
            Status::Ready,
            Some("0.4.0"),
            |_, _| false,
            None,
        ),
        ScheduleAction::Noop
    );
    let next_day = LocalWallTime::from_ymd_hms(2026, 12, 10, 4, 0, 0);
    assert!(matches!(
        tracker.evaluate(
            next_day,
            t0 + Duration::from_secs(24 * 3600),
            Channel::Release,
            true,
            &prefs,
            Status::Ready,
            Some("0.4.0"),
            |_, _| false,
            None,
        ),
        ScheduleAction::ProbeHostIdle { .. }
    ));
}

#[tokio::test]
async fn countdown_skip_tonight_blocks_rest_of_cross_midnight_window() {
    let outcome = Arc::new(Mutex::new(Ok(ScheduledStopOutcome::Installed)));
    let h = TestHarness::new(
        LocalWallTime::from_ymd_hms(2026, 12, 9, 23, 50, 0),
        Channel::Release,
        true,
        outcome,
    );
    h.controller
        .set_preferences(UpdaterPreferencesPatch {
            auto_check_and_download: Some(true),
            scheduled_restart_enabled: Some(true),
            scheduled_restart_time: Some("23:45".into()),
        })
        .unwrap();
    h.set_ready("0.4.0");

    // Step scheduler -> starts countdown.
    h.controller.step_scheduler().await;
    let snap = h.controller.snapshot();
    assert_eq!(snap.status, Status::Ready);
    assert_eq!(
        snap.countdown.as_ref().map(|c| c.version.as_str()),
        Some("0.4.0")
    );

    // User clicks "Skip tonight".
    let cancelled = h.controller.cancel_scheduled_restart().unwrap();
    assert!(cancelled.countdown.is_none());
    assert_eq!(cancelled.status, Status::Ready);

    // Wait past countdown duration to verify the cancelled timer never fires.
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(h.install_calls.load(Ordering::SeqCst), 0);

    // Crossing midnight to 00:05 is STILL the same 23:45 window -> must NOT re-trigger.
    h.clock
        .set_local(LocalWallTime::from_ymd_hms(2026, 12, 10, 0, 5, 0));
    h.controller.step_scheduler().await;
    assert!(h.controller.snapshot().countdown.is_none());
    assert_eq!(h.install_calls.load(Ordering::SeqCst), 0);

    // Next night at 23:45 -> new window_date -> triggers normally.
    h.clock
        .set_local(LocalWallTime::from_ymd_hms(2026, 12, 10, 23, 45, 0));
    h.controller.step_scheduler().await;
    assert!(h.controller.snapshot().countdown.is_some());
    h.controller.wait_for_in_flight_swap();
}

#[tokio::test]
async fn countdown_second_idle_check_aborts_when_task_starts_late() {
    let outcome = Arc::new(Mutex::new(Ok(ScheduledStopOutcome::Installed)));
    let h = TestHarness::new(
        LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 5, 0),
        Channel::Release,
        true,
        outcome,
    );
    h.controller
        .set_preferences(UpdaterPreferencesPatch {
            auto_check_and_download: Some(true),
            scheduled_restart_enabled: Some(true),
            scheduled_restart_time: Some("04:00".into()),
        })
        .unwrap();
    h.set_ready("0.4.0");

    // Idle at t=0 -> countdown starts.
    h.controller.step_scheduler().await;
    assert!(h.controller.snapshot().countdown.is_some());
    assert_eq!(h.probe_calls.load(Ordering::SeqCst), 1);

    // User starts an Agent run during the 60s countdown!
    h.host_idle.store(false, Ordering::SeqCst);

    // Wait for countdown completion -> second idle probe sees busy and aborts!
    tokio::time::sleep(Duration::from_millis(130)).await;
    assert_eq!(h.probe_calls.load(Ordering::SeqCst), 2);
    assert_eq!(h.install_calls.load(Ordering::SeqCst), 0);
    let snap = h.controller.snapshot();
    assert_eq!(snap.status, Status::Ready);
    assert!(snap.countdown.is_none());
    assert!(snap.error.is_none());

    // Because no attempt was recorded, becoming idle again after 2 minutes retries cleanly!
    h.host_idle.store(true, Ordering::SeqCst);
    h.clock.advance_mono(BUSY_RETRY_INTERVAL);
    h.controller.step_scheduler().await;
    assert!(h.controller.snapshot().countdown.is_some());
    h.controller.wait_for_in_flight_swap();
}

#[tokio::test]
async fn failed_auto_restart_persists_attempt_and_prevents_restart_loop() {
    let outcome = Arc::new(Mutex::new(Err("disk swap failed".into())));
    let h = TestHarness::new(
        LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 5, 0),
        Channel::Release,
        true,
        outcome,
    );
    h.controller
        .set_preferences(UpdaterPreferencesPatch {
            auto_check_and_download: Some(true),
            scheduled_restart_enabled: Some(true),
            scheduled_restart_time: Some("04:00".into()),
        })
        .unwrap();
    h.set_ready("0.4.0");

    h.controller.step_scheduler().await;
    tokio::time::sleep(Duration::from_millis(130)).await;

    assert_eq!(h.install_calls.load(Ordering::SeqCst), 1);
    let snap = h.controller.snapshot();
    assert_eq!(snap.status, Status::Ready);
    assert_eq!(snap.error.as_deref(), Some("disk swap failed"));
    assert!(snap.countdown.is_none());

    // Re-evaluating in the same window must NOT loop.
    h.clock.advance_mono(BUSY_RETRY_INTERVAL * 2);
    h.controller.step_scheduler().await;
    assert!(h.controller.snapshot().countdown.is_none());
    assert_eq!(h.install_calls.load(Ordering::SeqCst), 1);

    // Persisted on disk so a relaunched process sees the same block.
    let reloaded = PreferencesStore::load(&h.data_dir);
    assert!(reloaded.is_blocked_for("0.4.0", "2026-12-09"));
    assert!(!reloaded.is_blocked_for("0.4.1", "2026-12-09"));
    assert!(!reloaded.is_blocked_for("0.4.0", "2026-12-10"));
}

#[tokio::test]
async fn toctou_busy_stop_rolls_back_attempt_without_error() {
    let outcome = Arc::new(Mutex::new(Ok(ScheduledStopOutcome::Busy)));
    let h = TestHarness::new(
        LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 5, 0),
        Channel::Release,
        true,
        outcome,
    );
    h.controller
        .set_preferences(UpdaterPreferencesPatch {
            auto_check_and_download: Some(true),
            scheduled_restart_enabled: Some(true),
            scheduled_restart_time: Some("04:00".into()),
        })
        .unwrap();
    h.set_ready("0.4.0");

    h.controller.step_scheduler().await;
    tokio::time::sleep(Duration::from_millis(130)).await;

    assert_eq!(h.install_calls.load(Ordering::SeqCst), 1);
    let snap = h.controller.snapshot();
    assert_eq!(snap.status, Status::Ready);
    assert!(snap.error.is_none());

    // Attempt record was rolled back because Host refused retirement cleanly without stopping.
    let reloaded = PreferencesStore::load(&h.data_dir);
    assert!(!reloaded.is_blocked_for("0.4.0", "2026-12-09"));
}

#[tokio::test]
async fn master_switch_off_cancels_countdown_and_stops_auto_download() {
    let outcome = Arc::new(Mutex::new(Ok(ScheduledStopOutcome::Installed)));
    let h = TestHarness::new(
        LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 5, 0),
        Channel::Release,
        true,
        outcome,
    );
    h.controller
        .set_preferences(UpdaterPreferencesPatch {
            auto_check_and_download: Some(true),
            scheduled_restart_enabled: Some(true),
            scheduled_restart_time: Some("04:00".into()),
        })
        .unwrap();
    h.set_ready("0.4.0");

    // Start countdown then flip master switch OFF.
    h.controller.step_scheduler().await;
    assert!(h.controller.snapshot().countdown.is_some());

    let updated = h
        .controller
        .set_preferences(UpdaterPreferencesPatch {
            auto_check_and_download: Some(false),
            ..Default::default()
        })
        .unwrap();
    assert!(updated.countdown.is_none());
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(h.install_calls.load(Ordering::SeqCst), 0);

    // Manual check result with master switch OFF stops at Available (does not auto-download).
    let (snap, auto_dl) =
        h.controller
            .apply_check_result(Ok(Some(sample_available("0.5.0"))), true, true);
    assert_eq!(snap.status, Status::Available);
    assert!(snap.can_install);
    assert!(auto_dl.is_none());
}

#[tokio::test]
async fn happy_path_scheduled_restart_persists_attempt_and_signals_exit() {
    let outcome = Arc::new(Mutex::new(Ok(ScheduledStopOutcome::Installed)));
    let mut h = TestHarness::new(
        LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 5, 0),
        Channel::Release,
        true,
        outcome,
    );
    h.controller
        .set_preferences(UpdaterPreferencesPatch {
            auto_check_and_download: Some(true),
            scheduled_restart_enabled: Some(true),
            scheduled_restart_time: Some("04:00".into()),
        })
        .unwrap();
    h.set_ready("0.4.0");

    h.controller.step_scheduler().await;
    assert!(h.controller.snapshot().countdown.is_some());

    let exited = tokio::time::timeout(Duration::from_secs(2), h.exit_rx.recv())
        .await
        .expect("timed out waiting for scheduled exit");
    assert!(exited.is_some());
    assert_eq!(h.install_calls.load(Ordering::SeqCst), 1);
    let reloaded = PreferencesStore::load(&h.data_dir);
    assert!(reloaded.is_blocked_for("0.4.0", "2026-12-09"));
}

#[tokio::test]
async fn sleep_mid_countdown_aborts_without_surprise_restart() {
    let outcome = Arc::new(Mutex::new(Ok(ScheduledStopOutcome::Installed)));
    let h = TestHarness::new(
        LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 5, 0),
        Channel::Release,
        true,
        outcome,
    );
    h.controller
        .set_preferences(UpdaterPreferencesPatch {
            auto_check_and_download: Some(true),
            scheduled_restart_enabled: Some(true),
            scheduled_restart_time: Some("04:00".into()),
        })
        .unwrap();
    h.set_ready("0.4.0");

    h.controller.step_scheduler().await;
    assert!(h.controller.snapshot().countdown.is_some());

    // Simulate laptop waking up at 09:00 while countdown timer was in flight.
    h.clock
        .set_local(LocalWallTime::from_ymd_hms(2026, 12, 9, 9, 0, 0));
    tokio::time::sleep(Duration::from_millis(130)).await;

    assert_eq!(h.install_calls.load(Ordering::SeqCst), 0);
    assert!(h.controller.snapshot().countdown.is_none());
    assert_eq!(h.controller.snapshot().status, Status::Ready);
    let reloaded = PreferencesStore::load(&h.data_dir);
    assert!(!reloaded.is_blocked_for("0.4.0", "2026-12-09"));
}

#[tokio::test]
async fn dev_channel_and_non_installable_never_trigger_scheduled_restart() {
    let outcome = Arc::new(Mutex::new(Ok(ScheduledStopOutcome::Installed)));
    for (channel, can_install) in [(Channel::Dev, true), (Channel::Release, false)] {
        let h = TestHarness::new(
            LocalWallTime::from_ymd_hms(2026, 12, 9, 4, 5, 0),
            channel,
            can_install,
            Arc::clone(&outcome),
        );
        h.controller
            .set_preferences(UpdaterPreferencesPatch {
                auto_check_and_download: Some(true),
                scheduled_restart_enabled: Some(true),
                scheduled_restart_time: Some("04:00".into()),
            })
            .unwrap();
        h.set_ready("0.4.0");
        h.controller.step_scheduler().await;
        assert!(h.controller.snapshot().countdown.is_none());
        assert_eq!(h.probe_calls.load(Ordering::SeqCst), 0);
    }
}
