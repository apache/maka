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

//! Pluggable Voice Activity Detection (VAD) and utterance endpointing state machine.
//!
//! Defines the `VadDetector` trait (designed to host future MIT-licensed Silero VAD
//! implementations without changing session logic), a deterministic `EndpointTracker`
//! state machine (silence gating, onset confirmation, trailing hangover endpointing,
//! and max-utterance forced splitting), and a zero-dependency `EnergyVadDetector`.

use super::streaming::{UtteranceRangeMs, VOICE_SAMPLE_RATE_HZ, VoiceError};
use serde::{Deserialize, Serialize};

pub const DEFAULT_VAD_FRAME_DURATION_MS: u32 = 20;
pub const MIN_VAD_FRAME_DURATION_MS: u32 = 10;
pub const MAX_VAD_FRAME_DURATION_MS: u32 = 100;
pub const DEFAULT_VAD_SPEECH_THRESHOLD: f32 = 0.02;
pub const DEFAULT_VAD_MIN_SPEECH_MS: u64 = 60;
pub const DEFAULT_VAD_SILENCE_HANGOVER_MS: u64 = 600;
pub const DEFAULT_VAD_MAX_UTTERANCE_MS: u64 = 30_000;

/// Configuration for VAD framing and utterance endpointing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VadConfig {
    /// Analysis frame duration in milliseconds (e.g. 20 ms = 320 samples @ 16 kHz,
    /// or 32 ms = 512 samples for Silero VAD v5).
    pub frame_duration_ms: u32,
    /// Speech detection threshold in `[0.0, 1.0]`.
    /// For `EnergyVadDetector` this is normalized RMS energy; for neural VADs
    /// this is the speech probability threshold.
    pub speech_threshold: f32,
    /// Minimum contiguous speech duration in milliseconds required to confirm
    /// speech onset and suppress transient clicks.
    pub min_speech_ms: u64,
    /// Trailing silence duration (hangover) in milliseconds that closes an
    /// active utterance with an `Endpoint`.
    pub silence_hangover_ms: u64,
    /// Hard upper bound on a single utterance in milliseconds before forcing
    /// an `Endpoint` split.
    pub max_utterance_ms: u64,
}

impl Default for VadConfig {
    fn default() -> Self {
        Self {
            frame_duration_ms: DEFAULT_VAD_FRAME_DURATION_MS,
            speech_threshold: DEFAULT_VAD_SPEECH_THRESHOLD,
            min_speech_ms: DEFAULT_VAD_MIN_SPEECH_MS,
            silence_hangover_ms: DEFAULT_VAD_SILENCE_HANGOVER_MS,
            max_utterance_ms: DEFAULT_VAD_MAX_UTTERANCE_MS,
        }
    }
}

impl VadConfig {
    /// Number of 16 kHz mono PCM16 samples per analysis frame.
    pub fn frame_samples(&self) -> usize {
        ((u64::from(VOICE_SAMPLE_RATE_HZ) * u64::from(self.frame_duration_ms)) / 1000) as usize
    }

    pub fn validate(&self) -> Result<(), VoiceError> {
        if !(MIN_VAD_FRAME_DURATION_MS..=MAX_VAD_FRAME_DURATION_MS)
            .contains(&self.frame_duration_ms)
            || self.frame_samples() == 0
        {
            return Err(VoiceError::InvalidConfig(format!(
                "vad.frame_duration_ms must be between {MIN_VAD_FRAME_DURATION_MS} and {MAX_VAD_FRAME_DURATION_MS}"
            )));
        }
        if !self.speech_threshold.is_finite() || !(0.0..=1.0).contains(&self.speech_threshold) {
            return Err(VoiceError::InvalidConfig(
                "vad.speech_threshold must be finite and within [0.0, 1.0]".into(),
            ));
        }
        if self.min_speech_ms == 0 {
            return Err(VoiceError::InvalidConfig(
                "vad.min_speech_ms must be greater than zero".into(),
            ));
        }
        if self.silence_hangover_ms == 0 {
            return Err(VoiceError::InvalidConfig(
                "vad.silence_hangover_ms must be greater than zero".into(),
            ));
        }
        if self.max_utterance_ms < self.min_speech_ms {
            return Err(VoiceError::InvalidConfig(
                "vad.max_utterance_ms must be at least vad.min_speech_ms".into(),
            ));
        }
        Ok(())
    }
}

/// Frame-level classification returned by a `VadDetector`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VadDecision {
    /// Whether the analyzed frame is classified as speech.
    pub is_speech: bool,
    /// Speech confidence / probability normalized to `[0.0, 1.0]`.
    pub confidence: f32,
    /// Normalized RMS energy of the frame in `[0.0, 1.0]`.
    pub rms_energy: f32,
}

/// Pluggable Voice Activity Detector interface over 16 kHz mono PCM16 frames.
///
/// Future neural detectors (such as MIT-licensed Silero VAD via ONNX) implement
/// this trait directly; `&mut self` allows carrying recurrent hidden state across
/// frames and clearing it on `reset()`.
pub trait VadDetector: Send {
    /// Preferred frame size in samples at 16 kHz (e.g. 320 for 20 ms or 512 for Silero v5).
    fn frame_samples(&self) -> usize;

    /// Classify a single PCM16 mono frame.
    fn detect(&mut self, samples: &[i16]) -> VadDecision;

    /// Clear any internal recurrent or frame-count state.
    fn reset(&mut self);
}

impl<D: VadDetector + ?Sized> VadDetector for Box<D> {
    fn frame_samples(&self) -> usize {
        (**self).frame_samples()
    }

    fn detect(&mut self, samples: &[i16]) -> VadDecision {
        (**self).detect(samples)
    }

    fn reset(&mut self) {
        (**self).reset()
    }
}

/// Endpointing state machine states.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndpointState {
    /// Silence gate closed: waiting for speech energy/probability above threshold.
    Silence,
    /// Candidate speech detected; accumulating `min_speech_ms` before opening utterance.
    SpeechPending,
    /// Confirmed active speech in progress.
    Speaking,
    /// Trailing silence inside an active utterance; counting toward `silence_hangover_ms`.
    TrailingSilence,
}

/// Why an utterance boundary (`Endpoint`) was emitted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndpointReason {
    /// Trailing silence reached `silence_hangover_ms`.
    SilenceHangover,
    /// Active utterance reached `max_utterance_ms` forced split protection.
    MaxUtteranceDuration,
    /// Caller explicitly flushed an active utterance (manual cut or session finish).
    ExplicitFlush,
}

