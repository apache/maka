//! Where a commit's time goes ([`CommitPhases`]), for the performance
//! monitor and `--trace` (`nsh-engine`'s `perf.rs`).
//!
//! The commit is one timeline cut into consecutive laps: each
//! [`Core::lap`] gives the time since the previous lap to one phase, so the
//! phases add up to the commit's whole time and nothing is counted twice.
//! The text engine's typesetting is timed where it runs (inside layout,
//! mostly, `MeasureCache::typeset`) and moved from the lap it fell in to
//! [`CommitPhases::text`].
//!
//! Nothing is timed while timing is off ([`Core::set_phase_timing`]): a lap
//! is then one branch on an `Option`.

use std::time::Duration;

use super::Core;
use crate::{text::TextEngine, time::Instant};

/// The core's time in one or more commits, by phase. The phases follow one
/// another, so their sum is the time measured ([`CommitPhases::total`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct CommitPhases {
    /// Applying the ops (`Core::apply`). The engine, which calls it op by
    /// op, measures it; [`Core::take_commit_phases`] leaves it zero.
    pub apply: Duration,
    /// Rendering components: Rust components' patches and the views they
    /// make, the rows culling asked for, built-in scroll bars, and what
    /// waited for the app's answers.
    pub components: Duration,
    /// Flushing what changed before layout: styles, focus, colors,
    /// overlays, kept rows and the nodes marked dirty.
    pub flush: Duration,
    /// Computing the layout and emitting frames, and placing what follows
    /// it (followers, scroll bars, overlays, paced views).
    pub layout: Duration,
    /// Culling: the views scroll views make and release as their windows
    /// move, and the placeholders sized again.
    pub cull: Duration,
    /// Lists: updating their windows, placing their cells and binding the
    /// components' own lists in further rounds.
    pub lists: Duration,
    /// The text engine: typesetting texts no cache held (wherever it ran)
    /// and the final layout of the texts that changed.
    pub text: Duration,
    /// Commands: answering measurements, resolving scroll and focus
    /// commands, checking grants and queuing what goes to the platform.
    pub commands: Duration,
    /// Finishing the batch: shared elements, scoped frames, transitions and
    /// the tree order.
    pub mount: Duration,
}

impl CommitPhases {
    /// The sum of the phases.
    pub fn total(&self) -> Duration {
        self.apply
            + self.components
            + self.flush
            + self.layout
            + self.cull
            + self.lists
            + self.text
            + self.commands
            + self.mount
    }

    /// The phases with their names, in the order a commit runs them.
    pub fn named(&self) -> [(&'static str, Duration); 9] {
        [
            ("apply", self.apply),
            ("components", self.components),
            ("flush", self.flush),
            ("layout", self.layout),
            ("cull", self.cull),
            ("lists", self.lists),
            ("text", self.text),
            ("commands", self.commands),
            ("mount", self.mount),
        ]
    }

    fn slot(&mut self, phase: Phase) -> &mut Duration {
        match phase {
            Phase::Components => &mut self.components,
            Phase::Flush => &mut self.flush,
            Phase::Layout => &mut self.layout,
            Phase::Cull => &mut self.cull,
            Phase::Lists => &mut self.lists,
            Phase::Text => &mut self.text,
            Phase::Commands => &mut self.commands,
            Phase::Mount => &mut self.mount,
        }
    }
}

impl std::ops::AddAssign for CommitPhases {
    fn add_assign(&mut self, other: Self) {
        self.apply += other.apply;
        self.components += other.components;
        self.flush += other.flush;
        self.layout += other.layout;
        self.cull += other.cull;
        self.lists += other.lists;
        self.text += other.text;
        self.commands += other.commands;
        self.mount += other.mount;
    }
}

/// The phase a lap ends ([`Core::lap`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Phase {
    Components,
    Flush,
    Layout,
    Cull,
    Lists,
    Text,
    Commands,
    Mount,
}

/// The clock of the commit under way ([`Core::lap`]).
#[derive(Debug, Default)]
pub(super) struct PhaseClock {
    /// Whether commits are timed ([`Core::set_phase_timing`]).
    pub(super) on: bool,
    /// The end of the last lap, while a commit is timed.
    mark: Option<Instant>,
    /// What the laps measured since the last [`Core::take_commit_phases`].
    pub(super) phases: CommitPhases,
}

impl<M: TextEngine> Core<M> {
    /// Times commits by phase ([`CommitPhases`]) from now on, or stops.
    /// Off by default: the engine turns it on while a performance monitor
    /// or a trace reads it.
    pub fn set_phase_timing(&mut self, on: bool) {
        self.phase_clock.on = on;
        self.measure_cache.timing = on;
        if !on {
            self.phase_clock.mark = None;
            self.measure_cache.typeset = Duration::ZERO;
        }
    }

    /// The time the commits took by phase since the last call (all zero
    /// while timing is off, [`Core::set_phase_timing`]).
    pub fn take_commit_phases(&mut self) -> CommitPhases {
        std::mem::take(&mut self.phase_clock.phases)
    }

    /// Starts the clock of a commit.
    pub(super) fn start_laps(&mut self) {
        if self.phase_clock.on {
            self.phase_clock.mark = Some(Instant::now());
            // Typesetting outside a commit (a measurement JS asked for) is
            // not this commit's.
            self.measure_cache.typeset = Duration::ZERO;
        }
    }

    /// Gives the time since the previous lap to `phase`, less the text
    /// engine's typesetting in it, which goes to [`CommitPhases::text`].
    pub(super) fn lap(&mut self, phase: Phase) {
        let Some(mark) = self.phase_clock.mark else {
            return;
        };
        let now = Instant::now();
        let lap = now.saturating_duration_since(mark);
        let typeset = std::mem::take(&mut self.measure_cache.typeset).min(lap);
        let phases = &mut self.phase_clock.phases;
        phases.text += typeset;
        *phases.slot(phase) += lap - typeset;
        self.phase_clock.mark = Some(now);
    }

    /// Ends the clock of a commit, the last lap `phase`'s.
    pub(super) fn end_laps(&mut self, phase: Phase) {
        self.lap(phase);
        self.phase_clock.mark = None;
    }
}
