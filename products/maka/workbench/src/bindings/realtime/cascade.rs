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
    vad::{EndpointEvent, EndpointTracker, VadConfig, VadDetector},
};
use std::{
    collections::{BTreeMap, VecDeque},
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
    time::Instant,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub const CASCADE_OUTPUT_HZ: u32 = 24_000;
const TTS_CHUNK_SAMPLES: usize = (CASCADE_OUTPUT_HZ as usize) / 25; // 40 ms chunks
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

/// Bridge injected into `DeviceSession` when running in Cascade mode.
pub struct CascadeDevice {
    pub mic_frames: mpsc::Sender<CascadeMicFrame>,
    pub barge_in: mpsc::Receiver<()>,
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

/// Word boundary timing reported by OS-native TTS (UTF-8 byte end offset in clause text).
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

/// Computes the spoken prefix for an interrupted clause using OS TTS word boundaries when
/// available, falling back to `through_ms / total_audio_ms` proportion on clean UTF-8 boundaries.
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

/// Shared turn-epoch fence and clause alignment registry for Cascade mode.
///
/// Actively discards stale turn clauses after barge-in (never relying on `PlaybackQueue::stale()`,
/// which only tracks a single `self.closed` id for `Output::Stream`).
pub struct CascadeSharedState {
    inner: Mutex<CascadeInner>,
    stop: CancellationToken,
}

struct CascadeInner {
    suppressed_through_turn: u64,
    highest_seen_turn: u64,
    drop_until_next_utterance: bool,
    active_tts_cancel: CancellationToken,
    baka_thinking_or_speaking: bool,
    clause_meta: BTreeMap<Output, SynthesizedClauseMeta>,
    last_endpoint_at: Option<Instant>,
    first_audio_recorded_for_turn: u64,
    measured_latencies_ms: Vec<u64>,
}

impl CascadeSharedState {
    pub fn new(stop: CancellationToken) -> Self {
        let active_tts_cancel = stop.child_token();
        Self {
            inner: Mutex::new(CascadeInner {
                suppressed_through_turn: 0,
                highest_seen_turn: 0,
                drop_until_next_utterance: false,
                active_tts_cancel,
                baka_thinking_or_speaking: false,
                clause_meta: BTreeMap::new(),
                last_endpoint_at: None,
                first_audio_recorded_for_turn: 0,
                measured_latencies_ms: Vec::new(),
            }),
            stop,
        }
    }

    pub fn on_barge_in(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.active_tts_cancel.cancel();
        inner.active_tts_cancel = self.stop.child_token();
        inner.suppressed_through_turn = inner.suppressed_through_turn.max(inner.highest_seen_turn);
        inner.drop_until_next_utterance = true;
        inner.baka_thinking_or_speaking = false;
    }

    pub fn on_stop_audio(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.active_tts_cancel.cancel();
        inner.active_tts_cancel = self.stop.child_token();
        inner.suppressed_through_turn = inner.suppressed_through_turn.max(inner.highest_seen_turn);
        inner.baka_thinking_or_speaking = false;
    }

    pub fn on_utterance_sent(&self, endpoint_at: Instant) {
        let mut inner = self.inner.lock().unwrap();
        inner.drop_until_next_utterance = false;
        inner.baka_thinking_or_speaking = true;
        inner.last_endpoint_at = Some(endpoint_at);
    }

    pub fn set_thinking(&self, thinking: bool) {
        let mut inner = self.inner.lock().unwrap();
        if thinking {
            inner.baka_thinking_or_speaking = true;
        }
    }

    pub fn is_baka_active(&self) -> bool {
        let inner = self.inner.lock().unwrap();
        inner.baka_thinking_or_speaking || !inner.clause_meta.is_empty()
    }

    /// Returns `Some(cancel_token)` if this clause's turn is current and should be synthesized;
    /// returns `None` if it belongs to a suppressed/stale turn and must be discarded immediately.
    pub fn accept_clause(&self, output: &Output) -> Option<CancellationToken> {
        let mut inner = self.inner.lock().unwrap();
        let Some(turn) = parse_stream_turn(output) else {
            return Some(inner.active_tts_cancel.clone());
        };
        if inner.drop_until_next_utterance {
            inner.suppressed_through_turn = inner.suppressed_through_turn.max(turn);
            return None;
        }
        if turn <= inner.suppressed_through_turn {
            return None;
        }
        inner.highest_seen_turn = inner.highest_seen_turn.max(turn);
        inner.baka_thinking_or_speaking = true;
        Some(inner.active_tts_cancel.clone())
    }

    pub fn is_turn_still_active(&self, output: &Output) -> bool {
        let inner = self.inner.lock().unwrap();
        let Some(turn) = parse_stream_turn(output) else {
            return true;
        };
        !inner.drop_until_next_utterance && turn > inner.suppressed_through_turn
    }

    pub fn register_clause_meta(&self, output: Output, meta: SynthesizedClauseMeta) {
        let mut inner = self.inner.lock().unwrap();
        if inner.clause_meta.len() >= 128 {
            inner.clause_meta.clear();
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
        match report.state {
            Playback::Progress => {}
            Playback::Complete => {
                inner.clause_meta.remove(&report.output);
                if inner.clause_meta.is_empty() {
                    inner.baka_thinking_or_speaking = false;
                }
            }
            Playback::Interrupted => {
                if let Some(meta) = inner.clause_meta.remove(&report.output)
                    && report.aligned_prefix.is_none()
                {
                    report.aligned_prefix = Some(compute_aligned_prefix(&meta, report.through_ms));
                }
                if inner.clause_meta.is_empty() {
                    inner.baka_thinking_or_speaking = false;
                }
            }
        }
    }

    #[cfg(test)]
    pub fn measured_latencies_ms(&self) -> Vec<u64> {
        self.inner.lock().unwrap().measured_latencies_ms.clone()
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

    unsafe extern "C" {
        pub(super) fn maka_macos_pump_main_runloop_once(seconds: f64);
        fn maka_macos_tts_synthesize(
            text_utf8: *const c_char,
            voice_id_utf8: *const c_char,
            target_sample_rate: u32,
            out_result: *mut MakaTtsSynthesisResult,
        ) -> c_int;
        fn maka_macos_tts_free_result(result: *mut MakaTtsSynthesisResult);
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

/// Platform OS-native TTS backend (macOS `AVSpeechSynthesizer` PCM; cleanly gated on other OSes).
#[derive(Default)]
pub struct SystemCascadeTts {
    pub voice_id: Option<String>,
}

impl CascadeTts for SystemCascadeTts {
    fn synthesize(
        &self,
        text: String,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<SynthesizedClause, String>> + Send + '_>> {
        let voice_id = self.voice_id.clone();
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
                    macos_tts::synthesize_avspeech_blocking(
                        &text,
                        voice_id.as_deref(),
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
                let _ = (text, voice_id);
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

/// Runs the local Cascade VAD -> ASR loop over AEC microphone frames from `desktop-shell`.
pub async fn run_vad_asr_loop(
    mut mic_rx: mpsc::Receiver<CascadeMicFrame>,
    mut tracker: EndpointTracker<Box<dyn VadDetector>>,
    asr: Arc<dyn CascadeAsr>,
    shared: Arc<CascadeSharedState>,
    barge_in_tx: mpsc::Sender<()>,
    control_tx: mpsc::Sender<CascadeControl>,
    stop: CancellationToken,
) -> Result<(), String> {
    let mut pre_roll: VecDeque<i16> = VecDeque::with_capacity(PRE_ROLL_SAMPLES + FRAME_SAMPLES);
    let mut utterance_pcm: Vec<i16> = Vec::new();
    let mut in_speech = false;
    let mut utterance_start_ms: u64 = 0;
    let mut active_asr_cancel: Option<CancellationToken> = None;

    loop {
        let frame = tokio::select! {
            biased;
            _ = stop.cancelled() => break,
            frame = mic_rx.recv() => match frame {
                Some(frame) => frame,
                None => break,
            },
        };

        if frame.muted {
            if in_speech {
                in_speech = false;
                utterance_pcm.clear();
            }
            pre_roll.clear();
            tracker.reset();
            continue;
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
                EndpointEvent::SpeechStarted { .. } => {
                    in_speech = true;
                    utterance_start_ms = frame.offset_ms.saturating_sub(CASCADE_VAD_MIN_SPEECH_MS);
                    utterance_pcm.clear();
                    utterance_pcm.extend(pre_roll.iter().copied());
                    pre_roll.clear();

                    if let Some(prev_asr) = active_asr_cancel.take() {
                        prev_asr.cancel();
                    }
                    if frame.playing || shared.is_baka_active() {
                        shared.on_barge_in();
                        let _ = barge_in_tx.try_send(());
                        if control_tx.send(CascadeControl::CancelSpeech).await.is_err() {
                            return Ok(());
                        }
                    }
                }
                EndpointEvent::EndpointReached { .. } => {
                    in_speech = false;
                    let pcm = std::mem::take(&mut utterance_pcm);
                    let start_ms = utterance_start_ms;
                    let endpoint_at = Instant::now();
                    if pcm.is_empty() {
                        continue;
                    }
                    if let Some(prev_asr) = active_asr_cancel.take() {
                        prev_asr.cancel();
                    }
                    let asr_cancel = stop.child_token();
                    active_asr_cancel = Some(asr_cancel.clone());
                    let asr_clone = Arc::clone(&asr);
                    let shared_clone = Arc::clone(&shared);
                    let control_clone = control_tx.clone();
                    tokio::spawn(async move {
                        match asr_clone.transcribe_pcm16(pcm, asr_cancel.clone()).await {
                            Ok(text) => {
                                if asr_cancel.is_cancelled() {
                                    return;
                                }
                                let trimmed = text.trim().to_owned();
                                if trimmed.is_empty() {
                                    return;
                                }
                                shared_clone.on_utterance_sent(endpoint_at);
                                let _ = control_clone
                                    .send(CascadeControl::UserUtterance {
                                        text: trimmed,
                                        start_ms,
                                    })
                                    .await;
                            }
                            Err(err) => {
                                if !asr_cancel.is_cancelled() {
                                    eprintln!("Cascade local ASR failed: {err}");
                                }
                            }
                        }
                    });
                }
            }
        }
    }

    if let Some(cancel) = active_asr_cancel.take() {
        cancel.cancel();
    }
    Ok(())
}

/// Runs the ordered serial local TTS worker.
///
/// Strictly enforces both `PlaybackQueue` invariants:
/// 1. Actively discards stale turn clauses using `CascadeSharedState` turn fencing.
/// 2. Pushes every PCM chunk of a clause strictly in order BEFORE sending `AwaitPlayout`.
pub async fn run_tts_loop(
    mut clause_rx: mpsc::Receiver<ClauseJob>,
    tts: Arc<dyn CascadeTts>,
    shared: Arc<CascadeSharedState>,
    event_tx: mpsc::Sender<Event>,
    control_tx: mpsc::Sender<CascadeControl>,
    stop: CancellationToken,
) -> Result<(), String> {
    loop {
        let job = tokio::select! {
            biased;
            _ = stop.cancelled() => break,
            job = clause_rx.recv() => match job {
                Some(job) => job,
                None => break,
            },
        };

        let Some(turn_cancel) = shared.accept_clause(&job.output) else {
            // Stale turn clause: actively discard without touching PlaybackQueue.
            continue;
        };

        let synthesized = match tts.synthesize(job.text.clone(), turn_cancel.clone()).await {
            Ok(s) => s,
            Err(err) => return Err(err),
        };

        if turn_cancel.is_cancelled() || !shared.is_turn_still_active(&job.output) {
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
        shared.register_clause_meta(
            job.output.clone(),
            SynthesizedClauseMeta {
                text: job.text,
                total_audio_ms,
                word_boundaries: synthesized.word_boundaries,
            },
        );

        let mut pushed_any = false;
        let mut aborted = false;
        for chunk in synthesized.pcm.chunks(TTS_CHUNK_SAMPLES) {
            if turn_cancel.is_cancelled() || !shared.is_turn_still_active(&job.output) {
                aborted = true;
                break;
            }
            let mut bytes = Vec::with_capacity(chunk.len() * 2);
            for &sample in chunk {
                bytes.extend_from_slice(&sample.to_le_bytes());
            }
            if !pushed_any {
                if let Some(latency_ms) = shared.record_first_audio_if_new_turn(&job.output) {
                    eprintln!("Cascade first-audio latency: {latency_ms} ms");
                }
                pushed_any = true;
            }
            if event_tx
                .send(Event::BakaAudio {
                    bytes,
                    output: job.output.clone(),
                })
                .await
                .is_err()
            {
                return Ok(());
            }
        }

        if aborted {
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

    #[test]
    fn aligned_prefix_uses_word_boundaries_and_falls_back_to_through_ms_proportion() {
        let with_bounds = SynthesizedClauseMeta {
            text: "Hello world from cascade".into(),
            total_audio_ms: 1_200,
            word_boundaries: vec![
                WordBoundary {
                    byte_end: 5,
                    audio_ms: 0,
                },
                WordBoundary {
                    byte_end: 11,
                    audio_ms: 350,
                },
                WordBoundary {
                    byte_end: 16,
                    audio_ms: 700,
                },
                WordBoundary {
                    byte_end: 24,
                    audio_ms: 950,
                },
            ],
        };
        assert_eq!(compute_aligned_prefix(&with_bounds, 0), "");
        assert_eq!(compute_aligned_prefix(&with_bounds, 500), "Hello world");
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

    #[test]
    fn turn_fence_drops_stale_clauses_after_barge_in_including_thinking_race() {
        let shared = CascadeSharedState::new(CancellationToken::new());

        // Turn 1 active.
        assert!(
            shared
                .accept_clause(&Output::Stream("1:0".into()))
                .is_some()
        );
        // Barge-in fires during turn 1.
        shared.on_barge_in();
        // Leftover turn 1 clause must be actively dropped.
        assert!(
            shared
                .accept_clause(&Output::Stream("1:1".into()))
                .is_none()
        );
        // In-flight turn 2 clause arriving BEFORE new user utterance is sent must ALSO be dropped
        // and advance the suppressed ceiling to turn 2!
        assert!(
            shared
                .accept_clause(&Output::Stream("2:0".into()))
                .is_none()
        );
        // User finishes speaking and sends new utterance (turn 3).
        shared.on_utterance_sent(Instant::now());
        // Any late turn 2 clause is still dropped.
        assert!(
            shared
                .accept_clause(&Output::Stream("2:1".into()))
                .is_none()
        );
        // Turn 3 clause is accepted cleanly.
        assert!(
            shared
                .accept_clause(&Output::Stream("3:0".into()))
                .is_some()
        );
    }

    struct MockTts;
    impl CascadeTts for MockTts {
        fn synthesize(
            &self,
            _text: String,
            _cancel: CancellationToken,
        ) -> Pin<Box<dyn Future<Output = Result<SynthesizedClause, String>> + Send + '_>> {
            Box::pin(async move {
                // 100 ms of PCM @ 24 kHz = 2400 samples (spans multiple 40 ms chunks).
                Ok(SynthesizedClause {
                    pcm: vec![1200i16; 2_400],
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
        let (clause_tx, clause_rx) = mpsc::channel(8);
        let (event_tx, mut event_rx) = mpsc::channel(32);
        let (control_tx, _control_rx) = mpsc::channel(8);

        let worker = tokio::spawn(run_tts_loop(
            clause_rx,
            Arc::new(MockTts),
            Arc::clone(&shared),
            event_tx,
            control_tx,
            stop.clone(),
        ));

        // Record user endpoint so latency tracking is exercised.
        shared.on_utterance_sent(Instant::now());
        // Enqueue two clauses for turn 1.
        clause_tx
            .send(ClauseJob {
                id: "b:1:0".into(),
                output: Output::Stream("1:0".into()),
                text: "First clause.".into(),
            })
            .await
            .unwrap();
        clause_tx
            .send(ClauseJob {
                id: "b:1:1".into(),
                output: Output::Stream("1:1".into()),
                text: "Second clause.".into(),
            })
            .await
            .unwrap();

        // Collect all events for turn 1 (each 2400-sample clause => 3 BakaAudio chunks + 1 AwaitPlayout).
        let mut received = Vec::new();
        for _ in 0..8 {
            received.push(event_rx.recv().await.unwrap());
        }
        // Verify clause 1:0 PCM chunks all precede 1:0 AwaitPlayout, which precedes 1:1 PCM chunks.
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

        // Barge-in invalidates turn 1; stale clause 1:2 must never reach event_rx.
        shared.on_barge_in();
        clause_tx
            .send(ClauseJob {
                id: "b:1:2".into(),
                output: Output::Stream("1:2".into()),
                text: "Stale clause.".into(),
            })
            .await
            .unwrap();
        drop(clause_tx);
        worker.await.unwrap().unwrap();
        assert!(event_rx.try_recv().is_err());
        assert_eq!(shared.measured_latencies_ms().len(), 1);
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

    struct MockAsr;
    impl CascadeAsr for MockAsr {
        fn transcribe_pcm16(
            &self,
            samples: Vec<i16>,
            _cancel: CancellationToken,
        ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + '_>> {
            Box::pin(async move {
                assert!(!samples.is_empty());
                Ok("hello cascade".into())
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
            Arc::new(MockAsr),
            Arc::clone(&shared),
            barge_in_tx,
            control_tx,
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

        // Start speaking around 500 ms while Baka is thinking -> should trigger barge-in + CancelSpeech.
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

        assert_eq!(barge_in_rx.recv().await, Some(()));
        assert!(matches!(
            control_rx.recv().await,
            Some(CascadeControl::CancelSpeech)
        ));

        // Stop speaking for 700 ms (35 frames @ 20 ms > 600 ms hangover) -> triggers Endpoint -> ASR -> UserUtterance.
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

        let utterance = control_rx.recv().await.unwrap();
        match utterance {
            CascadeControl::UserUtterance { text, start_ms } => {
                assert_eq!(text, "hello cascade");
                // Speech started around 500 ms (onset confirmed after min_speech_ms, subtracted back).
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
}