/// Transitions emitted by `EndpointTracker`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndpointEvent {
    /// Speech onset confirmed (`SpeechPending` -> `Speaking`).
    SpeechStarted { start_ms: u64 },
    /// Utterance boundary reached.
    EndpointReached {
        range_ms: UtteranceRangeMs,
        reason: EndpointReason,
    },
}

/// Sample-accurate transitions emitted by `EndpointTracker::push_samples_exact` and
/// `EndpointTracker::flush_exact`.
///
/// Retains exact 16 kHz sample indices for chunk-size-invariant PCM slicing while
/// carrying derived millisecond display timestamps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleEndpointEvent {
    SpeechStarted {
        start_sample: u64,
        start_ms: u64,
    },
    EndpointReached {
        start_sample: u64,
        end_sample: u64,
        range_ms: UtteranceRangeMs,
        reason: EndpointReason,
    },
}

impl SampleEndpointEvent {
    pub fn into_endpoint_event(self) -> EndpointEvent {
        match self {
            Self::SpeechStarted { start_ms, .. } => EndpointEvent::SpeechStarted { start_ms },
            Self::EndpointReached {
                range_ms, reason, ..
            } => EndpointEvent::EndpointReached { range_ms, reason },
        }
    }
}

/// Compute normalized root-mean-square (RMS) amplitude of PCM16 samples in `[0.0, 1.0]`.
pub fn pcm16_rms_normalized(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = samples
        .iter()
        .map(|&sample| {
            let norm = f64::from(sample) / 32768.0;
            norm * norm
        })
        .sum();
    (sum_sq / samples.len() as f64).sqrt().clamp(0.0, 1.0) as f32
}

/// Pure-Rust, zero-dependency RMS energy VAD with a frame-count hysteresis state machine.
///
/// Suitable for deterministic unit testing and zero-model fallback when a neural
/// VAD (such as Silero VAD) is not loaded.
#[derive(Clone, Debug)]
pub struct EnergyVadDetector {
    frame_samples: usize,
    threshold: f32,
    onset_frames: usize,
    hangover_frames: usize,
    active: bool,
    consecutive_above: usize,
    consecutive_below: usize,
}

impl EnergyVadDetector {
    /// Construct an `EnergyVadDetector` with immediate per-frame classification
    /// (`onset_frames = 1`, `hangover_frames = 0`). Pair with `EndpointTracker`
    /// so millisecond onset and hangover windows are not double-counted.
    pub fn new(frame_samples: usize, threshold: f32) -> Result<Self, VoiceError> {
        Self::with_hysteresis(frame_samples, threshold, 1, 0)
    }

    /// Construct an `EnergyVadDetector` directly from `VadConfig`.
    pub fn from_config(config: &VadConfig) -> Result<Self, VoiceError> {
        config.validate()?;
        Self::new(config.frame_samples(), config.speech_threshold)
    }

    /// Construct an `EnergyVadDetector` with explicit frame-count onset and hangover
    /// smoothing for standalone frame-level VAD use.
    pub fn with_hysteresis(
        frame_samples: usize,
        threshold: f32,
        onset_frames: usize,
        hangover_frames: usize,
    ) -> Result<Self, VoiceError> {
        if frame_samples == 0 {
            return Err(VoiceError::InvalidConfig(
                "EnergyVadDetector frame_samples must be greater than zero".into(),
            ));
        }
        if !threshold.is_finite() || !(0.0..=1.0).contains(&threshold) {
            return Err(VoiceError::InvalidConfig(
                "EnergyVadDetector threshold must be finite and within [0.0, 1.0]".into(),
            ));
        }
        if onset_frames == 0 {
            return Err(VoiceError::InvalidConfig(
                "EnergyVadDetector onset_frames must be at least 1".into(),
            ));
        }
        Ok(Self {
            frame_samples,
            threshold,
            onset_frames,
            hangover_frames,
            active: false,
            consecutive_above: 0,
            consecutive_below: 0,
        })
    }

    /// Whether the internal frame-count state machine currently considers speech active.
    pub fn is_active(&self) -> bool {
        self.active
    }
}

impl VadDetector for EnergyVadDetector {
    fn frame_samples(&self) -> usize {
        self.frame_samples
    }

    fn detect(&mut self, samples: &[i16]) -> VadDecision {
        let rms = pcm16_rms_normalized(samples);
        let above = rms >= self.threshold && rms > 0.0;

        if above {
            self.consecutive_below = 0;
            self.consecutive_above = self.consecutive_above.saturating_add(1);
            if self.consecutive_above >= self.onset_frames {
                self.active = true;
            }
        } else {
            self.consecutive_above = 0;
            if self.active {
                self.consecutive_below = self.consecutive_below.saturating_add(1);
                if self.consecutive_below > self.hangover_frames {
                    self.active = false;
                }
            }
        }

        let confidence = if self.threshold > 0.0 {
            (rms / (self.threshold * 2.0)).clamp(0.0, 1.0)
        } else if rms > 0.0 {
            1.0
        } else {
            0.0
        };

        VadDecision {
            is_speech: self.active,
            confidence,
            rms_energy: rms,
        }
    }

    fn reset(&mut self) {
        self.active = false;
        self.consecutive_above = 0;
        self.consecutive_below = 0;
    }
}

/// Deterministic utterance endpointing state machine driven by any `VadDetector`.
///
/// Handles arbitrary incoming chunk sizes by buffering at most `frame_samples - 1`
/// residual samples between calls, guaranteeing bounded memory and sample-accurate
/// millisecond timestamps.
pub struct EndpointTracker<D: VadDetector> {
    config: VadConfig,
    detector: D,
    frame_samples: usize,
    min_speech_samples: u64,
    silence_hangover_samples: u64,
    max_utterance_samples: u64,
    state: EndpointState,
    /// Exact sample boundary retained after a `MaxUtteranceDuration` split on a
    /// frame boundary (while speaking) or inside an unclassified `residual` frame,
    /// so the frame's classification (or `flush()`) decides whether speech continues
    /// at that exact boundary without re-entering `SpeechPending`.
    continuation_start_sample: Option<u64>,
    residual: Vec<i16>,
    processed_samples: u64,
    pending_start_sample: u64,
    utterance_start_sample: u64,
    consecutive_speech_samples: u64,
    trailing_silence_samples: u64,
}

