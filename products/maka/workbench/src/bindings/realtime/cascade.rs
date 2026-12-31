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

//! Client-side local audio pipeline for Cascade voice calls.
//!
//! Hardware AEC microphone capture, `PlaybackQueue`, and `PhysicalStopMonitor` remain in
//! `maka-desktop-shell`. This module runs inside `maka-workbench` and connects via
//! `DeviceSession::cascade`:
//! `AEC PCM -> Silero VAD (Cascade-only) -> Qwen3-ASR -> UserUtterance { text, start_ms }`
//! and `SpeakClause -> OS-native TTS PCM -> PlaybackQueue -> aligned Playout receipt`.

use maka_audio_duplex::{FRAME_SAMPLES, SAMPLE_RATE};
use maka_model::duplex::{
    ActivityHint, Audio, ContextSupport, Event, Output, Playback, Playout, RealtimeCapabilities,
    Vision, WindowPolicy, WindowSpec,
};
use maka_settings_native::dictation::{
    assets::{VoiceAssetManager, default_voice_assets_dir},
    qwen3_asr::Qwen3AsrWorker,
    silero_vad::{
        ActiveVadInfo, DEFAULT_SILERO_SPEECH_THRESHOLD, VadSelectionPolicy, resolve_vad_detector,
    },
    vad::{EndpointEvent, EndpointReason, EndpointTracker, VadConfig, VadDetector},
};
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;

pub const CASCADE_OUTPUT_HZ: u32 = 24_000;
const TTS_CHUNK_SAMPLES: usize = (CASCADE_OUTPUT_HZ as usize) / 25; // 40 ms chunks
/// Maximum unplayed PCM buffered ahead of the speaker in Cascade mode.
/// Kept strictly below the 30 s `PlaybackQueue` ring so fast local TTS cannot overflow it.
pub const MAX_CASCADE_QUEUED_PLAYOUT_MS: u64 = 16_000;
const PRE_ROLL_SAMPLES: usize = (SAMPLE_RATE * 300) / 1000; // 300 ms pre-roll @ 16 kHz
const CASCADE_VAD_FRAME_MS: u32 = 32; // 512 samples @ 16 kHz (native Silero v5 frame size)
const CASCADE_VAD_ENERGY_THRESHOLD: f32 = 0.015;
const CASCADE_VAD_MIN_SPEECH_MS: u64 = 96;
const CASCADE_VAD_SILENCE_HANGOVER_MS: u64 = 600;
const CASCADE_VAD_MAX_UTTERANCE_MS: u64 = 30_000;

/// Single 20 ms hardware-AEC microphone frame forwarded from `desktop-shell` to `workbench`.
#[derive(Clone, Debug)]
pub struct CascadeMicFrame {
    pub offset_ms: u64,
    pub samples: [i16; FRAME_SAMPLES],
    pub muted: bool,
    pub playing: bool,
}

/// Cancellable playout backpressure shared between `workbench` TTS and `desktop-shell` playout.
///
/// Tracks unplayed PCM duration pushed ahead of the speaker and blocks TTS pushes when the
/// in-flight budget approaches `max_queued_ms` (< 30 s ring). Wakes immediately on playback
/// consumption, `Playout` completion, barge-in, or call stop.
pub struct PlayoutBackpressure {
    queued_ms: AtomicU64,
    max_queued_ms: u64,
    notify: Notify,
}

impl PlayoutBackpressure {
    pub fn new(max_queued_ms: u64) -> Self {
        Self {
            queued_ms: AtomicU64::new(0),
            max_queued_ms: max_queued_ms.max(40),
            notify: Notify::new(),
        }
    }

    pub fn queued_ms(&self) -> u64 {
        self.queued_ms.load(Ordering::Acquire)
    }

    pub fn max_queued_ms(&self) -> u64 {
        self.max_queued_ms
    }

    /// Reserves `chunk_ms` of speaker buffer headroom, waiting cancellably if at capacity.
    /// Returns `false` if cancelled before the reservation was granted.
    pub async fn reserve(
        &self,
        chunk_ms: u64,
        cancel: &CancellationToken,
        stop: &CancellationToken,
    ) -> bool {
        if chunk_ms == 0 {
            return !cancel.is_cancelled() && !stop.is_cancelled();
        }
        loop {
            if cancel.is_cancelled() || stop.is_cancelled() {
                return false;
            }
            let notified = self.notify.notified();
            tokio::pin!(notified);
            // Register before reading `queued_ms` so a concurrent `release()`/`reset()` calling
            // `notify_waiters()` between `load()` and `select!` can never lose a wakeup.
            notified.as_mut().enable();
            let current = self.queued_ms.load(Ordering::Acquire);
            if current == 0 || current.saturating_add(chunk_ms) <= self.max_queued_ms {
                if self
                    .queued_ms
                    .compare_exchange(
                        current,
                        current.saturating_add(chunk_ms),
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_ok()
                {
                    return true;
                }
                continue;
            }
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return false,
                _ = stop.cancelled() => return false,
                _ = &mut notified => {}
            }
        }
    }

    /// Releases `ms` of speaker buffer credit as playback consumes or drops audio.
    pub fn release(&self, ms: u64) {
        if ms == 0 {
            return;
        }
        let mut current = self.queued_ms.load(Ordering::Acquire);
        loop {
            let next = current.saturating_sub(ms);
            match self.queued_ms.compare_exchange_weak(
                current,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(actual) => current = actual,
            }
        }
        self.notify.notify_waiters();
    }

    /// Clears all in-flight playout credit immediately (e.g. on `PlaybackQueue::interrupt()`).
    pub fn reset(&self) {
        self.queued_ms.store(0, Ordering::Release);
        self.notify.notify_waiters();
    }
}

/// Bridge injected into `DeviceSession` when running in Cascade mode.
pub struct CascadeDevice {
    pub mic_frames: mpsc::Sender<CascadeMicFrame>,
    /// Carries the new `suppressed_through_turn` floor so `desktop-shell` cuts playback and
    /// drains stale queued `BakaAudio` / `AwaitPlayout` events from `config.events`.
    pub barge_in: mpsc::Receiver<u64>,
    /// Shared monotonic turn floor checked by `desktop-shell` before feeding `PlaybackQueue`.
    pub suppressed_through_turn: Arc<AtomicU64>,
    /// Highest turn accepted by `receive`; used by `desktop-shell` on `Esc` to advance
    /// `suppressed_through_turn` synchronously before/with `PlaybackQueue::interrupt()`.
    pub highest_seen_turn: Arc<AtomicU64>,
    /// Shared playout backpressure released as `PlaybackQueue::advance()` drains audio.
    pub backpressure: Arc<PlayoutBackpressure>,
}

/// Capabilities presented to `PlaybackQueue` for Cascade local TTS playback.
pub fn cascade_capabilities() -> RealtimeCapabilities {
    RealtimeCapabilities {
        input_hz: SAMPLE_RATE as u32,
        encoding: Audio::Pcm16,
        output_hz: CASCADE_OUTPUT_HZ,
        unit_samples: None,
        vision: Vision::None,
        context: ContextSupport::StandaloneEvent,
        user_endpoint: false,
        emits_user_transcript: true,
        user_text: true,
        silence_interval: None,
        window: WindowSpec {
            policy: WindowPolicy::ServerManaged,
            max_session_age: None,
        },
        session_relative_clock: false,
    }
}

pub fn cascade_vad_config() -> VadConfig {
    VadConfig {
        frame_duration_ms: CASCADE_VAD_FRAME_MS,
        speech_threshold: CASCADE_VAD_ENERGY_THRESHOLD,
        min_speech_ms: CASCADE_VAD_MIN_SPEECH_MS,
        silence_hangover_ms: CASCADE_VAD_SILENCE_HANGOVER_MS,
        max_utterance_ms: CASCADE_VAD_MAX_UTTERANCE_MS,
    }
}

/// Commands produced by the local Cascade pipeline to send over `realtimePush`.
#[derive(Debug)]
pub enum CascadeControl {
    UserUtterance { text: String, start_ms: u64 },
    CancelSpeech,
    SyntheticPlayout(Playout),
}

/// Clause queued for ordered local TTS synthesis.
#[derive(Clone, Debug)]
pub struct ClauseJob {
    pub id: String,
    pub output: Output,
    pub text: String,
}

/// Completed-word boundary timing reported by OS-native TTS (UTF-8 byte end offset in clause text).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WordBoundary {
    pub byte_end: usize,
    pub audio_ms: u64,
}

/// Synthesized mono PCM16 audio and optional word-boundary alignment metadata.
#[derive(Clone, Debug)]
pub struct SynthesizedClause {
    pub pcm: Vec<i16>,
    pub sample_rate: u32,
    pub word_boundaries: Vec<WordBoundary>,
}

/// Metadata retained until `PlaybackQueue` emits the matching `Playout` receipt.
#[derive(Clone, Debug)]
pub struct SynthesizedClauseMeta {
    pub text: String,
    pub total_audio_ms: u64,
    pub word_boundaries: Vec<WordBoundary>,
}

/// Parses the turn number from `Output::Stream("{turn}:{clause}")`.
pub fn parse_stream_turn(output: &Output) -> Option<u64> {
    let Output::Stream(tag) = output else {
        return None;
    };
    let (turn, _) = tag.split_once(':')?;
    turn.parse::<u64>().ok()
}

/// Computes the spoken prefix for an interrupted clause using OS TTS completed-word boundaries
/// when available, falling back to `through_ms / total_audio_ms` proportion on clean UTF-8
/// boundaries.
pub fn compute_aligned_prefix(meta: &SynthesizedClauseMeta, through_ms: u64) -> String {
    let trimmed = meta.text.trim();
    if through_ms == 0 || trimmed.is_empty() {
        return String::new();
    }
    if meta.total_audio_ms > 0 && through_ms >= meta.total_audio_ms {
        return trimmed.to_owned();
    }
    if !meta.word_boundaries.is_empty() {
        let mut best_byte_end = 0usize;
        for boundary in &meta.word_boundaries {
            if boundary.audio_ms <= through_ms {
                best_byte_end = best_byte_end.max(boundary.byte_end);
            }
        }
        if best_byte_end > 0 {
            let clamped = snap_to_char_boundary(&meta.text, best_byte_end.min(meta.text.len()));
            return meta.text[..clamped].trim().to_owned();
        }
        return String::new();
    }
    if meta.total_audio_ms == 0 {
        return String::new();
    }
    let ratio = (through_ms as f64 / meta.total_audio_ms as f64).clamp(0.0, 1.0);
    let total_chars = meta.text.chars().count();
    let target_chars = ((total_chars as f64) * ratio).floor() as usize;
    if target_chars == 0 {
        return String::new();
    }
    let byte_end = meta
        .text
        .char_indices()
        .nth(target_chars)
        .map(|(idx, _)| idx)
        .unwrap_or(meta.text.len());
    let slice = &meta.text[..byte_end];
    let cuts_mid_ascii_word = meta.text[byte_end..]
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric())
        && slice
            .chars()
            .last()
            .is_some_and(|c| c.is_ascii_alphanumeric());
    let snapped = if cuts_mid_ascii_word {
        slice
            .rfind(char::is_whitespace)
            .map(|idx| &slice[..idx])
            .unwrap_or(slice)
    } else {
        slice
    };
    snapped.trim().to_owned()
}

