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

//! Pure, clock-injectable scheduled auto-restart maintenance window logic.

use super::Status;
use super::prefs::parse_hh_mm;
use jiff::ToSpan;
use jiff::civil::{Date, DateTime, Time};
use std::time::{Duration, Instant};

pub(crate) const MAINTENANCE_WINDOW_MINS: i64 = 30;
pub(crate) const BUSY_RETRY_INTERVAL: Duration = Duration::from_secs(2 * 60);
pub(crate) const COUNTDOWN_DURATION: Duration = Duration::from_secs(60);
pub(crate) const COUNTDOWN_WINDOW_GRACE_SECS: i64 = 90;
pub(crate) const COUNTDOWN_CLOCK_DRIFT_TOLERANCE_MS: i64 = 15_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LocalWallTime {
    pub datetime: DateTime,
    pub unix_ms: i64,
}

impl LocalWallTime {
    #[cfg(test)]
    pub(crate) fn from_ymd_hms(
        year: i16,
        month: i8,
        day: i8,
        hour: i8,
        minute: i8,
        second: i8,
    ) -> Self {
        let datetime = DateTime::new(year, month, day, hour, minute, second, 0)
            .expect("valid test local datetime");
        // Deterministic synthetic unix_ms in tests using UTC epoch offset.
        let unix_ms = datetime
            .to_zoned_datetime(jiff::tz::TimeZone::UTC)
            .expect("valid UTC zoned datetime")
            .timestamp()
            .as_millisecond();
        Self { datetime, unix_ms }
    }
}

pub(crate) trait WallClock: Send + Sync {
    fn local_now(&self) -> LocalWallTime;
    fn monotonic_now(&self) -> Instant;
}

#[derive(Default)]
pub(crate) struct SystemWallClock;

impl WallClock for SystemWallClock {
    fn local_now(&self) -> LocalWallTime {
        let timestamp = jiff::Timestamp::now();
        let zoned = timestamp.to_zoned_datetime(jiff::tz::TimeZone::system());
        LocalWallTime {
            datetime: zoned.datetime(),
            unix_ms: timestamp.as_millisecond(),
        }
    }