impl<D: VadDetector> EndpointTracker<D> {
    pub fn new(config: VadConfig, detector: D) -> Result<Self, VoiceError> {
        config.validate()?;
        let frame_samples = detector.frame_samples();
        if frame_samples == 0 {
            return Err(VoiceError::InvalidConfig(
                "VadDetector::frame_samples() must be greater than zero".into(),
            ));
        }
        let min_speech_samples = ms_to_samples(config.min_speech_ms);
        let silence_hangover_samples = ms_to_samples(config.silence_hangover_ms);
        let max_utterance_samples = ms_to_samples(config.max_utterance_ms);
        Ok(Self {
            config,
            detector,
            frame_samples,
            min_speech_samples,
            silence_hangover_samples,
            max_utterance_samples,
            state: EndpointState::Silence,
            continuation_start_sample: None,
            residual: Vec::with_capacity(frame_samples),
            processed_samples: 0,
            pending_start_sample: 0,
            utterance_start_sample: 0,
            consecutive_speech_samples: 0,
            trailing_silence_samples: 0,
        })
    }

    pub fn state(&self) -> EndpointState {
        self.state
    }

    pub fn config(&self) -> &VadConfig {
        &self.config
    }

    pub fn frame_samples(&self) -> usize {
        self.frame_samples
    }

    pub fn pending_residual_len(&self) -> usize {
        self.residual.len()
    }

    pub fn total_samples(&self) -> u64 {
        self.processed_samples
            .saturating_add(self.residual.len() as u64)
    }

    pub fn processed_duration_ms(&self) -> u64 {
        samples_to_ms(self.total_samples())
    }

    /// Feed 16 kHz mono PCM16 samples and collect all state transitions triggered.
    pub fn push_samples(&mut self, samples: &[i16]) -> Vec<EndpointEvent> {
        self.push_samples_exact(samples)
            .into_iter()
            .map(SampleEndpointEvent::into_endpoint_event)
            .collect()
    }

    /// Feed 16 kHz mono PCM16 samples and collect sample-accurate state transitions.
    pub fn push_samples_exact(&mut self, samples: &[i16]) -> Vec<SampleEndpointEvent> {
        if samples.is_empty() {
            return Vec::new();
        }
        let mut events = Vec::new();
        let mut offset = 0usize;

        // Finish any residual partial frame from the previous chunk without unbounded copies.
        if !self.residual.is_empty() {
            let needed = self.frame_samples - self.residual.len();
            let take = needed.min(samples.len());
            self.residual.extend_from_slice(&samples[..take]);
            offset += take;
            if self.residual.len() == self.frame_samples {
                let frame = std::mem::take(&mut self.residual);
                self.process_frame(&frame, &mut events);
                self.residual = frame;
                self.residual.clear();
            }
        }

        // Process aligned full frames directly from the input slice.
        while offset + self.frame_samples <= samples.len() {
            let frame = &samples[offset..offset + self.frame_samples];
            self.process_frame(frame, &mut events);
            offset += self.frame_samples;
        }

        // Keep strictly fewer than `frame_samples` trailing samples for the next chunk.
        if offset < samples.len() {
            self.residual.extend_from_slice(&samples[offset..]);
        }
        self.enforce_max_utterance_on_residual(&mut events);

        events
    }

    /// Explicitly flush an active utterance (for example, on session finish or manual cut).
    pub fn flush(&mut self) -> Option<EndpointEvent> {
        self.flush_exact()
            .map(SampleEndpointEvent::into_endpoint_event)
    }

    /// Explicitly flush an active utterance returning exact sample boundaries.
    pub fn flush_exact(&mut self) -> Option<SampleEndpointEvent> {
        let end_sample = self
            .processed_samples
            .saturating_add(self.residual.len() as u64);
        let event = match self.state {
            EndpointState::Speaking | EndpointState::TrailingSilence => {
                let start_sample = self.utterance_start_sample;
                let start_ms = samples_to_ms(start_sample);
                let end_ms = samples_to_ms(end_sample).max(start_ms);
                Some(SampleEndpointEvent::EndpointReached {
                    start_sample,
                    end_sample: end_sample.max(start_sample),
                    range_ms: UtteranceRangeMs { start_ms, end_ms },
                    reason: EndpointReason::ExplicitFlush,
                })
            }
            EndpointState::Silence if self.continuation_start_sample.is_some() => {
                self.flush_armed_residual_tail(end_sample)
            }
            EndpointState::Silence | EndpointState::SpeechPending => None,
        };
        self.processed_samples = end_sample;
        self.state = EndpointState::Silence;
        self.continuation_start_sample = None;
        self.residual.clear();
        self.consecutive_speech_samples = 0;
        self.trailing_silence_samples = 0;
        self.detector.reset();
        event
    }

    /// Reset all endpointing and detector state back to `Silence`.
    pub fn reset(&mut self) {
        self.state = EndpointState::Silence;
        self.continuation_start_sample = None;
        self.residual.clear();
        self.processed_samples = 0;
        self.pending_start_sample = 0;
        self.utterance_start_sample = 0;
        self.consecutive_speech_samples = 0;
        self.trailing_silence_samples = 0;
        self.detector.reset();
    }

    fn process_frame(&mut self, frame: &[i16], events: &mut Vec<SampleEndpointEvent>) {
        let frame_len = frame.len() as u64;
        let frame_start_sample = self.processed_samples;
        let frame_end_sample = frame_start_sample.saturating_add(frame_len);
        self.processed_samples = frame_end_sample;

        let decision = self.detector.detect(frame);

        match self.state {
            EndpointState::Silence => {
                if decision.is_speech {
                    if let Some(cut_sample) = self.continuation_start_sample.take() {
                        // Speech continued or resumed across a MaxUtteranceDuration cut;
                        // start at the exact cut boundary without re-entering SpeechPending.
                        let start_sample = cut_sample.max(frame_start_sample);
                        self.start_speaking(start_sample, frame_end_sample, events);
                    } else {
                        self.pending_start_sample = frame_start_sample;
                        self.consecutive_speech_samples = frame_len;
                        self.maybe_confirm_speech(frame_end_sample, events);
                    }
                } else {
                    self.continuation_start_sample = None;
                }
            }
            EndpointState::SpeechPending => {
                if decision.is_speech {
                    self.consecutive_speech_samples =
                        self.consecutive_speech_samples.saturating_add(frame_len);
                    self.maybe_confirm_speech(frame_end_sample, events);
                } else {
                    self.state = EndpointState::Silence;
                    self.consecutive_speech_samples = 0;
                }
            }
            EndpointState::Speaking => {
                if decision.is_speech {
                    self.split_if_max_utterance_exceeded(frame_end_sample, true, events);
                } else {
                    self.trailing_silence_samples = frame_len;
                    self.handle_silence_inside_utterance(frame_end_sample, events);
                }
            }
            EndpointState::TrailingSilence => {
                if decision.is_speech {
                    self.trailing_silence_samples = 0;
                    self.state = EndpointState::Speaking;
                    self.split_if_max_utterance_exceeded(frame_end_sample, true, events);
                } else {
                    self.trailing_silence_samples =
                        self.trailing_silence_samples.saturating_add(frame_len);
                    self.handle_silence_inside_utterance(frame_end_sample, events);
                }
            }
        }
    }