fn snap_to_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

#[cfg(target_os = "macos")]
fn utf16_offset_to_utf8_byte(text: &str, utf16_target: usize) -> usize {
    let mut utf16_acc = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if utf16_acc >= utf16_target {
            return byte_idx;
        }
        utf16_acc += ch.len_utf16();
    }
    text.len()
}

/// Shared FIFO stop-ack barrier, turn-epoch fence, and clause alignment registry for Cascade mode.
///
/// Uses an explicit `pending_stop_acks` barrier incremented on `CancelSpeech` and decremented
/// on Host `Event::StopAudio` rather than a sticky flag, so `Esc`, mid-call typed text
/// (`RealtimeCommand::Text`), tool continuations, and noise/empty VAD triggers never leave
/// Baka permanently muted.
const MAX_UNPLAYED_DEDUP: usize = 128;

fn unplayed_playout(output: Output, transcript_id: Option<String>) -> Playout {
    Playout {
        output,
        transcript_id,
        from_ms: 0,
        through_ms: 0,
        state: Playback::Interrupted,
        aligned_prefix: Some(String::new()),
    }
}

pub struct CascadeSharedState {
    inner: Mutex<CascadeInner>,
    suppressed_turn_atomic: Arc<AtomicU64>,
    highest_seen_turn_atomic: Arc<AtomicU64>,
    backpressure: Arc<PlayoutBackpressure>,
    clause_notify: Notify,
    unplayed_notify: Notify,
    stop: CancellationToken,
}

struct CascadeInner {
    suppressed_through_turn: u64,
    highest_seen_turn: u64,
    pending_stop_acks: u64,
    active_tts_cancel: CancellationToken,
    baka_thinking_or_speaking: bool,
    clause_queue: VecDeque<ClauseJob>,
    queue_closed: bool,
    unplayed_receipts: VecDeque<Playout>,
    unplayed_sent: VecDeque<Output>,
    clause_meta: BTreeMap<Output, SynthesizedClauseMeta>,
    last_endpoint_at: Option<Instant>,
    first_audio_recorded_for_turn: u64,
    measured_latencies_ms: Vec<u64>,
}

impl CascadeSharedState {
    pub fn new(stop: CancellationToken) -> Self {
        Self::with_backpressure(
            stop,
            Arc::new(PlayoutBackpressure::new(MAX_CASCADE_QUEUED_PLAYOUT_MS)),
        )
    }

    pub fn with_backpressure(
        stop: CancellationToken,
        backpressure: Arc<PlayoutBackpressure>,
    ) -> Self {
        let active_tts_cancel = stop.child_token();
        Self {
            inner: Mutex::new(CascadeInner {
                suppressed_through_turn: 0,
                highest_seen_turn: 0,
                pending_stop_acks: 0,
                active_tts_cancel,
                baka_thinking_or_speaking: false,
                clause_queue: VecDeque::new(),
                queue_closed: false,
                unplayed_receipts: VecDeque::new(),
                unplayed_sent: VecDeque::new(),
                clause_meta: BTreeMap::new(),
                last_endpoint_at: None,
                first_audio_recorded_for_turn: 0,
                measured_latencies_ms: Vec::new(),
            }),
            suppressed_turn_atomic: Arc::new(AtomicU64::new(0)),
            highest_seen_turn_atomic: Arc::new(AtomicU64::new(0)),
            backpressure,
            clause_notify: Notify::new(),
            unplayed_notify: Notify::new(),
            stop,
        }
    }

    fn sync_floor(&self, inner: &mut CascadeInner) -> u64 {
        let atomic_floor = self.suppressed_turn_atomic.load(Ordering::Acquire);
        if atomic_floor > inner.suppressed_through_turn {
            inner.suppressed_through_turn = atomic_floor;
        }
        inner.suppressed_through_turn
    }

    fn store_floor(&self, inner: &mut CascadeInner, floor: u64) -> u64 {
        let synced = self.sync_floor(inner).max(floor);
        inner.suppressed_through_turn = synced;
        self.suppressed_turn_atomic
            .fetch_max(synced, Ordering::AcqRel);
        synced
    }

    pub fn suppressed_turn_atomic(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.suppressed_turn_atomic)
    }

    pub fn highest_seen_turn_atomic(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.highest_seen_turn_atomic)
    }

    pub fn backpressure(&self) -> Arc<PlayoutBackpressure> {
        Arc::clone(&self.backpressure)
    }

    fn push_unplayed_locked(
        inner: &mut CascadeInner,
        output: Output,
        transcript_id: Option<String>,
    ) -> bool {
        if inner.unplayed_sent.contains(&output) {
            return false;
        }
        if inner.unplayed_sent.len() >= MAX_UNPLAYED_DEDUP {
            inner.unplayed_sent.pop_front();
        }
        inner.unplayed_sent.push_back(output.clone());
        inner
            .unplayed_receipts
            .push_back(unplayed_playout(output, transcript_id));
        true
    }

    /// Records a deterministic 0 ms unplayed `Playback::Interrupted` receipt for a clause that
    /// was cancelled before any PCM reached `PlaybackQueue`, waking `transmit` without blocking.
    pub fn push_unplayed_receipt(&self, output: Output, transcript_id: Option<String>) {
        let pushed = {
            let mut inner = self.inner.lock().unwrap();
            Self::push_unplayed_locked(&mut inner, output, transcript_id)
        };
        if pushed {
            self.unplayed_notify.notify_one();
        }
    }

    /// Pops the next deterministic unplayed `Playout` receipt for `transmit`, waiting
    /// cancellably without missed wakeups. Cancellation-safe inside `tokio::select!`.
    pub async fn next_unplayed_receipt(&self, stop: &CancellationToken) -> Option<Playout> {
        loop {
            if stop.is_cancelled() {
                return None;
            }
            let notified = self.unplayed_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let mut inner = self.inner.lock().unwrap();
                if let Some(report) = inner.unplayed_receipts.pop_front() {
                    return Some(report);
                }
            }
            tokio::select! {
                biased;
                _ = stop.cancelled() => return None,
                _ = &mut notified => {}
            }
        }
    }

    /// Synchronously validates turn watermarks and enqueues `job` in `receive` without ever
    /// blocking on TTS playout backpressure. Returns `false` if dropped by the stop-ack barrier
    /// or a superseded turn watermark, emitting a deterministic unplayed receipt so Host never
    /// pins `settling_turns`.
    pub fn enqueue_clause(&self, job: ClauseJob) -> bool {
        let mut inner = self.inner.lock().unwrap();
        let floor = self.sync_floor(&mut inner);
        if let Some(turn) = parse_stream_turn(&job.output) {
            if inner.pending_stop_acks > 0 {
                self.store_floor(&mut inner, turn);
                let pushed = Self::push_unplayed_locked(&mut inner, job.output, Some(job.id));
                drop(inner);
                if pushed {
                    self.unplayed_notify.notify_one();
                }
                return false;
            }
            if turn <= floor {
                let pushed = Self::push_unplayed_locked(&mut inner, job.output, Some(job.id));
                drop(inner);
                if pushed {
                    self.unplayed_notify.notify_one();
                }
                return false;
            }
            let prev_highest = inner.highest_seen_turn;
            inner.highest_seen_turn = inner.highest_seen_turn.max(turn);
            self.highest_seen_turn_atomic
                .fetch_max(inner.highest_seen_turn, Ordering::AcqRel);
            if turn > prev_highest {
                inner
                    .clause_meta
                    .retain(|o, _| parse_stream_turn(o).is_none_or(|t| t > floor));
            }
        } else if inner.pending_stop_acks > 0 {
            let pushed = Self::push_unplayed_locked(&mut inner, job.output, Some(job.id));
            drop(inner);
            if pushed {
                self.unplayed_notify.notify_one();
            }
            return false;
        }
        inner.baka_thinking_or_speaking = true;
        inner.clause_queue.push_back(job);
        drop(inner);
        self.clause_notify.notify_one();
        true
    }

    /// Closes the clause queue so `run_tts_loop` exits cleanly once `receive` terminates.
    pub fn close_clause_queue(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.queue_closed = true;
        drop(inner);
        self.clause_notify.notify_waiters();
        self.unplayed_notify.notify_waiters();
    }

    /// Pops the next valid clause for `run_tts_loop`, waiting cancellably without missed wakeups.
    pub async fn next_clause(
        &self,
        stop: &CancellationToken,
    ) -> Option<(ClauseJob, CancellationToken)> {
        loop {
            if stop.is_cancelled() {
                return None;
            }
            let notified = self.clause_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let mut pushed_unplayed = false;
            let popped = {
                let mut inner = self.inner.lock().unwrap();
                let floor = self.sync_floor(&mut inner);
                let mut found = None;
                while let Some(job) = inner.clause_queue.pop_front() {
                    let valid = match parse_stream_turn(&job.output) {
                        Some(turn) => inner.pending_stop_acks == 0 && turn > floor,
                        None => inner.pending_stop_acks == 0,
                    };
                    if valid {
                        found = Some((job, inner.active_tts_cancel.clone()));
                        break;
                    }
                    if Self::push_unplayed_locked(&mut inner, job.output, Some(job.id)) {
                        pushed_unplayed = true;
                    }
                }
                if found.is_none() && inner.queue_closed {
                    Some(None)
                } else {
                    found.map(Some)
                }
            };
            if pushed_unplayed {
                self.unplayed_notify.notify_one();
            }
            if let Some(result) = popped {
                return result;
            }
            tokio::select! {
                biased;
                _ = stop.cancelled() => return None,
                _ = &mut notified => {}
            }
        }
    }

    /// Arms the FIFO stop-ack barrier when sending `CancelSpeech` (voice barge-in or `Esc`).
    /// Atomically flushes queued clauses (emitting unplayed receipts for each), cancels active
    /// synthesis, resets backpressure, and returns the updated `suppressed_through_turn` floor
    /// for `desktop-shell` draining.
    pub fn on_cancel_speech_sent(&self) -> u64 {
        let mut pushed_unplayed = false;
        let floor = {
            let mut inner = self.inner.lock().unwrap();
            inner.active_tts_cancel.cancel();
            inner.active_tts_cancel = self.stop.child_token();
            inner.pending_stop_acks = inner.pending_stop_acks.saturating_add(1);
            let highest = inner.highest_seen_turn;
            let floor = self.store_floor(&mut inner, highest);
            let drained: Vec<ClauseJob> = inner.clause_queue.drain(..).collect();
            for job in drained {
                if Self::push_unplayed_locked(&mut inner, job.output, Some(job.id)) {
                    pushed_unplayed = true;
                }
            }
            inner.baka_thinking_or_speaking = false;
            self.backpressure.reset();
            floor
        };
        if pushed_unplayed {
            self.unplayed_notify.notify_one();
        }
        floor
    }

    /// Handles Host `Event::StopAudio` on the FIFO update stream.
    /// Synchronously advances `suppressed_through_turn`, flushes any queued clauses (emitting
    /// unplayed receipts for each), decrements `pending_stop_acks`, and resets backpressure.
    pub fn on_stop_audio(&self) -> u64 {
        let mut pushed_unplayed = false;
        let floor = {
            let mut inner = self.inner.lock().unwrap();
            inner.active_tts_cancel.cancel();
            inner.active_tts_cancel = self.stop.child_token();
            inner.pending_stop_acks = inner.pending_stop_acks.saturating_sub(1);
            let highest = inner.highest_seen_turn;
            let floor = self.store_floor(&mut inner, highest);
            let drained: Vec<ClauseJob> = inner.clause_queue.drain(..).collect();
            for job in drained {
                if Self::push_unplayed_locked(&mut inner, job.output, Some(job.id)) {
                    pushed_unplayed = true;
                }
            }
            inner.baka_thinking_or_speaking = false;
            self.backpressure.reset();
            floor
        };
        if pushed_unplayed {
            self.unplayed_notify.notify_one();
        }
        floor
    }

    pub fn on_utterance_sent(&self, endpoint_at: Instant) {
        let mut inner = self.inner.lock().unwrap();
        inner.baka_thinking_or_speaking = true;
        inner.last_endpoint_at = Some(endpoint_at);
    }

    pub fn set_thinking(&self, thinking: bool) {
        let mut inner = self.inner.lock().unwrap();
        if thinking {
            inner.baka_thinking_or_speaking = true;
        }
    }

    /// True only while Baka is actively thinking/speaking on a non-suppressed turn.
    /// Aborted or stale `clause_meta` entries from turns `<= suppressed_through_turn` never pin
    /// this to `true`.
    pub fn is_baka_active(&self) -> bool {
        let mut inner = self.inner.lock().unwrap();
        let floor = self.sync_floor(&mut inner);
        inner.baka_thinking_or_speaking
            || !inner.clause_queue.is_empty()
            || inner
                .clause_meta
                .keys()
                .any(|o| parse_stream_turn(o).is_none_or(|t| t > floor))
    }

    pub fn is_turn_still_active(&self, output: &Output) -> bool {
        let mut inner = self.inner.lock().unwrap();
        let floor = self.sync_floor(&mut inner);
        let Some(turn) = parse_stream_turn(output) else {
            return inner.pending_stop_acks == 0;
        };
        inner.pending_stop_acks == 0 && turn > floor
    }

    /// Removes clause metadata for a clause aborted before its first PCM chunk reached `desktop-shell`.
    pub fn remove_clause_meta(&self, output: &Output) {
        self.inner.lock().unwrap().clause_meta.remove(output);
    }

    /// Registers clause metadata only once PCM has actually been submitted toward `PlaybackQueue`.
    pub fn register_clause_meta(&self, output: Output, meta: SynthesizedClauseMeta) {
        let mut inner = self.inner.lock().unwrap();
        let floor = inner.suppressed_through_turn;
        if parse_stream_turn(&output).is_some_and(|t| t <= floor) {
            return;
        }
        if inner.clause_meta.len() >= 128 {
            inner
                .clause_meta
                .retain(|o, _| parse_stream_turn(o).is_none_or(|t| t > floor));
            if inner.clause_meta.len() >= 128 {
                inner.clause_meta.clear();
            }
        }
        inner.clause_meta.insert(output, meta);
    }

    /// Records the first audible speaker PCM latency for a turn (last syllable -> speaker PCM).
    pub fn record_first_audio_if_new_turn(&self, output: &Output) -> Option<u64> {
        let mut inner = self.inner.lock().unwrap();
        let turn = parse_stream_turn(output)?;
        if turn <= inner.first_audio_recorded_for_turn {
            return None;
        }
        inner.first_audio_recorded_for_turn = turn;
        let endpoint = inner.last_endpoint_at?;
        let ms = endpoint.elapsed().as_millis() as u64;
        inner.measured_latencies_ms.push(ms);
        Some(ms)
    }

    /// Attaches `aligned_prefix` on `Playback::Interrupted` before sending `Playout` to Agent Host.
    pub fn annotate_playout(&self, report: &mut Playout) {
        let mut inner = self.inner.lock().unwrap();
        let floor = inner.suppressed_through_turn;
        match report.state {
            Playback::Progress => {}
            Playback::Complete => {
                inner.clause_meta.remove(&report.output);
                if !inner
                    .clause_meta
                    .keys()
                    .any(|o| parse_stream_turn(o).is_none_or(|t| t > floor))
                {
                    inner.baka_thinking_or_speaking = false;
                }
            }
            Playback::Interrupted => {
                if let Some(meta) = inner.clause_meta.remove(&report.output)
                    && report.aligned_prefix.is_none()
                {
                    report.aligned_prefix = Some(compute_aligned_prefix(&meta, report.through_ms));
                }
                if !inner
                    .clause_meta
                    .keys()
                    .any(|o| parse_stream_turn(o).is_none_or(|t| t > floor))
                {
                    inner.baka_thinking_or_speaking = false;
                }
            }
        }
    }

    #[cfg(test)]
    pub fn measured_latencies_ms(&self) -> Vec<u64> {
        self.inner.lock().unwrap().measured_latencies_ms.clone()
    }

    #[cfg(test)]
    pub fn clause_meta_len(&self) -> usize {
        self.inner.lock().unwrap().clause_meta.len()
    }

    #[cfg(test)]
    pub fn pending_stop_acks(&self) -> u64 {
        self.inner.lock().unwrap().pending_stop_acks
    }
}

