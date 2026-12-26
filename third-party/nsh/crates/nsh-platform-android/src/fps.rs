//! The performance monitor (`nsh run --fps`, `nsh test --fps`, `NSH_FPS=1`,
//! the app's `setFpsEnabled`): once a second, one `nsh::fps` line of what the
//! surface's frames and commits cost, from its [`PerfMonitor`], in the shape
//! of iOS's and the desktops' (`examples/gallery/tools/perf.py` reads them
//! all):
//!
//! `fps 120/120 frame 1.21/1.10/2.40/3.90 gap 8.33/8.33/8.40/16.70 over 0%
//! tick 0.40/… drain 0.30/… scroll 0.20/… commits 20 js 0.30/… core 0.50/…
//! items 42 engine 3% cpu 24% mem 92.4 MB heap 85.0 MB objects
//! 640000 nodes 6100 ids 8192 gc 2/94.1 auto 0/0.0`: frames shown in the second over
//! the display's rate, the UI thread's time per shown frame, the gaps
//! between shown frames, the share of frames over one refresh; its phases:
//! `tick` (native animations on the `Choreographer`), `drain` (applying the
//! engine's batches, `Mounter.apply`) and `scroll` (scroll views' offsets:
//! lists, sticky cells, bound values); the engine's commits with their JS
//! and core time, mount items per commit, the engine thread's busy share,
//! the process' CPU (percent of one core) and resident memory (milliseconds
//! as mean/p50/p95/max).
//!
//! Java does the UI thread's part while the monitor runs (`NshView`'s
//! `measuring`): it times that work (`Native.perfWork`) and closes a frame
//! at every display refresh, a `Choreographer` frame callback of its own
//! (`Native.perfVsync`): a refresh in which the surface's work changed
//! something is a shown frame. Nothing is timed while it is off.

use std::{sync::Arc, time::Duration};

use nsh_core::time::Instant;
use nsh_engine::perf::{PerfMonitor, PerfSnapshot, ProcessSampler, Stat};

/// How often a line is logged.
const PERIOD: Duration = Duration::from_secs(1);

/// What `Native.perfWork` timed: `NshView.PERF_*`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Work {
    /// Native animations stepped on a display frame.
    Tick,
    /// A batch was applied.
    Drain,
    /// A scroll view moved and what follows it was updated.
    Scroll,
}

impl Work {
    pub(crate) fn from_java(kind: i32) -> Option<Work> {
        match kind {
            0 => Some(Work::Tick),
            1 => Some(Work::Drain),
            2 => Some(Work::Scroll),
            _ => None,
        }
    }
}

/// The phases' samples since the last line.
#[derive(Default)]
struct Phases {
    tick: Vec<Duration>,
    drain: Vec<Duration>,
    scroll: Vec<Duration>,
}

/// The monitor of one surface (`Host::fps`), used on the UI thread.
pub(crate) struct Fps {
    pub(crate) monitor: Arc<PerfMonitor>,
    sampler: ProcessSampler,
    phases: Phases,
    logged: Instant,
}

impl Fps {
    pub(crate) fn new() -> Fps {
        Fps {
            monitor: Arc::new(PerfMonitor::new()),
            sampler: ProcessSampler::new(),
            phases: Phases::default(),
            logged: Instant::now(),
        }
    }

    /// The UI thread spent `cost` on `work`; `changed`: what the screen
    /// shows changed.
    pub(crate) fn worked(&mut self, work: Work, cost: Duration, changed: bool) {
        self.monitor.record_work(cost, changed);
        match work {
            Work::Tick => self.phases.tick.push(cost),
            Work::Drain => self.phases.drain.push(cost),
            Work::Scroll => self.phases.scroll.push(cost),
        }
    }

    /// The display refreshed, `period` after the one before: closes the
    /// frame, and logs a line once a second.
    pub(crate) fn refreshed(&mut self, period: Duration) {
        let now = Instant::now();
        self.monitor.vsync(now, period);
        if now.duration_since(self.logged) < PERIOD {
            return;
        }
        self.logged = now;
        self.monitor.set_process(self.sampler.sample());
        let phases = [
            stat(&mut self.phases.tick),
            stat(&mut self.phases.drain),
            stat(&mut self.phases.scroll),
        ];
        log::info!(target: nsh_engine::perf::LOG_TARGET, "{}", line(&self.monitor.snapshot(), &phases));
    }
}

/// One second's line (see the module documentation).
fn line(s: &PerfSnapshot, phases: &[Stat; 3]) -> String {
    let process = &s.process;
    format!(
        "fps {:.0}/{:.0} frame {} gap {} over {:.0}% tick {} drain {} scroll {} commits {:.0} js {} core {} \
         items {:.0} engine {:.0}% cpu {} mem {} {} gc {}/{:.1} auto {}/{:.1}",
        s.fps,
        s.refresh_rate.unwrap_or(0.0),
        ms(&s.frame),
        ms(&s.frame_interval),
        s.dropped * 100.0,
        ms(&phases[0]),
        ms(&phases[1]),
        ms(&phases[2]),
        s.commits,
        ms(&s.js),
        ms(&s.layout),
        s.items,
        s.engine_busy,
        process.cpu.map_or("-".into(), |c| format!("{c:.0}%")),
        process
            .memory
            .map_or("-".into(), |m| format!("{:.1} MB", m as f64 / 1e6)),
        nsh_engine::perf::memory_fields(s.memory.as_ref()),
        s.gc.count,
        s.gc.longest.as_secs_f64() * 1e3,
        s.gc.auto,
        s.gc.auto_longest.as_secs_f64() * 1e3,
    )
}

/// The distribution of `samples`, which it empties.
fn stat(samples: &mut Vec<Duration>) -> Stat {
    let mut stat = Stat::default();
    if samples.is_empty() {
        return stat;
    }
    samples.sort_unstable();
    let n = samples.len();
    stat.mean = samples.iter().sum::<Duration>() / n as u32;
    stat.p50 = samples[n / 2];
    stat.p95 = samples[(n * 95 / 100).min(n - 1)];
    stat.max = samples[n - 1];
    samples.clear();
    stat
}

/// `mean/p50/p95/max` in milliseconds.
fn ms(stat: &Stat) -> String {
    let ms = |d: Duration| d.as_secs_f64() * 1e3;
    format!(
        "{:.2}/{:.2}/{:.2}/{:.2}",
        ms(stat.mean),
        ms(stat.p50),
        ms(stat.p95),
        ms(stat.max)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn java_kinds_name_the_phases() {
        assert_eq!(Work::from_java(0), Some(Work::Tick));
        assert_eq!(Work::from_java(1), Some(Work::Drain));
        assert_eq!(Work::from_java(2), Some(Work::Scroll));
        assert_eq!(Work::from_java(3), None);
    }

    #[test]
    fn a_phase_reads_as_its_distribution_and_starts_over() {
        let mut samples = vec![
            Duration::from_millis(3),
            Duration::from_millis(1),
            Duration::from_millis(2),
        ];
        let stat = stat(&mut samples);
        assert_eq!(stat.mean, Duration::from_millis(2));
        assert_eq!(stat.p50, Duration::from_millis(2));
        assert_eq!(stat.max, Duration::from_millis(3));
        assert!(samples.is_empty());
        assert_eq!(ms(&stat), "2.00/2.00/3.00/3.00");
    }
}