    fn maybe_confirm_speech(
        &mut self,
        frame_end_sample: u64,
        events: &mut Vec<SampleEndpointEvent>,
    ) {
        if self.consecutive_speech_samples >= self.min_speech_samples {
            self.start_speaking(self.pending_start_sample, frame_end_sample, events);
        } else {
            self.state = EndpointState::SpeechPending;
        }
    }

    fn start_speaking(
        &mut self,
        start_sample: u64,
        frame_end_sample: u64,
        events: &mut Vec<SampleEndpointEvent>,
    ) {
        self.state = EndpointState::Speaking;
        self.continuation_start_sample = None;
        self.utterance_start_sample = start_sample;
        self.consecutive_speech_samples = 0;
        self.trailing_silence_samples = 0;
        events.push(SampleEndpointEvent::SpeechStarted {
            start_sample,
            start_ms: samples_to_ms(start_sample),
        });
        self.split_if_max_utterance_exceeded(frame_end_sample, true, events);
    }

    /// Enforce `max_utterance_ms` immediately when buffered residual samples reach or
    /// cross the hard sample ceiling, so a subsequent `flush()` never emits a single
    /// segment longer than `max_utterance_ms`.
    ///
    /// Retains `deadline_sample` for both `Speaking` and `TrailingSilence` because
    /// the pending residual frame spanning the cut has not been classified yet; once
    /// that frame fills (or on `flush()`), its classification decides whether speech
    /// continues from `deadline_sample`.
    fn enforce_max_utterance_on_residual(&mut self, events: &mut Vec<SampleEndpointEvent>) {
        if self.residual.is_empty()
            || !matches!(
                self.state,
                EndpointState::Speaking | EndpointState::TrailingSilence
            )
        {
            return;
        }
        let buffered_end_sample = self
            .processed_samples
            .saturating_add(self.residual.len() as u64);
        let deadline_sample = self
            .utterance_start_sample
            .saturating_add(self.max_utterance_samples);
        if buffered_end_sample >= deadline_sample {
            self.emit_endpoint_to_silence(
                deadline_sample,
                EndpointReason::MaxUtteranceDuration,
                true,
                events,
            );
        }
    }

    fn flush_armed_residual_tail(&mut self, end_sample: u64) -> Option<SampleEndpointEvent> {
        let start_sample = self.continuation_start_sample?;
        let start_ms = samples_to_ms(start_sample);
        let end_ms = samples_to_ms(end_sample);
        if end_sample <= start_sample || end_ms <= start_ms {
            return None;
        }
        let spillover_offset = start_sample.saturating_sub(self.processed_samples) as usize;
        let spillover = self.residual.get(spillover_offset..)?;
        if spillover.is_empty() {
            return None;
        }
        // Repeat spillover samples to fill an exact `frame_samples` frame so fixed-size
        // detectors (e.g. 512-sample Silero VAD) never receive a short slice and RMS
        // energy detectors are not diluted by zero padding.
        let mut probe = Vec::with_capacity(self.frame_samples);
        while probe.len() < self.frame_samples {
            let remaining = self.frame_samples - probe.len();
            let take = remaining.min(spillover.len());
            probe.extend_from_slice(&spillover[..take]);
        }
        if !self.detector.detect(&probe).is_speech {
            return None;
        }
        Some(SampleEndpointEvent::EndpointReached {
            start_sample,
            end_sample,
            range_ms: UtteranceRangeMs { start_ms, end_ms },
            reason: EndpointReason::ExplicitFlush,
        })
    }

    fn handle_silence_inside_utterance(
        &mut self,
        frame_end_sample: u64,
        events: &mut Vec<SampleEndpointEvent>,
    ) {
        let deadline_sample = self
            .utterance_start_sample
            .saturating_add(self.max_utterance_samples);
        let hangover_hit = self.trailing_silence_samples >= self.silence_hangover_samples;

        if hangover_hit {
            let hangover_overshoot = self
                .trailing_silence_samples
                .saturating_sub(self.silence_hangover_samples);
            let hangover_sample = frame_end_sample.saturating_sub(hangover_overshoot);
            if deadline_sample < hangover_sample {
                self.emit_endpoint_to_silence(
                    deadline_sample,
                    EndpointReason::MaxUtteranceDuration,
                    false,
                    events,
                );
            } else {
                self.emit_endpoint_to_silence(
                    frame_end_sample.min(deadline_sample),
                    EndpointReason::SilenceHangover,
                    false,
                    events,
                );
            }
        } else if frame_end_sample >= deadline_sample {
            self.emit_endpoint_to_silence(
                deadline_sample,
                EndpointReason::MaxUtteranceDuration,
                false,
                events,
            );
        } else {
            self.state = EndpointState::TrailingSilence;
        }
    }

    /// Enforce the hard `max_utterance_ms` ceiling at the exact sample boundary.
    ///
    /// When a speech frame straddles the ceiling (e.g. a 32 ms Silero frame crossing
    /// 30,000 ms at 29,984..30,016 ms), the current utterance is closed at the exact
    /// ceiling sample (30,000 ms) and the remaining samples seamlessly begin the next
    /// utterance in `Speaking` without losing audio or re-entering `SpeechPending`.
    fn split_if_max_utterance_exceeded(
        &mut self,
        frame_end_sample: u64,
        is_speech: bool,
        events: &mut Vec<SampleEndpointEvent>,
    ) {
        while matches!(
            self.state,
            EndpointState::Speaking | EndpointState::TrailingSilence
        ) {
            let deadline_sample = self
                .utterance_start_sample
                .saturating_add(self.max_utterance_samples);
            if frame_end_sample < deadline_sample {
                break;
            }
            if is_speech && frame_end_sample > deadline_sample {
                let start_sample = self.utterance_start_sample;
                let start_ms = samples_to_ms(start_sample);
                let split_ms = samples_to_ms(deadline_sample);
                events.push(SampleEndpointEvent::EndpointReached {
                    start_sample,
                    end_sample: deadline_sample.max(start_sample),
                    range_ms: UtteranceRangeMs {
                        start_ms,
                        end_ms: split_ms.max(start_ms),
                    },
                    reason: EndpointReason::MaxUtteranceDuration,
                });
                // Remaining samples in this frame (> deadline_sample) continue seamlessly.
                self.utterance_start_sample = deadline_sample;
                self.state = EndpointState::Speaking;
                self.continuation_start_sample = None;
                self.consecutive_speech_samples = 0;
                self.trailing_silence_samples = 0;
                events.push(SampleEndpointEvent::SpeechStarted {
                    start_sample: deadline_sample,
                    start_ms: split_ms,
                });
            } else {
                self.emit_endpoint_to_silence(
                    deadline_sample,
                    EndpointReason::MaxUtteranceDuration,
                    is_speech,
                    events,
                );
                break;
            }
        }
    }