/// Local ASR abstraction (production uses `Qwen3AsrWorker`; tests can inject a deterministic mock).
pub trait CascadeAsr: Send + Sync {
    fn transcribe_pcm16(
        &self,
        samples: Vec<i16>,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + '_>>;
}

pub struct Qwen3CascadeAsr {
    worker: Qwen3AsrWorker,
}

impl Qwen3CascadeAsr {
    pub fn from_default_assets() -> Result<(Self, VoiceAssetManager), String> {
        let root_dir = default_voice_assets_dir()
            .ok_or_else(|| "Unable to determine local voice assets directory".to_owned())?;
        let manager = VoiceAssetManager::for_local_reads(root_dir);
        let worker = Qwen3AsrWorker::from_asset_manager(manager.clone());
        Ok((Self { worker }, manager))
    }
}

impl CascadeAsr for Qwen3CascadeAsr {
    fn transcribe_pcm16(
        &self,
        samples: Vec<i16>,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + '_>> {
        Box::pin(async move {
            self.worker
                .transcribe_pcm16(samples, None, cancel)
                .await
                .map_err(|err| err.to_string())
        })
    }
}

/// Local OS-native TTS abstraction.
pub trait CascadeTts: Send + Sync {
    fn synthesize(
        &self,
        text: String,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<SynthesizedClause, String>> + Send + '_>>;
}

#[cfg(target_os = "macos")]
mod macos_tts {
    use super::*;
    use std::ffi::{CStr, CString, c_char, c_int};

    #[repr(C)]
    struct MakaTtsWordBoundary {
        utf16_start: usize,
        utf16_len: usize,
        audio_ms: u64,
    }

    #[repr(C)]
    struct MakaTtsSynthesisResult {
        samples: *mut i16,
        sample_count: usize,
        sample_rate: u32,
        boundaries: *mut MakaTtsWordBoundary,
        boundary_count: usize,
        error: *mut c_char,
    }

    #[repr(C)]
    struct MakaTtsVoiceInfo {
        identifier: *mut c_char,
        name: *mut c_char,
        language: *mut c_char,
    }

    #[repr(C)]
    struct MakaTtsVoiceList {
        voices: *mut MakaTtsVoiceInfo,
        count: usize,
    }

    unsafe extern "C" {
        pub(super) fn maka_macos_pump_main_runloop_once(seconds: f64);
        fn maka_macos_tts_synthesize(
            text_utf8: *const c_char,
            voice_id_utf8: *const c_char,
            target_sample_rate: u32,
            out_result: *mut MakaTtsSynthesisResult,
        ) -> c_int;
        fn maka_macos_tts_free_result(result: *mut MakaTtsSynthesisResult);
        fn maka_macos_tts_list_voices(out_list: *mut MakaTtsVoiceList) -> c_int;
        fn maka_macos_tts_free_voice_list(list: *mut MakaTtsVoiceList);
        fn maka_macos_traditional_to_simplified(text_utf8: *const c_char) -> *mut c_char;
        fn maka_macos_free_string(ptr: *mut c_char);
    }

    pub fn list_avspeech_voices() -> Vec<SystemTtsVoice> {
        let mut raw = MakaTtsVoiceList {
            voices: std::ptr::null_mut(),
            count: 0,
        };
        let status = unsafe { maka_macos_tts_list_voices(&mut raw) };
        let voices = if status == 0 && !raw.voices.is_null() && raw.count > 0 {
            let slice = unsafe { std::slice::from_raw_parts(raw.voices, raw.count) };
            slice
                .iter()
                .filter_map(|item| {
                    if item.identifier.is_null() || item.name.is_null() {
                        return None;
                    }
                    let id = unsafe { CStr::from_ptr(item.identifier) }
                        .to_string_lossy()
                        .into_owned();
                    let name = unsafe { CStr::from_ptr(item.name) }
                        .to_string_lossy()
                        .into_owned();
                    let language = if item.language.is_null() {
                        String::new()
                    } else {
                        unsafe { CStr::from_ptr(item.language) }
                            .to_string_lossy()
                            .into_owned()
                    };
                    Some(SystemTtsVoice { id, name, language })
                })
                .collect()
        } else {
            Vec::new()
        };
        unsafe {
            maka_macos_tts_free_voice_list(&mut raw);
        }
        voices
    }

    pub fn traditional_to_simplified_icu(text: &str) -> Option<String> {
        let c_text = CString::new(text).ok()?;
        let ptr = unsafe { maka_macos_traditional_to_simplified(c_text.as_ptr()) };
        if ptr.is_null() {
            return None;
        }
        let converted = unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned();
        unsafe {
            maka_macos_free_string(ptr);
        }
        Some(converted)
    }