    fn monotonic_now(&self) -> Instant {
        Instant::now()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ActiveWindow {
    /// Local `"YYYY-MM-DD"` anchor date on which this maintenance window began.
    /// For cross-midnight windows (e.g., `23:45` -> `00:15`), times after
    /// midnight still carry the start date so skip/attempt records stay bound
    /// to the same maintenance window.
    pub window_date: String,
    pub window_start: DateTime,
    pub window_end: DateTime,
}

impl ActiveWindow {
    pub(crate) fn matches_scheduled_time(&self, scheduled_time: &str) -> bool {
        let Ok((hour, minute)) = parse_hh_mm(scheduled_time) else {
            return false;
        };
        let Ok(start_time) = Time::new(hour as i8, minute as i8, 0, 0) else {
            return false;
        };
        let anchor_date = self.window_start.date();
        self.window_date == anchor_date.to_string()
            && self.window_start == anchor_date.to_datetime(start_time)
    }
}

/// Returns the active 30-minute maintenance window containing `now`, if any.
///
/// Correctly handles cross-midnight windows such as `23:45` -> `00:15`
/// (including month and year boundaries) and returns `None` when `now` is
/// outside the window (including waking from sleep hours after the window).
pub(crate) fn active_window(now: LocalWallTime, scheduled_time: &str) -> Option<ActiveWindow> {
    let (hour, minute) = parse_hh_mm(scheduled_time).ok()?;
    let start_time = Time::new(hour as i8, minute as i8, 0, 0).ok()?;
    let today = now.datetime.date();
    let candidates: [Option<Date>; 2] = [Some(today), today.yesterday().ok()];
    for candidate_date in candidates.into_iter().flatten() {
        let window_start = candidate_date.to_datetime(start_time);
        let Ok(window_end) = window_start.checked_add(MAINTENANCE_WINDOW_MINS.minutes()) else {
            continue;
        };
        if now.datetime >= window_start && now.datetime < window_end {
            return Some(ActiveWindow {
                window_date: candidate_date.to_string(),
                window_start,
                window_end,
            });
        }
    }
    None
}

pub(crate) fn within_countdown_completion_grace(now: LocalWallTime, window: &ActiveWindow) -> bool {
    let Ok(limit) = window
        .window_end
        .checked_add(COUNTDOWN_WINDOW_GRACE_SECS.seconds())
    else {
        return false;
    };
    now.datetime >= window.window_start && now.datetime <= limit
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CountdownTiming {
    pub window: ActiveWindow,
    pub started_wall_ms: i64,
    pub started_mono: Instant,
    pub ends_at_ms: i64,
}

impl CountdownTiming {
    pub(crate) fn new(
        window: ActiveWindow,
        started_wall: LocalWallTime,
        started_mono: Instant,
        duration: Duration,
    ) -> Self {
        let duration_ms = i64::try_from(duration.as_millis()).unwrap_or(i64::MAX);
        Self {
            window,
            started_wall_ms: started_wall.unix_ms,
            started_mono,
            ends_at_ms: started_wall.unix_ms.saturating_add(duration_ms),
        }
    }

    // OS sleep/wake hazard: on Windows std::time::Instant advances across sleep
    // (leaving wall and monotonic elapsed equal even when ends_at_ms is already
    // past), while on macOS/Linux Instant pauses during sleep (diverging from
    // wall elapsed time). Checking both bounds aborts in-window sleep jumps on
    // every platform instead of surprise-restarting or sticking the UI at 0s.
    pub(crate) fn is_on_track(&self, now: LocalWallTime, monotonic_now: Instant) -> bool {
        if !within_countdown_completion_grace(now, &self.window) {
            return false;
        }
        if now.unix_ms
            > self
                .ends_at_ms
                .saturating_add(COUNTDOWN_CLOCK_DRIFT_TOLERANCE_MS)
        {
            return false;
        }
        let wall_elapsed_ms = now.unix_ms.saturating_sub(self.started_wall_ms);
        let mono_elapsed_ms = i64::try_from(
            monotonic_now
                .saturating_duration_since(self.started_mono)
                .as_millis(),
        )
        .unwrap_or(i64::MAX);
        wall_elapsed_ms.abs_diff(mono_elapsed_ms) <= COUNTDOWN_CLOCK_DRIFT_TOLERANCE_MS as u64
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ActiveCountdownRef<'a> {
    pub version: &'a str,
    pub timing: &'a CountdownTiming,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ScheduleAction {
    /// No scheduled action needed right now.
    Noop,
    /// Cancel any active countdown because eligibility, settings, or window changed.
    CancelCountdown,
    /// Trigger a background check at the start of the window to discover/download updates.
    TriggerCheck { window_date: String },
    /// Trigger download for an already-discovered `Available` update inside the window.
    TriggerDownload { window_date: String },
    /// Probe the Host's idle state before starting the 60s countdown.
    ProbeHostIdle {
        version: String,
        window: ActiveWindow,
    },
}

#[derive(Default)]
pub(crate) struct SchedulerTracker {
    checked_window_date: Option<String>,
    downloaded_window_date: Option<String>,
    last_busy: Option<(String, Instant)>,
}

impl SchedulerTracker {
    pub(crate) fn note_check_triggered(&mut self, window_date: &str) {
        self.checked_window_date = Some(window_date.to_owned());
    }

    pub(crate) fn note_download_triggered(&mut self, window_date: &str) {
        self.downloaded_window_date = Some(window_date.to_owned());
    }

    pub(crate) fn note_busy(&mut self, window_date: &str, monotonic_now: Instant) {
        self.last_busy = Some((window_date.to_owned(), monotonic_now));
    }

    pub(crate) fn clear_busy(&mut self) {
        self.last_busy = None;
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn evaluate(
        &mut self,
        now: LocalWallTime,
        monotonic_now: Instant,
        eligible: bool,
        scheduled_restart_time: &str,
        status: Status,
        ready_version: Option<&str>,
        blocked_for_window: impl FnOnce(&str, &str) -> bool,
        active_countdown: Option<ActiveCountdownRef<'_>>,
    ) -> ScheduleAction {
        if !eligible {
            self.clear_busy();
            return if active_countdown.is_some() {
                ScheduleAction::CancelCountdown
            } else {
                ScheduleAction::Noop
            };
        }

        if let Some(active) = active_countdown {
            let still_matches = active
                .timing
                .window
                .matches_scheduled_time(scheduled_restart_time)
                && status == Status::Ready
                && ready_version == Some(active.version)
                && !blocked_for_window(active.version, &active.timing.window.window_date);
            if !still_matches {
                return ScheduleAction::CancelCountdown;
            }
            if !active.timing.is_on_track(now, monotonic_now) {
                self.note_busy(&active.timing.window.window_date, monotonic_now);
                return ScheduleAction::CancelCountdown;
            }
            return ScheduleAction::Noop;
        }

        let Some(window) = active_window(now, scheduled_restart_time) else {
            self.clear_busy();
            return ScheduleAction::Noop;
        };

        match status {
            Status::Idle | Status::UpToDate | Status::Error => {
                if self.checked_window_date.as_deref() != Some(window.window_date.as_str()) {
                    return ScheduleAction::TriggerCheck {
                        window_date: window.window_date,
                    };
                }
                ScheduleAction::Noop
            }
            Status::Available => {
                if self.downloaded_window_date.as_deref() != Some(window.window_date.as_str()) {
                    return ScheduleAction::TriggerDownload {
                        window_date: window.window_date,
                    };
                }
                ScheduleAction::Noop
            }
            Status::Checking | Status::Downloading | Status::Installing => ScheduleAction::Noop,
            Status::Ready => {
                let Some(version) = ready_version else {
                    return ScheduleAction::Noop;
                };
                if blocked_for_window(version, &window.window_date) {
                    return ScheduleAction::Noop;
                }
                if let Some((busy_date, at)) = &self.last_busy
                    && busy_date == &window.window_date
                    && monotonic_now.saturating_duration_since(*at) < BUSY_RETRY_INTERVAL
                {
                    return ScheduleAction::Noop;
                }
                ScheduleAction::ProbeHostIdle {
                    version: version.to_owned(),
                    window,
                }
            }
        }
    }
}