    fn emit_endpoint_to_silence(
        &mut self,
        end_sample: u64,
        reason: EndpointReason,
        arm_speech_continuation: bool,
        events: &mut Vec<SampleEndpointEvent>,
    ) {
        let start_sample = self.utterance_start_sample;
        let start_ms = samples_to_ms(start_sample);
        let end_ms = samples_to_ms(end_sample).max(start_ms);
        events.push(SampleEndpointEvent::EndpointReached {
            start_sample,
            end_sample: end_sample.max(start_sample),
            range_ms: UtteranceRangeMs { start_ms, end_ms },
            reason,
        });
        self.state = EndpointState::Silence;
        self.continuation_start_sample = arm_speech_continuation.then_some(end_sample);
        self.consecutive_speech_samples = 0;
        self.trailing_silence_samples = 0;
    }
}

fn samples_to_ms(samples: u64) -> u64 {
    samples.saturating_mul(1000) / u64::from(VOICE_SAMPLE_RATE_HZ)
}

fn ms_to_samples(ms: u64) -> u64 {
    ms.saturating_mul(u64::from(VOICE_SAMPLE_RATE_HZ)) / 1000
}

#[cfg(test)]
mod tests {
    use super::*;

    fn silence_samples(ms: u64) -> Vec<i16> {
        let count = ((u64::from(VOICE_SAMPLE_RATE_HZ) * ms) / 1000) as usize;
        vec![0i16; count]
    }

    fn tone_samples(ms: u64, amplitude: i16) -> Vec<i16> {
        let count = ((u64::from(VOICE_SAMPLE_RATE_HZ) * ms) / 1000) as usize;
        // Alternating +/- amplitude gives exact RMS == |amplitude| / 32768.
        (0..count)
            .map(|i| if i % 2 == 0 { amplitude } else { -amplitude })
            .collect()
    }

    #[test]
    fn vad_config_validation_rejects_invalid_bounds() {
        assert!(VadConfig::default().validate().is_ok());

        let bad_frame = VadConfig {
            frame_duration_ms: 5,
            ..Default::default()
        };
        assert!(matches!(
            bad_frame.validate(),
            Err(VoiceError::InvalidConfig(_))
        ));

        let bad_threshold = VadConfig {
            speech_threshold: f32::NAN,
            ..Default::default()
        };
        assert!(matches!(
            bad_threshold.validate(),
            Err(VoiceError::InvalidConfig(_))
        ));

        let bad_max = VadConfig {
            min_speech_ms: 200,
            max_utterance_ms: 100,
            ..Default::default()
        };
        assert!(matches!(
            bad_max.validate(),
            Err(VoiceError::InvalidConfig(_))
        ));
    }

    #[test]
    fn energy_vad_hysteresis_filters_single_frame_spikes_and_holds_hangover() {
        let mut vad = EnergyVadDetector::with_hysteresis(320, 0.05, 2, 2).unwrap();
        let loud = tone_samples(20, 6_000);
        let quiet = silence_samples(20);

        // Single loud frame is below onset_frames=2.
        assert!(!vad.detect(&loud).is_speech);
        assert!(!vad.is_active());

        // Reset by silence, then two consecutive loud frames activate speech.
        assert!(!vad.detect(&quiet).is_speech);
        assert!(!vad.detect(&loud).is_speech);
        let active = vad.detect(&loud);
        assert!(active.is_speech);
        assert!(active.rms_energy > 0.15);

        // Hangover holds active for 2 quiet frames, drops on the 3rd.
        assert!(vad.detect(&quiet).is_speech);
        assert!(vad.detect(&quiet).is_speech);
        assert!(!vad.detect(&quiet).is_speech);

        // Reset clears active state immediately.
        assert!(!vad.detect(&loud).is_speech);
        assert!(vad.detect(&loud).is_speech);
        vad.reset();
        assert!(!vad.is_active());
    }

    #[test]
    fn endpoint_tracker_gates_long_silence_and_transient_clicks() {
        let config = VadConfig {
            frame_duration_ms: 20,
            speech_threshold: 0.05,
            min_speech_ms: 60,
            silence_hangover_ms: 200,
            max_utterance_ms: 2_000,
        };
        let vad = EnergyVadDetector::from_config(&config).unwrap();
        let mut tracker = EndpointTracker::new(config, vad).unwrap();

        // 5 seconds of pure silence never leaves Silence.
        let events = tracker.push_samples(&silence_samples(5_000));
        assert!(events.is_empty());
        assert_eq!(tracker.state(), EndpointState::Silence);

        // A 40 ms transient click (< 60 ms min_speech_ms) enters SpeechPending,
        // then returns to Silence without emitting SpeechStarted or EndpointReached.
        let click_events = tracker.push_samples(&tone_samples(40, 8_000));
        assert!(click_events.is_empty());
        assert_eq!(tracker.state(), EndpointState::SpeechPending);

        let after_click = tracker.push_samples(&silence_samples(20));
        assert!(after_click.is_empty());
        assert_eq!(tracker.state(), EndpointState::Silence);
        assert_eq!(tracker.flush(), None);
    }