    pub fn synthesize_avspeech_blocking(
        text: &str,
        voice_id: Option<&str>,
        target_rate: u32,
    ) -> Result<SynthesizedClause, String> {
        let c_text = CString::new(text).map_err(|_| "TTS text contains interior NUL".to_owned())?;
        let c_voice = match voice_id {
            Some(id) if !id.trim().is_empty() => {
                Some(CString::new(id).map_err(|_| "Voice ID contains interior NUL".to_owned())?)
            }
            _ => None,
        };
        let mut raw = MakaTtsSynthesisResult {
            samples: std::ptr::null_mut(),
            sample_count: 0,
            sample_rate: 0,
            boundaries: std::ptr::null_mut(),
            boundary_count: 0,
            error: std::ptr::null_mut(),
        };
        let rc = unsafe {
            maka_macos_tts_synthesize(
                c_text.as_ptr(),
                c_voice.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
                target_rate,
                &mut raw,
            )
        };
        let outcome = if rc != 0 {
            let msg = if !raw.error.is_null() {
                unsafe { CStr::from_ptr(raw.error) }
                    .to_string_lossy()
                    .into_owned()
            } else {
                "macOS AVSpeechSynthesizer synthesis failed".to_owned()
            };
            Err(msg)
        } else {
            let pcm = if !raw.samples.is_null() && raw.sample_count > 0 {
                unsafe { std::slice::from_raw_parts(raw.samples, raw.sample_count) }.to_vec()
            } else {
                Vec::new()
            };
            let word_boundaries = if !raw.boundaries.is_null() && raw.boundary_count > 0 {
                let raw_bounds =
                    unsafe { std::slice::from_raw_parts(raw.boundaries, raw.boundary_count) };
                raw_bounds
                    .iter()
                    .map(|b| WordBoundary {
                        byte_end: utf16_offset_to_utf8_byte(
                            text,
                            b.utf16_start.saturating_add(b.utf16_len),
                        ),
                        audio_ms: b.audio_ms,
                    })
                    .collect()
            } else {
                Vec::new()
            };
            Ok(SynthesizedClause {
                pcm,
                sample_rate: raw.sample_rate,
                word_boundaries,
            })
        };
        unsafe {
            maka_macos_tts_free_result(&mut raw);
        }
        outcome
    }
}

#[cfg(target_os = "macos")]
pub fn synthesize_macos_avspeech_blocking(
    text: &str,
    voice_id: Option<&str>,
    target_rate: u32,
) -> Result<SynthesizedClause, String> {
    macos_tts::synthesize_avspeech_blocking(text, voice_id, target_rate)
}

#[cfg(target_os = "macos")]
pub fn pump_macos_main_runloop_once(seconds: f64) {
    unsafe {
        macos_tts::maka_macos_pump_main_runloop_once(seconds);
    }
}

/// Metadata for an installed OS TTS voice exposed to Workbench settings.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemTtsVoice {
    pub id: String,
    pub name: String,
    pub language: String,
}

/// Normalizes, deduplicates by ID, and deterministically sorts OS TTS voices by language then name.
pub fn normalize_and_sort_tts_voices(voices: Vec<SystemTtsVoice>) -> Vec<SystemTtsVoice> {
    let mut seen = HashSet::new();
    let mut cleaned: Vec<SystemTtsVoice> = voices
        .into_iter()
        .filter_map(|voice| {
            let id = voice.id.trim().to_owned();
            let name = voice.name.trim().to_owned();
            let language = voice.language.trim().to_owned();
            if id.is_empty() || name.is_empty() || !seen.insert(id.clone()) {
                return None;
            }
            Some(SystemTtsVoice { id, name, language })
        })
        .collect();
    cleaned.sort_by(|a, b| {
        a.language
            .to_ascii_lowercase()
            .cmp(&b.language.to_ascii_lowercase())
            .then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
            .then_with(|| a.id.cmp(&b.id))
    });
    cleaned
}

/// Resolves a requested voice ID against the enumerated OS voices, returning `None` (system default
/// fallback) when unspecified or unavailable.
pub fn resolve_tts_voice_id<'a>(
    requested: Option<&'a str>,
    available: &[SystemTtsVoice],
) -> Option<&'a str> {
    let trimmed = requested.map(str::trim).filter(|id| !id.is_empty())?;
    available
        .iter()
        .any(|voice| voice.id == trimmed)
        .then_some(trimmed)
}

/// Returns `true` when this platform has a working local OS-native TTS pipeline for Cascade.
pub const fn is_cascade_supported() -> bool {
    cfg!(target_os = "macos")
}

/// Detects an appropriate fallback TTS language tag when no valid explicit OS voice ID is selected.
///
/// - Hiragana/Katakana always routes to `ja-JP` (never `zh-CN`), even when Kanji is also present.
/// - Hangul always routes to `ko-KR`.
/// - Han ideographs without Kana/Hangul respect the active session locale (`ja*` -> `ja-JP`,
///   `ko*` -> `ko-KR`, `zh-TW` -> `zh-TW`, `zh-HK`/`zh-MO` -> `zh-HK`, otherwise `zh-CN`).
/// - All other scripts return `None` so the OS system default voice is used directly.
pub fn detect_tts_fallback_language(text: &str, locale: Option<&str>) -> Option<&'static str> {
    let mut has_kana = false;
    let mut has_hangul = false;
    let mut has_han = false;
    for ch in text.chars() {
        match ch {
            '\u{3040}'..='\u{309F}'
            | '\u{30A0}'..='\u{30FF}'
            | '\u{31F0}'..='\u{31FF}'
            | '\u{FF65}'..='\u{FF9F}' => {
                has_kana = true;
            }
            '\u{AC00}'..='\u{D7AF}' | '\u{1100}'..='\u{11FF}' | '\u{3130}'..='\u{318F}' => {
                has_hangul = true;
            }
            '\u{4E00}'..='\u{9FFF}' | '\u{3400}'..='\u{4DBF}' => {
                has_han = true;
            }
            _ => {}
        }
    }
    if has_kana {
        return Some("ja-JP");
    }
    if has_hangul {
        return Some("ko-KR");
    }
    if has_han {
        let normalized_locale = locale
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(|v| v.to_ascii_lowercase().replace('_', "-"));
        if let Some(loc) = normalized_locale.as_deref() {
            let parts: Vec<&str> = loc.split('-').collect();
            match parts.first().copied() {
                Some("ja") => return Some("ja-JP"),
                Some("ko") => return Some("ko-KR"),
                Some("zh") => {
                    if parts.iter().any(|p| matches!(*p, "tw")) {
                        return Some("zh-TW");
                    }
                    if parts.iter().any(|p| matches!(*p, "hk" | "mo")) {
                        return Some("zh-HK");
                    }
                    return Some("zh-CN");
                }
                _ => {}
            }
        }
        return Some("zh-CN");
    }
    None
}

/// Resolves the effective OS TTS voice identifier or fallback language tag for synthesis.
///
/// Uses `resolve_tts_voice_id` against installed OS voices first; if unspecified or unavailable,
/// falls back to `detect_tts_fallback_language` (or `None` for the OS system default voice).
pub fn resolve_effective_tts_voice(
    requested_voice_id: Option<&str>,
    text: &str,
    locale: Option<&str>,
    available: &[SystemTtsVoice],
) -> Option<String> {
    if let Some(valid_id) = resolve_tts_voice_id(requested_voice_id, available) {
        return Some(valid_id.to_owned());
    }
    detect_tts_fallback_language(text, locale).map(str::to_owned)
}

/// Enumerates installed OS TTS voices sorted by language and name.
/// Non-macOS platforms gracefully return an empty list (System Default only).
pub fn list_system_tts_voices() -> Vec<SystemTtsVoice> {
    #[cfg(target_os = "macos")]
    {
        normalize_and_sort_tts_voices(macos_tts::list_avspeech_voices())
    }
    #[cfg(not(target_os = "macos"))]
    {
        Vec::new()
    }
}

/// Returns `true` when the active UI locale expects Simplified Chinese (`zh-CN` / `zh-Hans` / `zh-SG`).
/// Traditional Chinese locales (`zh-TW` / `zh-HK` / `zh-Hant`) and non-Chinese locales return `false`.
pub fn should_normalize_simplified_chinese(locale: Option<&str>) -> bool {
    let Some(raw) = locale.map(str::trim).filter(|value| !value.is_empty()) else {
        return false;
    };
    let normalized = raw.to_ascii_lowercase().replace('_', "-");
    let mut parts = normalized.split('-');
    if parts.next() != Some("zh") {
        return false;
    }
    let rest: Vec<&str> = parts.collect();
    if rest
        .iter()
        .any(|sub| matches!(*sub, "hant" | "tw" | "hk" | "mo"))
    {
        return false;
    }
    rest.iter().any(|sub| matches!(*sub, "hans" | "cn" | "sg"))
}

/// Normalizes ASR transcription text according to the active UI locale.
/// Applies full Foundation ICU Traditional-to-Simplified conversion on macOS for `zh-CN` /
/// `zh-Hans` locales and preserves Traditional characters for `zh-TW` / `zh-HK` and all other
/// locales. Non-macOS platforms return the transcript unmodified until native OS conversion lands.
pub fn normalize_asr_transcript_for_locale(text: &str, locale: Option<&str>) -> String {
    if text.is_empty() || !should_normalize_simplified_chinese(locale) {
        return text.to_owned();
    }
    #[cfg(target_os = "macos")]
    {
        macos_tts::traditional_to_simplified_icu(text).unwrap_or_else(|| text.to_owned())
    }
    #[cfg(not(target_os = "macos"))]
    {
        text.to_owned()
    }
}

/// Platform OS-native TTS backend (macOS `AVSpeechSynthesizer` PCM; cleanly gated on other OSes).
#[derive(Default)]
pub struct SystemCascadeTts {
    pub voice_id: Option<String>,
    pub locale: Option<String>,
}

impl CascadeTts for SystemCascadeTts {
    fn synthesize(
        &self,
        text: String,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<SynthesizedClause, String>> + Send + '_>> {
        let requested_voice_id = self.voice_id.clone();
        let locale = self.locale.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(SynthesizedClause {
                    pcm: Vec::new(),
                    sample_rate: CASCADE_OUTPUT_HZ,
                    word_boundaries: Vec::new(),
                });
            }
            #[cfg(target_os = "macos")]
            {
                let handle = tokio::task::spawn_blocking(move || {
                    let available = list_system_tts_voices();
                    let effective_voice = resolve_effective_tts_voice(
                        requested_voice_id.as_deref(),
                        &text,
                        locale.as_deref(),
                        &available,
                    );
                    macos_tts::synthesize_avspeech_blocking(
                        &text,
                        effective_voice.as_deref(),
                        CASCADE_OUTPUT_HZ,
                    )
                });
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => Ok(SynthesizedClause {
                        pcm: Vec::new(),
                        sample_rate: CASCADE_OUTPUT_HZ,
                        word_boundaries: Vec::new(),
                    }),
                    res = handle => res.map_err(|err| format!("TTS worker panicked: {err}"))?,
                }
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = (text, requested_voice_id, locale);
                Err("Local system TTS is currently supported on macOS only".to_owned())
            }
        })
    }
}

/// Resolves Silero VAD v5 (with graceful fallback to energy VAD if Silero assets are absent).
/// Used exclusively on the Cascade path; existing 4 realtime protocols keep their RMS VAD.
pub fn build_cascade_vad(
    assets: Option<&VoiceAssetManager>,
) -> Result<(EndpointTracker<Box<dyn VadDetector>>, ActiveVadInfo), String> {
    let config = cascade_vad_config();
    let resolved = resolve_vad_detector(
        &config,
        Some(DEFAULT_SILERO_SPEECH_THRESHOLD),
        VadSelectionPolicy::AutoPreferSilero,
        assets,
    )
    .map_err(|err| err.to_string())?;
    let tracker = EndpointTracker::new(config, resolved.detector).map_err(|err| err.to_string())?;
    Ok((tracker, resolved.info))
}

struct AsrJob {
    pcm: Vec<i16>,
    start_ms: u64,
    endpoint_at: Instant,
}