    #[test]
    fn endpoint_tracker_handles_brief_pause_and_trailing_hangover() {
        let config = VadConfig {
            frame_duration_ms: 20,
            speech_threshold: 0.05,
            min_speech_ms: 60,
            silence_hangover_ms: 200,
            max_utterance_ms: 5_000,
        };
        let vad = EnergyVadDetector::from_config(&config).unwrap();
        let mut tracker = EndpointTracker::new(config, vad).unwrap();

        // 100 ms initial silence + 120 ms speech -> SpeechStarted at 100 ms.
        assert!(tracker.push_samples(&silence_samples(100)).is_empty());
        let onset = tracker.push_samples(&tone_samples(120, 8_000));
        assert_eq!(onset, vec![EndpointEvent::SpeechStarted { start_ms: 100 }]);
        assert_eq!(tracker.state(), EndpointState::Speaking);

        // Brief 120 ms pause (< 200 ms hangover) transitions to TrailingSilence without cutting.
        assert!(tracker.push_samples(&silence_samples(120)).is_empty());
        assert_eq!(tracker.state(), EndpointState::TrailingSilence);

        // Resuming speech returns to Speaking.
        assert!(tracker.push_samples(&tone_samples(100, 8_000)).is_empty());
        assert_eq!(tracker.state(), EndpointState::Speaking);

        // 200 ms trailing silence hits hangover and emits EndpointReached.
        let end = tracker.push_samples(&silence_samples(200));
        assert_eq!(
            end,
            vec![EndpointEvent::EndpointReached {
                range_ms: UtteranceRangeMs {
                    start_ms: 100,
                    end_ms: 640,
                },
                reason: EndpointReason::SilenceHangover,
            }]
        );
        assert_eq!(tracker.state(), EndpointState::Silence);
    }

    #[test]
    fn endpoint_tracker_forces_split_on_continuous_long_speech() {
        let config = VadConfig {
            frame_duration_ms: 20,
            speech_threshold: 0.05,
            min_speech_ms: 40,
            silence_hangover_ms: 200,
            max_utterance_ms: 400,
        };
        let vad = EnergyVadDetector::from_config(&config).unwrap();
        let mut tracker = EndpointTracker::new(config, vad).unwrap();

        // Feed 900 ms of uninterrupted speech in unaligned 100-sample chunks.
        let speech = tone_samples(900, 10_000);
        let mut all_events = Vec::new();
        for piece in speech.chunks(100) {
            all_events.extend(tracker.push_samples(piece));
        }

        assert_eq!(
            all_events,
            vec![
                EndpointEvent::SpeechStarted { start_ms: 0 },
                EndpointEvent::EndpointReached {
                    range_ms: UtteranceRangeMs {
                        start_ms: 0,
                        end_ms: 400,
                    },
                    reason: EndpointReason::MaxUtteranceDuration,
                },
                EndpointEvent::SpeechStarted { start_ms: 400 },
                EndpointEvent::EndpointReached {
                    range_ms: UtteranceRangeMs {
                        start_ms: 400,
                        end_ms: 800,
                    },
                    reason: EndpointReason::MaxUtteranceDuration,
                },
                EndpointEvent::SpeechStarted { start_ms: 800 },
            ]
        );

        // Explicit flush closes the final 800..900 ms utterance cleanly.
        assert_eq!(
            tracker.flush(),
            Some(EndpointEvent::EndpointReached {
                range_ms: UtteranceRangeMs {
                    start_ms: 800,
                    end_ms: 900,
                },
                reason: EndpointReason::ExplicitFlush,
            })
        );
        assert_eq!(tracker.state(), EndpointState::Silence);
    }

    #[test]
    fn endpoint_tracker_flush_with_partial_frame_preserves_monotonic_timestamps() {
        let config = VadConfig {
            frame_duration_ms: 20, // 320 samples per frame
            speech_threshold: 0.05,
            min_speech_ms: 40,
            silence_hangover_ms: 200,
            max_utterance_ms: 5_000,
        };
        let vad = EnergyVadDetector::from_config(&config).unwrap();
        let mut tracker = EndpointTracker::new(config, vad).unwrap();

        // Push 110 ms of speech (1760 samples = 5 full frames + 160 residual samples).
        let first_events = tracker.push_samples(&tone_samples(110, 9_000));
        assert_eq!(
            first_events,
            vec![EndpointEvent::SpeechStarted { start_ms: 0 }]
        );

        // Flush advances processed_samples across the 160 residual samples to 110 ms.
        let flushed = tracker.flush();
        assert_eq!(
            flushed,
            Some(EndpointEvent::EndpointReached {
                range_ms: UtteranceRangeMs {
                    start_ms: 0,
                    end_ms: 110,
                },
                reason: EndpointReason::ExplicitFlush,
            })
        );
        assert_eq!(tracker.processed_duration_ms(), 110);

        // Subsequent speech starts strictly at >= 110 ms without timestamp regression.
        let next_events = tracker.push_samples(&tone_samples(60, 9_000));
        assert_eq!(
            next_events,
            vec![EndpointEvent::SpeechStarted { start_ms: 110 }]
        );
    }

    #[test]
    fn endpoint_tracker_preserves_short_tail_after_max_utterance_forced_split() {
        // Default 20 ms frames, 60 ms onset gate, 30,000 ms hard utterance cap.
        let config = VadConfig::default();
        let vad = EnergyVadDetector::from_config(&config).unwrap();
        let mut tracker = EndpointTracker::new(config, vad).unwrap();

        // Feed 30,040 ms of uninterrupted speech (40 ms < 60 ms onset gate after the 30 s cut).
        let mut events = Vec::new();
        for _ in 0..1502 {
            events.extend(tracker.push_samples(&tone_samples(20, 9_000)));
        }

        assert_eq!(
            events,
            vec![
                EndpointEvent::SpeechStarted { start_ms: 0 },
                EndpointEvent::EndpointReached {
                    range_ms: UtteranceRangeMs {
                        start_ms: 0,
                        end_ms: 30_000,
                    },
                    reason: EndpointReason::MaxUtteranceDuration,
                },
                EndpointEvent::SpeechStarted { start_ms: 30_000 },
            ]
        );
        assert_eq!(tracker.state(), EndpointState::Speaking);

        // Immediate flush captures the final 40 ms tail instead of dropping it in SpeechPending.
        assert_eq!(
            tracker.flush(),
            Some(EndpointEvent::EndpointReached {
                range_ms: UtteranceRangeMs {
                    start_ms: 30_000,
                    end_ms: 30_040,
                },
                reason: EndpointReason::ExplicitFlush,
            })
        );

        // Natural silence after a max split still restores the 60 ms onset click filter.
        tracker.reset();
        for _ in 0..1500 {
            let _ = tracker.push_samples(&tone_samples(20, 9_000));
        }
        assert!(tracker.push_samples(&silence_samples(20)).is_empty());
        assert!(tracker.push_samples(&tone_samples(40, 9_000)).is_empty());
        assert_eq!(tracker.state(), EndpointState::SpeechPending);
        assert_eq!(tracker.flush(), None);
    }