/// Runs the local Cascade VAD -> ordered FIFO ASR loop over AEC microphone frames from
/// `desktop-shell`.
///
/// - Anchors `UserUtterance.start_ms` to `call_epoch` (matching Host `epoch_started`) using
///   VAD's actual speech onset offset.
/// - Preserves forced-split segments (`EndpointReason::MaxUtteranceDuration`) in strict FIFO
///   order without cancelling the prior 30 s segment when continuous speech keeps going.
#[expect(
    clippy::too_many_arguments,
    reason = "VAD/ASR worker wires explicit channels, shared state, epoch clock, and cancellation"
)]
pub async fn run_vad_asr_loop(
    mut mic_rx: mpsc::Receiver<CascadeMicFrame>,
    mut tracker: EndpointTracker<Box<dyn VadDetector>>,
    asr: Arc<dyn CascadeAsr>,
    shared: Arc<CascadeSharedState>,
    barge_in_tx: mpsc::Sender<u64>,
    control_tx: mpsc::Sender<CascadeControl>,
    call_epoch: Instant,
    locale: Option<String>,
    stop: CancellationToken,
) -> Result<(), String> {
    let (asr_tx, mut asr_rx) = mpsc::channel::<AsrJob>(16);
    let asr_stop = stop.clone();
    let asr_shared = Arc::clone(&shared);
    let asr_control_tx = control_tx.clone();
    let asr_locale = locale;
    let asr_worker = tokio::spawn(async move {
        while let Some(job) = tokio::select! {
            biased;
            _ = asr_stop.cancelled() => None,
            job = asr_rx.recv() => job,
        } {
            match asr.transcribe_pcm16(job.pcm, asr_stop.clone()).await {
                Ok(text) => {
                    if asr_stop.is_cancelled() {
                        break;
                    }
                    let normalized =
                        normalize_asr_transcript_for_locale(&text, asr_locale.as_deref());
                    let trimmed = normalized.trim().to_owned();
                    if trimmed.is_empty() {
                        continue;
                    }
                    asr_shared.on_utterance_sent(job.endpoint_at);
                    if asr_control_tx
                        .send(CascadeControl::UserUtterance {
                            text: trimmed,
                            start_ms: job.start_ms,
                        })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Err(err) => {
                    if !asr_stop.is_cancelled() {
                        eprintln!("Cascade local ASR failed: {err}");
                    }
                }
            }
        }
    });

    let mut pre_roll: VecDeque<i16> = VecDeque::with_capacity(PRE_ROLL_SAMPLES + FRAME_SAMPLES);
    let mut utterance_pcm: Vec<i16> = Vec::new();
    let mut in_speech = false;
    let mut utterance_start_ms: u64 = 0;
    let mut forced_split_end_ms: Option<u64> = None;
    let mut first_frame_anchor: Option<(u64, u64)> = None;

    loop {
        let frame = tokio::select! {
            biased;
            _ = stop.cancelled() => break,
            frame = mic_rx.recv() => match frame {
                Some(frame) => frame,
                None => break,
            },
        };

        let (anchor_call_ms, anchor_audio_ms) = *first_frame_anchor
            .get_or_insert_with(|| (call_epoch.elapsed().as_millis() as u64, frame.offset_ms));
        let frame_call_ms =
            anchor_call_ms.saturating_add(frame.offset_ms.saturating_sub(anchor_audio_ms));

        if frame.muted {
            if in_speech {
                in_speech = false;
                utterance_pcm.clear();
            }
            forced_split_end_ms = None;
            pre_roll.clear();
            tracker.reset();
            continue;
        }

        if frame.playing {
            // Once Baka begins speaking, any prior 30 s forced-split window is over.
            forced_split_end_ms = None;
        }

        if !in_speech {
            for &s in &frame.samples {
                if pre_roll.len() >= PRE_ROLL_SAMPLES {
                    pre_roll.pop_front();
                }
                pre_roll.push_back(s);
            }
        } else {
            utterance_pcm.extend_from_slice(&frame.samples);
        }

        let events = tracker.push_samples(&frame.samples);
        for ev in events {
            match ev {
                EndpointEvent::SpeechStarted {
                    start_ms: vad_onset_ms,
                } => {
                    in_speech = true;
                    let onset_lag_ms = tracker.processed_duration_ms().saturating_sub(vad_onset_ms);
                    utterance_start_ms = frame_call_ms.saturating_sub(onset_lag_ms);
                    utterance_pcm.clear();
                    utterance_pcm.extend(pre_roll.iter().copied());
                    pre_roll.clear();

                    // Only classify as a forced continuation when speech resumed immediately at
                    // the MaxUtteranceDuration cut boundary (not after trailing silence).
                    let is_forced_cont = forced_split_end_ms.take().is_some_and(|cut_end_ms| {
                        vad_onset_ms <= cut_end_ms.saturating_add(u64::from(CASCADE_VAD_FRAME_MS))
                    });
                    if !is_forced_cont && (frame.playing || shared.is_baka_active()) {
                        let floor = shared.on_cancel_speech_sent();
                        let _ = barge_in_tx.try_send(floor);
                        if control_tx.send(CascadeControl::CancelSpeech).await.is_err() {
                            drop(asr_tx);
                            let _ = asr_worker.await;
                            return Ok(());
                        }
                    }
                }
                EndpointEvent::EndpointReached { range_ms, reason } => {
                    in_speech = false;
                    forced_split_end_ms =
                        (reason == EndpointReason::MaxUtteranceDuration).then_some(range_ms.end_ms);
                    let pcm = std::mem::take(&mut utterance_pcm);
                    let start_ms = utterance_start_ms;
                    let endpoint_at = Instant::now();
                    if pcm.is_empty() {
                        continue;
                    }
                    let job = AsrJob {
                        pcm,
                        start_ms,
                        endpoint_at,
                    };
                    let sent = tokio::select! {
                        biased;
                        _ = stop.cancelled() => false,
                        res = asr_tx.send(job) => res.is_ok(),
                    };
                    if !sent {
                        break;
                    }
                }
            }
        }
        if let Some(cut_end_ms) = forced_split_end_ms
            && tracker.processed_duration_ms()
                > cut_end_ms.saturating_add(u64::from(CASCADE_VAD_FRAME_MS) * 2)
        {
            forced_split_end_ms = None;
        }
    }

    drop(asr_tx);
    let _ = asr_worker.await;
    Ok(())
}

/// Runs the ordered serial local TTS worker.
///
/// Strictly enforces all three `PlaybackQueue` invariants:
/// 1. Actively discards stale turn clauses via `CascadeSharedState` FIFO stop-ack barrier.
/// 2. Applies cancellable playout backpressure (`PlayoutBackpressure`) so long replies never
///    overflow the 30 s speaker ring.
/// 3. Pushes every PCM chunk of a clause strictly in order BEFORE sending `AwaitPlayout`, and
///    only registers `clause_meta` once PCM is actually submitted toward `PlaybackQueue`.
pub async fn run_tts_loop(
    tts: Arc<dyn CascadeTts>,
    shared: Arc<CascadeSharedState>,
    event_tx: mpsc::Sender<Event>,
    control_tx: mpsc::Sender<CascadeControl>,
    stop: CancellationToken,
) -> Result<(), String> {
    let backpressure = shared.backpressure();
    while let Some((job, turn_cancel)) = shared.next_clause(&stop).await {
        let synthesized = match tts.synthesize(job.text.clone(), turn_cancel.clone()).await {
            Ok(s) => s,
            Err(err) => return Err(err),
        };

        if turn_cancel.is_cancelled() || !shared.is_turn_still_active(&job.output) {
            if !stop.is_cancelled() {
                shared.push_unplayed_receipt(job.output, Some(job.id));
            }
            continue;
        }

        if synthesized.pcm.is_empty() {
            // Punctuation-only or silent clause: emit immediate synthetic Complete receipt.
            let _ = control_tx
                .send(CascadeControl::SyntheticPlayout(Playout {
                    output: job.output,
                    transcript_id: Some(job.id),
                    from_ms: 0,
                    through_ms: 0,
                    state: Playback::Complete,
                    aligned_prefix: None,
                }))
                .await;
            continue;
        }

        let rate = synthesized.sample_rate.max(1);
        let total_audio_ms = (synthesized.pcm.len() as u64) * 1000 / u64::from(rate);
        let mut pending_meta = Some(SynthesizedClauseMeta {
            text: job.text,
            total_audio_ms,
            word_boundaries: synthesized.word_boundaries,
        });

        let mut registered_meta = false;
        let mut sent_any = false;
        let mut aborted = false;
        for chunk in synthesized.pcm.chunks(TTS_CHUNK_SAMPLES) {
            let chunk_ms = ((chunk.len() as u64) * 1000).div_ceil(u64::from(rate));
            if !backpressure.reserve(chunk_ms, &turn_cancel, &stop).await {
                aborted = true;
                break;
            }
            if turn_cancel.is_cancelled() || !shared.is_turn_still_active(&job.output) {
                backpressure.release(chunk_ms);
                aborted = true;
                break;
            }
            let mut bytes = Vec::with_capacity(chunk.len() * 2);
            for &sample in chunk {
                bytes.extend_from_slice(&sample.to_le_bytes());
            }
            if !registered_meta {
                if let Some(latency_ms) = shared.record_first_audio_if_new_turn(&job.output) {
                    eprintln!("Cascade first-audio latency: {latency_ms} ms");
                }
                if let Some(meta) = pending_meta.take() {
                    shared.register_clause_meta(job.output.clone(), meta);
                }
                registered_meta = true;
            }
            let sent = tokio::select! {
                biased;
                _ = turn_cancel.cancelled() => {
                    backpressure.release(chunk_ms);
                    aborted = true;
                    break;
                }
                _ = stop.cancelled() => {
                    backpressure.release(chunk_ms);
                    return Ok(());
                }
                res = event_tx.send(Event::BakaAudio {
                    bytes,
                    output: job.output.clone(),
                }) => res,
            };
            if sent.is_err() {
                backpressure.release(chunk_ms);
                return Ok(());
            }
            sent_any = true;
        }

        if !sent_any {
            if registered_meta {
                shared.remove_clause_meta(&job.output);
            }
            if !stop.is_cancelled() {
                shared.push_unplayed_receipt(job.output, Some(job.id));
            }
            continue;
        }
        if aborted {
            // At least one PCM chunk was delivered to desktop-shell; desktop-shell will either
            // emit Interrupted from PlaybackQueue or emit an unplayed receipt if dropped stale.
            continue;
        }

        // Only emit AwaitPlayout AFTER the final PCM chunk of this clause has been pushed.
        if event_tx
            .send(Event::ActivityHint(ActivityHint::AwaitPlayout {
                id: job.id,
                output: job.output,
            }))
            .await
            .is_err()
        {
            return Ok(());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_settings_native::dictation::vad::VadDecision;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn aligned_prefix_uses_completed_word_boundaries_and_falls_back_to_through_ms_proportion() {
        // Completed-word boundaries: "Hello" done at 350 ms, "Hello world" at 700 ms, etc.
        let with_bounds = SynthesizedClauseMeta {
            text: "Hello world from cascade".into(),
            total_audio_ms: 1_200,
            word_boundaries: vec![
                WordBoundary {
                    byte_end: 5,
                    audio_ms: 350,
                },
                WordBoundary {
                    byte_end: 11,
                    audio_ms: 700,
                },
                WordBoundary {
                    byte_end: 16,
                    audio_ms: 950,
                },
                WordBoundary {
                    byte_end: 24,
                    audio_ms: 1_200,
                },
            ],
        };
        assert_eq!(compute_aligned_prefix(&with_bounds, 0), "");
        // 1 ms of playback must never commit an unspoken word.
        assert_eq!(compute_aligned_prefix(&with_bounds, 1), "");
        assert_eq!(compute_aligned_prefix(&with_bounds, 500), "Hello");
        assert_eq!(compute_aligned_prefix(&with_bounds, 750), "Hello world");
        assert_eq!(
            compute_aligned_prefix(&with_bounds, 1_200),
            "Hello world from cascade"
        );

        // Fallback when OS TTS did not emit word boundaries.
        let fallback_cn = SynthesizedClauseMeta {
            text: "第一句测试文本内容".into(),
            total_audio_ms: 900,
            word_boundaries: Vec::new(),
        };
        assert_eq!(compute_aligned_prefix(&fallback_cn, 0), "");
        assert_eq!(compute_aligned_prefix(&fallback_cn, 450), "第一句测");
        assert_eq!(
            compute_aligned_prefix(&fallback_cn, 900),
            "第一句测试文本内容"
        );
    }

    fn clause(tag: &str, text: &str) -> ClauseJob {
        ClauseJob {
            id: format!("b:{tag}"),
            output: Output::Stream(tag.to_owned()),
            text: text.to_owned(),
        }
    }

    #[test]
    fn fifo_stop_ack_barrier_recovers_after_esc_text_and_empty_noise_vad() {
        let shared = CascadeSharedState::new(CancellationToken::new());

        // Turn 1 active.
        assert!(shared.enqueue_clause(clause("1:0", "t1")));
        // Voice barge-in or Esc sends CancelSpeech -> pending_stop_acks = 1.
        let floor = shared.on_cancel_speech_sent();
        assert_eq!(floor, 1);
        assert_eq!(shared.pending_stop_acks(), 1);
        assert!(!shared.is_baka_active());

        // Late Turn 1 clause and Turn 2 thinking-race clause arriving BEFORE StopAudio are dropped
        // and advance the suppressed floor.
        assert!(!shared.enqueue_clause(clause("1:1", "t1 late")));
        assert!(!shared.enqueue_clause(clause("2:0", "t2 race")));

        // Host emits StopAudio ack -> barrier drops back to 0 even if ASR returned empty (cough/noise)
        // or the user typed a RealtimeCommand::Text follow-up without any voice ASR utterance!
        shared.on_stop_audio();
        assert_eq!(shared.pending_stop_acks(), 0);

        // Late Turn 2 clause is still dropped (2 <= suppressed floor).
        assert!(!shared.enqueue_clause(clause("2:1", "t2 late")));
        // Next turn (Turn 3 from typed text, tool continuation, or speech) plays normally!
        assert!(shared.enqueue_clause(clause("3:0", "t3 ok")));
    }

    #[tokio::test]
    async fn speak_clause_and_stop_audio_back_to_back_before_tts_polls_never_plays_cancelled_turn()
    {
        let stop = CancellationToken::new();
        let shared = Arc::new(CascadeSharedState::new(stop.clone()));
        let (event_tx, mut event_rx) = mpsc::channel(16);
        let (control_tx, _control_rx) = mpsc::channel(8);

        // Simulate receive getting SpeakClause("1:0") and StopAudio back-to-back BEFORE
        // run_tts_loop has even started polling!
        assert!(shared.enqueue_clause(clause("1:0", "cancelled before poll")));
        let floor = shared.on_stop_audio();
        assert_eq!(floor, 1);

        // Also enqueue a subsequent valid Turn 2 clause and close the queue.
        assert!(shared.enqueue_clause(clause("2:0", "valid next turn")));
        shared.close_clause_queue();

        run_tts_loop(
            Arc::new(MockTts {
                samples_per_clause: 960,
            }),
            Arc::clone(&shared),
            event_tx,
            control_tx,
            stop,
        )
        .await
        .unwrap();

        let mut outputs = Vec::new();
        while let Ok(ev) = event_rx.try_recv() {
            if let Event::BakaAudio { output, .. } = ev {
                outputs.push(output);
            }
        }
        assert_eq!(outputs, vec![Output::Stream("2:0".into())]);
    }

    struct MockTts {
        samples_per_clause: usize,
    }

    impl CascadeTts for MockTts {
        fn synthesize(
            &self,
            _text: String,
            _cancel: CancellationToken,
        ) -> Pin<Box<dyn Future<Output = Result<SynthesizedClause, String>> + Send + '_>> {
            let n = self.samples_per_clause;
            Box::pin(async move {
                Ok(SynthesizedClause {
                    pcm: vec![1200i16; n],
                    sample_rate: CASCADE_OUTPUT_HZ,
                    word_boundaries: Vec::new(),
                })
            })
        }
    }

    #[tokio::test]
    async fn tts_worker_pushes_full_clause_pcm_in_order_before_await_playout_and_drops_stale() {
        let stop = CancellationToken::new();
        let shared = Arc::new(CascadeSharedState::new(stop.clone()));
        let (event_tx, mut event_rx) = mpsc::channel(32);
        let (control_tx, _control_rx) = mpsc::channel(8);

        let worker = tokio::spawn(run_tts_loop(
            Arc::new(MockTts {
                samples_per_clause: 2_400, // 100 ms @ 24 kHz => 3 chunks
            }),
            Arc::clone(&shared),
            event_tx,
            control_tx,
            stop.clone(),
        ));

        shared.on_utterance_sent(Instant::now());
        assert!(shared.enqueue_clause(clause("1:0", "First clause.")));
        assert!(shared.enqueue_clause(clause("1:1", "Second clause.")));

        let mut received = Vec::new();
        for _ in 0..8 {
            received.push(event_rx.recv().await.unwrap());
        }
        for ev in &received[0..3] {
            assert!(
                matches!(ev, Event::BakaAudio { output, .. } if *output == Output::Stream("1:0".into()))
            );
        }
        assert_eq!(
            received[3],
            Event::ActivityHint(ActivityHint::AwaitPlayout {
                id: "b:1:0".into(),
                output: Output::Stream("1:0".into()),
            })
        );
        for ev in &received[4..7] {
            assert!(
                matches!(ev, Event::BakaAudio { output, .. } if *output == Output::Stream("1:1".into()))
            );
        }
        assert_eq!(
            received[7],
            Event::ActivityHint(ActivityHint::AwaitPlayout {
                id: "b:1:1".into(),
                output: Output::Stream("1:1".into()),
            })
        );

        // Barge-in invalidates turn 1 and clears active flag without leaking stale active state.
        shared.on_cancel_speech_sent();
        assert!(!shared.is_baka_active());
        assert!(!shared.enqueue_clause(clause("1:2", "Stale clause.")));
        shared.close_clause_queue();
        worker.await.unwrap().unwrap();
        assert!(event_rx.try_recv().is_err());
        assert_eq!(shared.measured_latencies_ms().len(), 1);
    }

    #[tokio::test]
    async fn backpressure_caps_inflight_pcm_below_30s_ring_and_stop_audio_flushes_over_32_clauses()
    {
        let stop = CancellationToken::new();
        // Use a tight 200 ms budget to deterministically verify backpressure blocking, release,
        // non-blocking >32-clause queueing, and instant StopAudio flushing.
        let backpressure = Arc::new(PlayoutBackpressure::new(200));
        let shared = Arc::new(CascadeSharedState::with_backpressure(
            stop.clone(),
            Arc::clone(&backpressure),
        ));
        let (event_tx, mut event_rx) = mpsc::channel(64);
        let (control_tx, _control_rx) = mpsc::channel(8);

        // Each clause is 400 ms (9600 samples @ 24 kHz = 10 x 40 ms chunks).
        let worker = tokio::spawn(run_tts_loop(
            Arc::new(MockTts {
                samples_per_clause: 9_600,
            }),
            Arc::clone(&shared),
            event_tx,
            control_tx,
            stop.clone(),
        ));

        assert!(shared.enqueue_clause(clause("1:0", "Long clause exceeding budget.")));

        // First 5 chunks (200 ms) arrive immediately; 6th chunk must block on backpressure!
        for _ in 0..5 {
            let ev = event_rx.recv().await.unwrap();
            assert!(matches!(ev, Event::BakaAudio { .. }));
        }
        assert_eq!(backpressure.queued_ms(), 200);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(40), event_rx.recv())
                .await
                .is_err(),
            "TTS push must pause once in-flight PCM reaches backpressure cap"
        );

        // While run_tts_loop is parked inside reserve(), enqueue 40 more clauses (>32) without
        // blocking the receive loop, then deliver StopAudio immediately!
        for idx in 1..=40 {
            assert!(
                shared.enqueue_clause(clause(&format!("1:{idx}"), "Queued under backpressure."))
            );
        }
        assert_eq!(shared.clause_meta_len(), 1);
        let start = Instant::now();
        shared.on_stop_audio();
        assert!(
            start.elapsed() < std::time::Duration::from_millis(50),
            "StopAudio must flush queued clauses immediately without HOL blocking"
        );
        assert_eq!(backpressure.queued_ms(), 0);
        assert!(!shared.is_baka_active());

        // Turn 2 plays immediately after StopAudio without any leaked Turn 1 clauses.
        assert!(shared.enqueue_clause(clause("2:0", "Fresh turn after flush.")));
        for _ in 0..5 {
            let ev = event_rx.recv().await.unwrap();
            assert!(
                matches!(ev, Event::BakaAudio { output, .. } if output == Output::Stream("2:0".into()))
            );
        }
        backpressure.release(200);
        for _ in 0..5 {
            let ev = event_rx.recv().await.unwrap();
            assert!(
                matches!(ev, Event::BakaAudio { output, .. } if output == Output::Stream("2:0".into()))
            );
        }
        assert_eq!(
            event_rx.recv().await.unwrap(),
            Event::ActivityHint(ActivityHint::AwaitPlayout {
                id: "b:2:0".into(),
                output: Output::Stream("2:0".into()),
            })
        );

        shared.close_clause_queue();
        worker.await.unwrap().unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn backpressure_reserve_never_loses_concurrent_release_or_reset_wakeups() {
        let bp = Arc::new(PlayoutBackpressure::new(80));
        let stop = CancellationToken::new();
        let cancel = stop.child_token();

        for iter in 0..200 {
            bp.reset();
            assert!(bp.reserve(80, &cancel, &stop).await);
            let bp_rel = Arc::clone(&bp);
            let releaser = tokio::spawn(async move {
                if iter % 2 == 0 {
                    bp_rel.release(80);
                } else {
                    bp_rel.reset();
                }
            });
            let ok = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                bp.reserve(40, &cancel, &stop),
            )
            .await
            .expect("reserve must never miss a concurrent release()/reset() notify_waiters()");
            assert!(ok);
            releaser.await.unwrap();
        }
    }

    struct AmplitudeVad;

    impl VadDetector for AmplitudeVad {
        fn frame_samples(&self) -> usize {
            512
        }
        fn detect(&mut self, samples: &[i16]) -> VadDecision {
            let peak = samples.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);
            let active = peak >= 500;
            VadDecision {
                is_speech: active,
                confidence: if active { 0.95 } else { 0.05 },
                rms_energy: if active { 0.2 } else { 0.001 },
            }
        }
        fn reset(&mut self) {}
    }

    struct SequentialMockAsr {
        counter: AtomicUsize,
    }

    impl CascadeAsr for SequentialMockAsr {
        fn transcribe_pcm16(
            &self,
            samples: Vec<i16>,
            cancel: CancellationToken,
        ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + '_>> {
            let idx = self.counter.fetch_add(1, Ordering::SeqCst) + 1;
            Box::pin(async move {
                assert!(!samples.is_empty());
                assert!(!cancel.is_cancelled());
                tokio::time::sleep(std::time::Duration::from_millis(15)).await;
                Ok(format!("segment-{idx}"))
            })
        }
    }

    #[tokio::test]
    async fn vad_asr_pipeline_emits_cancel_speech_on_barge_in_and_preserves_capture_start_ms() {
        let stop = CancellationToken::new();
        let shared = Arc::new(CascadeSharedState::new(stop.clone()));
        shared.set_thinking(true);

        let detector: Box<dyn VadDetector> = Box::new(AmplitudeVad);
        let tracker = EndpointTracker::new(cascade_vad_config(), detector).unwrap();

        let (mic_tx, mic_rx) = mpsc::channel(64);
        let (barge_in_tx, mut barge_in_rx) = mpsc::channel(8);
        let (control_tx, mut control_rx) = mpsc::channel(16);

        let task = tokio::spawn(run_vad_asr_loop(
            mic_rx,
            tracker,
            Arc::new(SequentialMockAsr {
                counter: AtomicUsize::new(0),
            }),
            Arc::clone(&shared),
            barge_in_tx,
            control_tx,
            Instant::now(),
            None,
            stop.clone(),
        ));

        // 500 ms of silence (25 frames @ 20 ms)
        let mut offset_ms = 0u64;
        for _ in 0..25 {
            offset_ms += 20;
            mic_tx
                .send(CascadeMicFrame {
                    offset_ms,
                    samples: [0; FRAME_SAMPLES],
                    muted: false,
                    playing: false,
                })
                .await
                .unwrap();
        }

        // Start speaking around 500 ms while Baka is thinking -> triggers barge-in + CancelSpeech.
        for _ in 0..10 {
            offset_ms += 20;
            mic_tx
                .send(CascadeMicFrame {
                    offset_ms,
                    samples: [1000; FRAME_SAMPLES],
                    muted: false,
                    playing: true,
                })
                .await
                .unwrap();
        }

        assert!(barge_in_rx.recv().await.is_some());
        assert!(matches!(
            control_rx.recv().await,
            Some(CascadeControl::CancelSpeech)
        ));

        // Stop speaking for 700 ms (35 frames @ 20 ms > 600 ms hangover) -> Endpoint -> ASR -> UserUtterance.
        for _ in 0..35 {
            offset_ms += 20;
            mic_tx
                .send(CascadeMicFrame {
                    offset_ms,
                    samples: [0; FRAME_SAMPLES],
                    muted: false,
                    playing: false,
                })
                .await
                .unwrap();
        }

        match control_rx.recv().await.unwrap() {
            CascadeControl::UserUtterance { text, start_ms } => {
                assert_eq!(text, "segment-1");
                assert!(
                    (460..=580).contains(&start_ms),
                    "expected capture start_ms near 500 ms, got {start_ms}"
                );
            }
            other => panic!("expected UserUtterance, got {other:?}"),
        }

        drop(mic_tx);
        task.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn forced_max_utterance_split_preserves_both_segments_in_order_without_cancelling_asr() {
        let stop = CancellationToken::new();
        let shared = Arc::new(CascadeSharedState::new(stop.clone()));

        // Use a short 400 ms max_utterance_ms to deterministically exercise MaxUtteranceDuration split.
        let mut cfg = cascade_vad_config();
        cfg.max_utterance_ms = 400;
        let detector: Box<dyn VadDetector> = Box::new(AmplitudeVad);
        let tracker = EndpointTracker::new(cfg, detector).unwrap();

        let (mic_tx, mic_rx) = mpsc::channel(128);
        let (barge_in_tx, mut barge_in_rx) = mpsc::channel(8);
        let (control_tx, mut control_rx) = mpsc::channel(16);

        let task = tokio::spawn(run_vad_asr_loop(
            mic_rx,
            tracker,
            Arc::new(SequentialMockAsr {
                counter: AtomicUsize::new(0),
            }),
            Arc::clone(&shared),
            barge_in_tx,
            control_tx,
            Instant::now(),
            None,
            stop.clone(),
        ));

        // 700 ms continuous speech (35 frames @ 20 ms) crosses 400 ms max_utterance_ms -> forced split
        // immediately followed by SpeechStarted for segment 2, then 700 ms silence closes segment 2.
        let mut offset_ms = 0u64;
        for _ in 0..35 {
            offset_ms += 20;
            mic_tx
                .send(CascadeMicFrame {
                    offset_ms,
                    samples: [1000; FRAME_SAMPLES],
                    muted: false,
                    playing: false,
                })
                .await
                .unwrap();
        }
        for _ in 0..35 {
            offset_ms += 20;
            mic_tx
                .send(CascadeMicFrame {
                    offset_ms,
                    samples: [0; FRAME_SAMPLES],
                    muted: false,
                    playing: false,
                })
                .await
                .unwrap();
        }

        let first = control_rx.recv().await.unwrap();
        let second = control_rx.recv().await.unwrap();
        match (first, second) {
            (
                CascadeControl::UserUtterance { text: t1, .. },
                CascadeControl::UserUtterance { text: t2, .. },
            ) => {
                assert_eq!(t1, "segment-1");
                assert_eq!(t2, "segment-2");
            }
            other => panic!("expected two ordered UserUtterance segments, got {other:?}"),
        }
        assert!(
            barge_in_rx.try_recv().is_err(),
            "forced split continuation must not fire spurious barge-in"
        );

        drop(mic_tx);
        task.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn trailing_silence_at_max_utterance_cap_does_not_suppress_next_voice_barge_in() {
        let stop = CancellationToken::new();
        let shared = Arc::new(CascadeSharedState::new(stop.clone()));

        // Speech stops at 320 ms while silence_hangover_ms is 600 ms and max_utterance_ms is 400 ms,
        // so MaxUtteranceDuration fires DURING trailing silence (mirroring 29.8s -> 30.0s cap).
        let mut cfg = cascade_vad_config();
        cfg.max_utterance_ms = 400;
        let detector: Box<dyn VadDetector> = Box::new(AmplitudeVad);
        let tracker = EndpointTracker::new(cfg, detector).unwrap();

        let (mic_tx, mic_rx) = mpsc::channel(256);
        let (barge_in_tx, mut barge_in_rx) = mpsc::channel(8);
        let (control_tx, mut control_rx) = mpsc::channel(16);

        let task = tokio::spawn(run_vad_asr_loop(
            mic_rx,
            tracker,
            Arc::new(SequentialMockAsr {
                counter: AtomicUsize::new(0),
            }),
            Arc::clone(&shared),
            barge_in_tx,
            control_tx,
            Instant::now(),
            None,
            stop.clone(),
        ));

        // 320 ms speech (16 frames @ 20 ms), then 300 ms silence (15 frames -> hits 400 ms cap during trailing silence).
        let mut offset_ms = 0u64;
        for _ in 0..16 {
            offset_ms += 20;
            mic_tx
                .send(CascadeMicFrame {
                    offset_ms,
                    samples: [1000; FRAME_SAMPLES],
                    muted: false,
                    playing: false,
                })
                .await
                .unwrap();
        }
        for _ in 0..15 {
            offset_ms += 20;
            mic_tx
                .send(CascadeMicFrame {
                    offset_ms,
                    samples: [0; FRAME_SAMPLES],
                    muted: false,
                    playing: false,
                })
                .await
                .unwrap();
        }

        // First segment finishes via MaxUtteranceDuration during trailing silence.
        assert!(matches!(
            control_rx.recv().await,
            Some(CascadeControl::UserUtterance { ref text, .. }) if text == "segment-1"
        ));

        // Baka starts speaking while user stays quiet, then user speaks to barge in!
        shared.set_thinking(true);
        for _ in 0..5 {
            offset_ms += 20;
            mic_tx
                .send(CascadeMicFrame {
                    offset_ms,
                    samples: [0; FRAME_SAMPLES],
                    muted: false,
                    playing: true,
                })
                .await
                .unwrap();
        }
        for _ in 0..10 {
            offset_ms += 20;
            mic_tx
                .send(CascadeMicFrame {
                    offset_ms,
                    samples: [1000; FRAME_SAMPLES],
                    muted: false,
                    playing: true,
                })
                .await
                .unwrap();
        }

        assert!(
            barge_in_rx.recv().await.is_some(),
            "next real speech after trailing-silence 30 s cap must trigger local barge-in"
        );
        assert!(
            matches!(control_rx.recv().await, Some(CascadeControl::CancelSpeech)),
            "next real speech after trailing-silence 30 s cap must emit CancelSpeech"
        );

        drop(mic_tx);
        task.await.unwrap().unwrap();
    }

    struct BlockingFirstTurnTts {
        entered: Arc<Notify>,
    }

    impl CascadeTts for BlockingFirstTurnTts {
        fn synthesize(
            &self,
            text: String,
            cancel: CancellationToken,
        ) -> Pin<Box<dyn Future<Output = Result<SynthesizedClause, String>> + Send + '_>> {
            Box::pin(async move {
                if text == "mid-synth" {
                    self.entered.notify_one();
                    cancel.cancelled().await;
                    return Ok(SynthesizedClause {
                        pcm: Vec::new(),
                        sample_rate: 24_000,
                        word_boundaries: Vec::new(),
                    });
                }
                Ok(SynthesizedClause {
                    pcm: vec![1200; 480],
                    sample_rate: 24_000,
                    word_boundaries: Vec::new(),
                })
            })
        }
    }

    #[tokio::test]
    async fn cancelled_queued_and_mid_synthesis_clauses_emit_deterministic_unplayed_receipts_without_duplicates_or_cross_turn_leak()
     {
        let stop = CancellationToken::new();
        let shared = Arc::new(CascadeSharedState::new(stop.clone()));
        let entered = Arc::new(Notify::new());
        let tts: Arc<dyn CascadeTts> = Arc::new(BlockingFirstTurnTts {
            entered: Arc::clone(&entered),
        });
        let (event_tx, mut event_rx) = mpsc::channel(16);
        let (control_tx, _control_rx) = mpsc::channel(16);

        let tts_task = tokio::spawn(run_tts_loop(
            tts,
            Arc::clone(&shared),
            event_tx,
            control_tx,
            stop.clone(),
        ));

        // 1:0 starts synthesizing; 1:1 stays queued in clause_queue.
        assert!(shared.enqueue_clause(clause("1:0", "mid-synth")));
        assert!(shared.enqueue_clause(clause("1:1", "still-queued")));
        entered.notified().await;

        // Voice barge-in cancels 1:0 mid-synthesis and drains 1:1 from clause_queue.
        let floor = shared.on_cancel_speech_sent();
        assert_eq!(floor, 1);

        // In-flight 1:2 arriving while pending_stop_acks > 0 is dropped in enqueue_clause.
        assert!(!shared.enqueue_clause(clause("1:2", "dropped-at-barrier")));

        // Host StopAudio clears the barrier.
        let _ = shared.on_stop_audio();

        // Turn 2 arrives and plays normally without cross-turn pollution.
        assert!(shared.enqueue_clause(clause("2:0", "turn-two-normal")));

        // Collect all 3 deterministic unplayed receipts for Turn 1.
        let mut unplayed = Vec::new();
        for _ in 0..3 {
            let report = tokio::time::timeout(
                std::time::Duration::from_secs(1),
                shared.next_unplayed_receipt(&stop),
            )
            .await
            .expect("expected deterministic unplayed receipt")
            .expect("unplayed stream stayed open");
            assert_eq!(report.state, Playback::Interrupted);
            assert_eq!(report.from_ms, 0);
            assert_eq!(report.through_ms, 0);
            assert_eq!(report.aligned_prefix.as_deref(), Some(""));
            unplayed.push(report.output);
        }
        unplayed.sort();
        assert_eq!(
            unplayed,
            vec![
                Output::Stream("1:0".into()),
                Output::Stream("1:1".into()),
                Output::Stream("1:2".into()),
            ]
        );

        // Duplicate push for already-reported 1:0 is ignored.
        shared.push_unplayed_receipt(Output::Stream("1:0".into()), Some("b:1:0".into()));
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(50),
                shared.next_unplayed_receipt(&stop)
            )
            .await
            .is_err(),
            "must not emit duplicate unplayed receipt or emit one for active Turn 2"
        );

        // Event channel receives ONLY Turn 2's BakaAudio and AwaitPlayout.
        let ev1 = tokio::time::timeout(std::time::Duration::from_secs(1), event_rx.recv())
            .await
            .unwrap()
            .unwrap();
        let ev2 = tokio::time::timeout(std::time::Duration::from_secs(1), event_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            ev1,
            Event::BakaAudio { output: Output::Stream(ref tag), .. } if tag == "2:0"
        ));
        assert!(matches!(
            ev2,
            Event::ActivityHint(ActivityHint::AwaitPlayout { output: Output::Stream(ref tag), .. })
                if tag == "2:0"
        ));

        shared.close_clause_queue();
        stop.cancel();
        tts_task.await.unwrap().unwrap();
    }

    #[test]
    fn tts_voice_normalization_sorts_by_language_and_name_and_deduplicates() {
        let sorted = normalize_and_sort_tts_voices(vec![
            SystemTtsVoice {
                id: "com.apple.voice.zh.Tingting".into(),
                name: "Tingting".into(),
                language: "zh-CN".into(),
            },
            SystemTtsVoice {
                id: "com.apple.voice.en.Samantha".into(),
                name: "Samantha".into(),
                language: "en-US".into(),
            },
            SystemTtsVoice {
                id: "com.apple.voice.en.Alex".into(),
                name: " Alex ".into(),
                language: " en-US ".into(),
            },
            SystemTtsVoice {
                id: "com.apple.voice.en.Alex".into(),
                name: "Duplicate".into(),
                language: "en-US".into(),
            },
            SystemTtsVoice {
                id: "   ".into(),
                name: "BlankId".into(),
                language: "en-US".into(),
            },
        ]);
        assert_eq!(
            sorted,
            vec![
                SystemTtsVoice {
                    id: "com.apple.voice.en.Alex".into(),
                    name: "Alex".into(),
                    language: "en-US".into(),
                },
                SystemTtsVoice {
                    id: "com.apple.voice.en.Samantha".into(),
                    name: "Samantha".into(),
                    language: "en-US".into(),
                },
                SystemTtsVoice {
                    id: "com.apple.voice.zh.Tingting".into(),
                    name: "Tingting".into(),
                    language: "zh-CN".into(),
                },
            ]
        );
        assert_eq!(
            resolve_tts_voice_id(Some(" com.apple.voice.zh.Tingting "), &sorted),
            Some("com.apple.voice.zh.Tingting")
        );
        assert_eq!(resolve_tts_voice_id(Some("missing-voice"), &sorted), None);
        assert_eq!(resolve_tts_voice_id(Some("   "), &sorted), None);
        assert_eq!(resolve_tts_voice_id(None, &sorted), None);
    }

    #[test]
    fn locale_simplified_chinese_detection_matches_zh_cn_and_zh_hans_only() {
        assert!(should_normalize_simplified_chinese(Some("zh-CN")));
        assert!(should_normalize_simplified_chinese(Some("zh_CN")));
        assert!(should_normalize_simplified_chinese(Some("zh-Hans")));
        assert!(should_normalize_simplified_chinese(Some("zh-Hans-CN")));
        assert!(should_normalize_simplified_chinese(Some("zh-SG")));
        assert!(!should_normalize_simplified_chinese(Some("zh-TW")));
        assert!(!should_normalize_simplified_chinese(Some("zh-HK")));
        assert!(!should_normalize_simplified_chinese(Some("zh-Hant")));
        assert!(!should_normalize_simplified_chinese(Some("zh-Hant-TW")));
        assert!(!should_normalize_simplified_chinese(Some("en")));
        assert!(!should_normalize_simplified_chinese(Some("en-US")));
        assert!(!should_normalize_simplified_chinese(Some("ja")));
        assert!(!should_normalize_simplified_chinese(None));
        assert!(!should_normalize_simplified_chinese(Some("")));
    }

    #[test]
    fn effective_tts_voice_never_routes_japanese_to_zh_cn_on_default_or_invalid_voice() {
        let voices = vec![
            SystemTtsVoice {
                id: "com.apple.voice.compact.en-US.Samantha".into(),
                name: "Samantha".into(),
                language: "en-US".into(),
            },
            SystemTtsVoice {
                id: "com.apple.voice.compact.ja-JP.Kyoko".into(),
                name: "Kyoko".into(),
                language: "ja-JP".into(),
            },
            SystemTtsVoice {
                id: "com.apple.voice.compact.zh-CN.Tingting".into(),
                name: "Tingting".into(),
                language: "zh-CN".into(),
            },
        ];

        // Japanese with Kanji + Hiragana + full-width punctuation must route to ja-JP, never zh-CN.
        assert_eq!(
            resolve_effective_tts_voice(None, "明日は晴れです。", Some("zh-CN"), &voices),
            Some("ja-JP".into())
        );
        assert_eq!(
            resolve_effective_tts_voice(
                Some("com.maka.nonexistent.voice"),
                "明日は晴れです。",
                Some("zh-CN"),
                &voices
            ),
            Some("ja-JP".into())
        );
        // Pure Kanji in a Japanese UI locale also routes to ja-JP.
        assert_eq!(
            resolve_effective_tts_voice(None, "東京駅", Some("ja"), &voices),
            Some("ja-JP".into())
        );
        // Korean routes to ko-KR.
        assert_eq!(
            resolve_effective_tts_voice(None, "안녕하세요.", Some("zh-CN"), &voices),
            Some("ko-KR".into())
        );
        // Pure Chinese respects Traditional/Simplified session locales.
        assert_eq!(
            resolve_effective_tts_voice(None, "你好世界", Some("zh-TW"), &voices),
            Some("zh-TW".into())
        );
        assert_eq!(
            resolve_effective_tts_voice(None, "你好世界", Some("zh-HK"), &voices),
            Some("zh-HK".into())
        );
        assert_eq!(
            resolve_effective_tts_voice(None, "你好世界", Some("zh-CN"), &voices),
            Some("zh-CN".into())
        );
        // English and punctuation-only text use system default (None).
        assert_eq!(
            resolve_effective_tts_voice(None, "Hello world.", Some("zh-CN"), &voices),
            None
        );
        assert_eq!(
            resolve_effective_tts_voice(
                Some("com.maka.nonexistent.voice"),
                "Hello world.",
                Some("en"),
                &voices
            ),
            None
        );
        // Explicit valid voice ID is strictly honored.
        assert_eq!(
            resolve_effective_tts_voice(
                Some("com.apple.voice.compact.zh-CN.Tingting"),
                "明日は晴れです。",
                Some("ja"),
                &voices
            ),
            Some("com.apple.voice.compact.zh-CN.Tingting".into())
        );
    }

    #[test]
    fn asr_transcript_normalizes_traditional_to_simplified_by_locale() {
        let trad = "請幫我買兩張機票，請問電腦語音識別測試結果";
        #[cfg(target_os = "macos")]
        {
            assert_eq!(
                normalize_asr_transcript_for_locale(trad, Some("zh-CN")),
                "请帮我买两张机票，请问电脑语音识别测试结果"
            );
            assert_eq!(
                normalize_asr_transcript_for_locale(trad, Some("zh-Hans")),
                "请帮我买两张机票，请问电脑语音识别测试结果"
            );
        }
        #[cfg(not(target_os = "macos"))]
        {
            assert_eq!(
                normalize_asr_transcript_for_locale(trad, Some("zh-CN")),
                trad
            );
        }
        assert_eq!(
            normalize_asr_transcript_for_locale(trad, Some("zh-TW")),
            trad
        );
        assert_eq!(
            normalize_asr_transcript_for_locale(trad, Some("zh-HK")),
            trad
        );
        assert_eq!(
            normalize_asr_transcript_for_locale("Hello world 123", Some("zh-CN")),
            "Hello world 123"
        );
    }

    #[tokio::test]
    async fn vad_asr_loop_normalizes_transcript_only_for_simplified_locales() {
        struct FixedAsr(&'static str);
        impl CascadeAsr for FixedAsr {
            fn transcribe_pcm16(
                &self,
                _samples: Vec<i16>,
                _cancel: CancellationToken,
            ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + '_>> {
                let text = self.0.to_owned();
                Box::pin(async move { Ok(text) })
            }
        }

        #[cfg(target_os = "macos")]
        let expected_zh_cn = "请问电脑语音识别";
        #[cfg(not(target_os = "macos"))]
        let expected_zh_cn = "請問電腦語音識別";

        for (locale, expected) in [
            (Some("zh-CN".to_owned()), expected_zh_cn),
            (Some("zh-TW".to_owned()), "請問電腦語音識別"),
        ] {
            let stop = CancellationToken::new();
            let shared = Arc::new(CascadeSharedState::new(stop.clone()));
            let detector: Box<dyn VadDetector> = Box::new(AmplitudeVad);
            let tracker =
                EndpointTracker::new(cascade_vad_config(), detector).expect("endpoint tracker");
            let (mic_tx, mic_rx) = mpsc::channel(64);
            let (barge_in_tx, _barge_in_rx) = mpsc::channel(8);
            let (control_tx, mut control_rx) = mpsc::channel(8);
            let task = tokio::spawn(run_vad_asr_loop(
                mic_rx,
                tracker,
                Arc::new(FixedAsr("請問電腦語音識別")),
                Arc::clone(&shared),
                barge_in_tx,
                control_tx,
                Instant::now(),
                locale,
                stop.clone(),
            ));

            let mut offset_ms = 0u64;
            for _ in 0..10 {
                offset_ms += 20;
                mic_tx
                    .send(CascadeMicFrame {
                        offset_ms,
                        samples: [1200; FRAME_SAMPLES],
                        muted: false,
                        playing: false,
                    })
                    .await
                    .unwrap();
            }
            for _ in 0..35 {
                offset_ms += 20;
                mic_tx
                    .send(CascadeMicFrame {
                        offset_ms,
                        samples: [0; FRAME_SAMPLES],
                        muted: false,
                        playing: false,
                    })
                    .await
                    .unwrap();
            }
            let evt = tokio::time::timeout(std::time::Duration::from_secs(2), control_rx.recv())
                .await
                .unwrap()
                .unwrap();
            match evt {
                CascadeControl::UserUtterance { text, .. } => assert_eq!(text, expected),
                other => panic!("expected UserUtterance, got {other:?}"),
            }
            stop.cancel();
            drop(mic_tx);
            task.await.unwrap().unwrap();
        }
    }
}