    #[test]
    fn endpoint_tracker_silero_32ms_frames_split_exactly_at_max_utterance_boundary() {
        // Silero VAD v5 framing: 32 ms = 512 samples @ 16 kHz.
        // 937 frames = 29,984 ms; frame 938 spans 29,984..30,016 ms and straddles 30,000 ms.
        let config = VadConfig {
            frame_duration_ms: 32,
            speech_threshold: 0.05,
            min_speech_ms: 64,
            silence_hangover_ms: 600,
            max_utterance_ms: 30_000,
        };
        assert_eq!(config.frame_samples(), 512);
        let vad = EnergyVadDetector::from_config(&config).unwrap();
        let mut tracker = EndpointTracker::new(config, vad).unwrap();

        let mut events = Vec::new();
        for _ in 0..938 {
            events.extend(tracker.push_samples(&tone_samples(32, 9_000)));
        }

        // First utterance closes at exact 30,000 ms (never 30,016 ms), and the trailing
        // 16 ms of frame 938 seamlessly opens the next utterance at 30,000 ms.
        assert_eq!(
            events,
            vec![
                EndpointEvent::SpeechStarted { start_ms: 0 },
                EndpointEvent::EndpointReached {
                    range_ms: UtteranceRangeMs {
                        start_ms: 0,
                        end_ms: 30_000,
                    },
                    reason: EndpointReason::MaxUtteranceDuration,
                },
                EndpointEvent::SpeechStarted { start_ms: 30_000 },
            ]
        );
        assert_eq!(tracker.state(), EndpointState::Speaking);

        // Flushing right after frame 938 emits the exact 16 ms spillover segment [30_000, 30_016].
        assert_eq!(
            tracker.flush(),
            Some(EndpointEvent::EndpointReached {
                range_ms: UtteranceRangeMs {
                    start_ms: 30_000,
                    end_ms: 30_016,
                },
                reason: EndpointReason::ExplicitFlush,
            })
        );
    }

    #[test]
    fn endpoint_tracker_partial_frame_flush_boundaries_at_max_utterance() {
        // Case A: 32 ms (512-sample) Silero framing, 64 ms onset, stop at 30,008 ms and flush().
        // Last full frame ends at 29,984 ms; residual 24 ms crosses 30,000 ms -> [0, 30_000] + [30_000, 30_008].
        let silero_cfg = VadConfig {
            frame_duration_ms: 32,
            speech_threshold: 0.05,
            min_speech_ms: 64,
            silence_hangover_ms: 600,
            max_utterance_ms: 30_000,
        };
        let mut tracker_a = EndpointTracker::new(
            silero_cfg.clone(),
            EnergyVadDetector::from_config(&silero_cfg).unwrap(),
        )
        .unwrap();
        let events_a = tracker_a.push_samples(&tone_samples(30_008, 9_000));
        assert_eq!(
            events_a,
            vec![
                EndpointEvent::SpeechStarted { start_ms: 0 },
                EndpointEvent::EndpointReached {
                    range_ms: UtteranceRangeMs {
                        start_ms: 0,
                        end_ms: 30_000,
                    },
                    reason: EndpointReason::MaxUtteranceDuration,
                },
            ]
        );
        assert_eq!(
            tracker_a.flush(),
            Some(EndpointEvent::EndpointReached {
                range_ms: UtteranceRangeMs {
                    start_ms: 30_000,
                    end_ms: 30_008,
                },
                reason: EndpointReason::ExplicitFlush,
            })
        );

        // Case A split across sub-frame chunks (29,992 ms + 16 ms = 30,008 ms) triggers
        // the exact same residual ceiling enforcement.
        let mut tracker_a_sub = EndpointTracker::new(
            silero_cfg.clone(),
            EnergyVadDetector::from_config(&silero_cfg).unwrap(),
        )
        .unwrap();
        assert_eq!(
            tracker_a_sub.push_samples(&tone_samples(29_992, 9_000)),
            vec![EndpointEvent::SpeechStarted { start_ms: 0 }]
        );
        assert_eq!(
            tracker_a_sub.push_samples(&tone_samples(16, 9_000)),
            vec![EndpointEvent::EndpointReached {
                range_ms: UtteranceRangeMs {
                    start_ms: 0,
                    end_ms: 30_000,
                },
                reason: EndpointReason::MaxUtteranceDuration,
            }]
        );
        assert_eq!(
            tracker_a_sub.flush(),
            Some(EndpointEvent::EndpointReached {
                range_ms: UtteranceRangeMs {
                    start_ms: 30_000,
                    end_ms: 30_008,
                },
                reason: EndpointReason::ExplicitFlush,
            })
        );

        // Case A continuation: feeding +8 ms more speech instead of flushing completes frame 938
        // cleanly at 30,016 ms without duplicate EndpointReached or timestamp overlap.
        let mut tracker_a_cont = EndpointTracker::new(
            silero_cfg.clone(),
            EnergyVadDetector::from_config(&silero_cfg).unwrap(),
        )
        .unwrap();
        let part1 = tracker_a_cont.push_samples(&tone_samples(30_008, 9_000));
        let part2 = tracker_a_cont.push_samples(&tone_samples(8, 9_000));
        assert_eq!(part1.len(), 2);
        assert_eq!(
            part2,
            vec![EndpointEvent::SpeechStarted { start_ms: 30_000 }]
        );
        assert_eq!(
            tracker_a_cont.flush(),
            Some(EndpointEvent::EndpointReached {
                range_ms: UtteranceRangeMs {
                    start_ms: 30_000,
                    end_ms: 30_016,
                },
                reason: EndpointReason::ExplicitFlush,
            })
        );

        // Case B: default 20 ms framing, 60 ms onset, stop at 30,010 ms and flush().
        // Residual 10 ms speech after the 30,000 ms cut -> [0, 30_000] + [30_000, 30_010].
        let default_cfg = VadConfig::default();
        let mut tracker_b = EndpointTracker::new(
            default_cfg.clone(),
            EnergyVadDetector::from_config(&default_cfg).unwrap(),
        )
        .unwrap();
        let events_b = tracker_b.push_samples(&tone_samples(30_010, 9_000));
        assert_eq!(
            events_b,
            vec![
                EndpointEvent::SpeechStarted { start_ms: 0 },
                EndpointEvent::EndpointReached {
                    range_ms: UtteranceRangeMs {
                        start_ms: 0,
                        end_ms: 30_000,
                    },
                    reason: EndpointReason::MaxUtteranceDuration,
                },
            ]
        );
        assert_eq!(
            tracker_b.flush(),
            Some(EndpointEvent::EndpointReached {
                range_ms: UtteranceRangeMs {
                    start_ms: 30_000,
                    end_ms: 30_010,
                },
                reason: EndpointReason::ExplicitFlush,
            })
        );

        // Case C: stopping at exact 30,000 ms and flushing must return None (no empty segment)
        // for both 20 ms aligned frames and 32 ms non-divisible frames.
        for cfg in [default_cfg.clone(), silero_cfg.clone()] {
            let mut tracker_c =
                EndpointTracker::new(cfg.clone(), EnergyVadDetector::from_config(&cfg).unwrap())
                    .unwrap();
            let events_c = tracker_c.push_samples(&tone_samples(30_000, 9_000));
            assert_eq!(
                events_c,
                vec![
                    EndpointEvent::SpeechStarted { start_ms: 0 },
                    EndpointEvent::EndpointReached {
                        range_ms: UtteranceRangeMs {
                            start_ms: 0,
                            end_ms: 30_000,
                        },
                        reason: EndpointReason::MaxUtteranceDuration,
                    },
                ]
            );
            assert_eq!(tracker_c.flush(), None);
        }

        // Silent residual tail after 30,000 ms or after natural silence hangover must return None.
        let mut tracker_silent_tail = EndpointTracker::new(
            default_cfg.clone(),
            EnergyVadDetector::from_config(&default_cfg).unwrap(),
        )
        .unwrap();
        let _ = tracker_silent_tail.push_samples(&tone_samples(30_000, 9_000));
        assert!(
            tracker_silent_tail
                .push_samples(&silence_samples(10))
                .is_empty()
        );
        assert_eq!(tracker_silent_tail.flush(), None);

        let mut tracker_after_pause = EndpointTracker::new(
            default_cfg.clone(),
            EnergyVadDetector::from_config(&default_cfg).unwrap(),
        )
        .unwrap();
        let _ = tracker_after_pause.push_samples(&tone_samples(200, 9_000));
        let pause_events = tracker_after_pause.push_samples(&silence_samples(600));
        assert_eq!(
            pause_events,
            vec![EndpointEvent::EndpointReached {
                range_ms: UtteranceRangeMs {
                    start_ms: 0,
                    end_ms: 800,
                },
                reason: EndpointReason::SilenceHangover,
            }]
        );
        // Short silence or sub-frame residual after natural pause never produces a phantom segment.
        assert!(
            tracker_after_pause
                .push_samples(&silence_samples(10))
                .is_empty()
        );
        assert_eq!(tracker_after_pause.flush(), None);
        assert!(
            tracker_after_pause
                .push_samples(&tone_samples(10, 9_000))
                .is_empty()
        );
        assert_eq!(tracker_after_pause.flush(), None);
    }

    #[test]
    fn endpoint_tracker_resume_before_max_utterance_is_chunk_size_invariant() {
        let config = VadConfig {
            frame_duration_ms: 32,
            speech_threshold: 0.05,
            min_speech_ms: 64,
            silence_hangover_ms: 600,
            max_utterance_ms: 30_000,
        };

        let collect_ranges =
            |pcm: &[i16], chunk_samples: usize| -> Vec<(UtteranceRangeMs, EndpointReason)> {
                let mut tracker = EndpointTracker::new(
                    config.clone(),
                    EnergyVadDetector::from_config(&config).unwrap(),
                )
                .unwrap();
                let mut ranges = Vec::new();
                for chunk in pcm.chunks(chunk_samples) {
                    for event in tracker.push_samples(chunk) {
                        if let EndpointEvent::EndpointReached { range_ms, reason } = event {
                            ranges.push((range_ms, reason));
                        }
                    }
                }
                if let Some(EndpointEvent::EndpointReached { range_ms, reason }) = tracker.flush() {
                    ranges.push((range_ms, reason));
                }
                ranges
            };

        // 29,856 ms tone + 128 ms silence (TrailingSilence) + 96 ms tone resuming at 29,984 ms.
        let mut pcm_96ms_resume = Vec::new();
        pcm_96ms_resume.extend_from_slice(&tone_samples(29_856, 9_000));
        pcm_96ms_resume.extend_from_slice(&silence_samples(128));
        pcm_96ms_resume.extend_from_slice(&tone_samples(96, 9_000));

        let expected_96ms = vec![
            (
                UtteranceRangeMs {
                    start_ms: 0,
                    end_ms: 30_000,
                },
                EndpointReason::MaxUtteranceDuration,
            ),
            (
                UtteranceRangeMs {
                    start_ms: 30_000,
                    end_ms: 30_080,
                },
                EndpointReason::ExplicitFlush,
            ),
        ];
        let ranges_512 = collect_ranges(&pcm_96ms_resume, 512);
        let ranges_1600 = collect_ranges(&pcm_96ms_resume, 1_600);
        assert_eq!(ranges_512, expected_96ms);
        assert_eq!(ranges_1600, ranges_512);

        // Shortening the final tone to 32 ms (29,984..30,016 ms) must preserve [30_000, 30_016]
        // under both 512-sample and 1,600-sample chunking without losing the final 16 ms.
        let mut pcm_32ms_resume = Vec::new();
        pcm_32ms_resume.extend_from_slice(&tone_samples(29_856, 9_000));
        pcm_32ms_resume.extend_from_slice(&silence_samples(128));
        pcm_32ms_resume.extend_from_slice(&tone_samples(32, 9_000));

        let expected_32ms = vec![
            (
                UtteranceRangeMs {
                    start_ms: 0,
                    end_ms: 30_000,
                },
                EndpointReason::MaxUtteranceDuration,
            ),
            (
                UtteranceRangeMs {
                    start_ms: 30_000,
                    end_ms: 30_016,
                },
                EndpointReason::ExplicitFlush,
            ),
        ];
        assert_eq!(collect_ranges(&pcm_32ms_resume, 512), expected_32ms);
        assert_eq!(collect_ranges(&pcm_32ms_resume, 1_600), expected_32ms);

        // Pure silence continuing across the cut (29,856 ms tone + 160 ms silence) must
        // never emit a second utterance under either chunk size.
        let mut pcm_silence_across_cut = Vec::new();
        pcm_silence_across_cut.extend_from_slice(&tone_samples(29_856, 9_000));
        pcm_silence_across_cut.extend_from_slice(&silence_samples(160));

        let expected_silence = vec![(
            UtteranceRangeMs {
                start_ms: 0,
                end_ms: 30_000,
            },
            EndpointReason::MaxUtteranceDuration,
        )];
        assert_eq!(
            collect_ranges(&pcm_silence_across_cut, 512),
            expected_silence
        );
        assert_eq!(
            collect_ranges(&pcm_silence_across_cut, 1_600),
            expected_silence
        );
    }
}
