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

//! Thin streaming voice transcription contract and session lifecycle state machine.
//!
//! Defines the five first-class primitives for Maka Native Voice:
//! 1. `AudioFormat` / `AudioChunk` (bounded 16 kHz mono PCM16 input)
//! 2. `VoiceSessionConfig` (language/vocabulary hints, VAD, second-pass, ceilings)
//! 3. `VoiceBackendTier` & `VoiceEngineCapabilities` (QualityGpu / FastCpu / Remote)
//! 4. `TranscriptEvent` (`Partial` / `Endpoint` / `Final` / `Cancelled`)
//! 5. `VoiceEngine` & `VoiceSession` traits + `VoiceSessionStateMachine`

use super::TranscriptionError;
use super::vad::VadConfig;
use futures_util::future::BoxFuture;
use maka_agent_facts::configuration::policy::{
    MAX_DICTATION_LANGUAGE_CHARS, MAX_DICTATION_PROMPT_CHARS,
};
use serde::{Deserialize, Serialize};
use std::fmt;

pub const VOICE_SAMPLE_RATE_HZ: u32 = 16_000;
pub const VOICE_CHANNELS: u16 = 1;
pub const VOICE_BITS_PER_SAMPLE: u16 = 16;
pub const PCM16_BYTES_PER_SAMPLE: usize = 2;

/// Maximum samples permitted in a single `AudioChunk` (10 seconds @ 16 kHz)
/// to bound per-push allocation spikes.
pub const DEFAULT_MAX_CHUNK_SAMPLES: usize = (VOICE_SAMPLE_RATE_HZ as usize) * 10;
pub const DEFAULT_MAX_CHUNK_BYTES: usize = DEFAULT_MAX_CHUNK_SAMPLES * PCM16_BYTES_PER_SAMPLE;

/// Default duration budget for bounded transcription sessions.
pub const DEFAULT_MAX_SESSION_DURATION_MS: u64 = 120_000;
// samples_for_duration_ms multiplies by the sample rate before dividing by 1000.
pub const MAX_ALLOWED_SESSION_DURATION_MS: u64 = u64::MAX / VOICE_SAMPLE_RATE_HZ as u64;
/// Default per-session PCM byte budget (32 MiB; engines clamp to their own capability ceiling).
pub const DEFAULT_MAX_SESSION_AUDIO_BYTES: usize = 32 * 1024 * 1024;

pub const MAX_VOCABULARY_HINTS: usize = 64;
pub const MAX_VOCABULARY_HINT_CHARS: usize = 64;

/// Structured errors for the streaming voice contract.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VoiceError {
    InvalidConfig(String),
    UnsupportedAudioFormat(String),
    InvalidAudio(String),
    EmptyAudio,
    BufferLimitExceeded {
        limit_bytes: usize,
        attempted_bytes: usize,
    },
    DurationLimitExceeded {
        limit_ms: u64,
        attempted_ms: u64,
    },
    SessionCancelled,
    SessionFinished,
    InvalidState(String),
    Backend(String),
    Transcription(TranscriptionError),
}

impl VoiceError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidConfig(_) => "voice_invalid_config",
            Self::UnsupportedAudioFormat(_) => "voice_unsupported_audio_format",
            Self::InvalidAudio(_) => "voice_invalid_audio",
            Self::EmptyAudio => "voice_empty_audio",
            Self::BufferLimitExceeded { .. } => "voice_buffer_limit_exceeded",
            Self::DurationLimitExceeded { .. } => "voice_duration_limit_exceeded",
            Self::SessionCancelled => "voice_session_cancelled",
            Self::SessionFinished => "voice_session_finished",
            Self::InvalidState(_) => "voice_invalid_state",
            Self::Backend(_) => "voice_backend_error",
            Self::Transcription(err) => err.code(),
        }
    }
}

impl fmt::Display for VoiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(msg)
            | Self::UnsupportedAudioFormat(msg)
            | Self::InvalidAudio(msg)
            | Self::InvalidState(msg)
            | Self::Backend(msg) => write!(f, "{msg}"),
            Self::EmptyAudio => write!(f, "No audio samples were recorded for transcription"),
            Self::BufferLimitExceeded {
                limit_bytes,
                attempted_bytes,
            } => write!(
                f,
                "Audio buffer limit exceeded ({attempted_bytes} bytes > {limit_bytes} byte ceiling)"
            ),
            Self::DurationLimitExceeded {
                limit_ms,
                attempted_ms,
            } => write!(
                f,
                "Audio duration limit exceeded ({attempted_ms} ms > {limit_ms} ms ceiling)"
            ),
            Self::SessionCancelled => write!(f, "Voice session was cancelled"),
            Self::SessionFinished => write!(f, "Voice session has already finished"),
            Self::Transcription(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for VoiceError {}

impl From<TranscriptionError> for VoiceError {
    fn from(value: TranscriptionError) -> Self {
        Self::Transcription(value)
    }
}

/// Canonical PCM audio format descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioFormat {
    pub sample_rate_hz: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
}

impl AudioFormat {
    /// Required native voice format: 16 kHz, mono, 16-bit signed little-endian PCM.
    pub const PCM_16KHZ_MONO: Self = Self {
        sample_rate_hz: VOICE_SAMPLE_RATE_HZ,
        channels: VOICE_CHANNELS,
        bits_per_sample: VOICE_BITS_PER_SAMPLE,
    };

    pub fn validate(&self) -> Result<(), VoiceError> {
        if self.sample_rate_hz != VOICE_SAMPLE_RATE_HZ {
            return Err(VoiceError::UnsupportedAudioFormat(format!(
                "Expected {VOICE_SAMPLE_RATE_HZ} Hz sample rate, got {} Hz",
                self.sample_rate_hz
            )));
        }
        if self.channels != VOICE_CHANNELS {
            return Err(VoiceError::UnsupportedAudioFormat(format!(
                "Expected mono ({VOICE_CHANNELS} channel) audio, got {} channels",
                self.channels
            )));
        }
        if self.bits_per_sample != VOICE_BITS_PER_SAMPLE {
            return Err(VoiceError::UnsupportedAudioFormat(format!(
                "Expected {VOICE_BITS_PER_SAMPLE}-bit PCM audio, got {}-bit",
                self.bits_per_sample
            )));
        }
        Ok(())
    }

    pub fn bytes_per_sample(&self) -> usize {
        usize::from(self.bits_per_sample / 8) * usize::from(self.channels)
    }

    /// Floor duration in milliseconds for `sample_count` mono samples.
    pub fn duration_ms_for_samples(&self, sample_count: usize) -> u64 {
        if self.sample_rate_hz == 0 {
            return 0;
        }
        (sample_count as u64).saturating_mul(1000) / u64::from(self.sample_rate_hz)
    }

    /// Ceiling duration in milliseconds for `sample_count` mono samples.
    pub fn duration_ms_for_samples_ceil(&self, sample_count: usize) -> u64 {
        if self.sample_rate_hz == 0 {
            return 0;
        }
        let rate = u64::from(self.sample_rate_hz);
        (sample_count as u64).saturating_mul(1000).div_ceil(rate)
    }

    /// Maximum sample count that fits inside `duration_ms`.
    pub fn samples_for_duration_ms(&self, duration_ms: u64) -> usize {
        let samples = duration_ms.saturating_mul(u64::from(self.sample_rate_hz)) / 1000;
        usize::try_from(samples).unwrap_or(usize::MAX)
    }
}

impl Default for AudioFormat {
    fn default() -> Self {
        Self::PCM_16KHZ_MONO
    }
}

/// Validated, bounded 16 kHz mono PCM16 audio chunk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioChunk {
    format: AudioFormat,
    samples: Vec<i16>,
    timestamp_ms: Option<u64>,
}

impl AudioChunk {
    /// Construct a validated `AudioChunk` from PCM16 mono samples.
    pub fn new(
        format: AudioFormat,
        samples: Vec<i16>,
        timestamp_ms: Option<u64>,
    ) -> Result<Self, VoiceError> {
        format.validate()?;
        if samples.len() > DEFAULT_MAX_CHUNK_SAMPLES {
            let attempted_bytes = samples.len().saturating_mul(PCM16_BYTES_PER_SAMPLE);
            return Err(VoiceError::BufferLimitExceeded {
                limit_bytes: DEFAULT_MAX_CHUNK_BYTES,
                attempted_bytes,
            });
        }
        Ok(Self {
            format,
            samples,
            timestamp_ms,
        })
    }

    /// Convenience constructor for the canonical 16 kHz mono PCM16 format.
    pub fn pcm_16khz_mono(
        samples: Vec<i16>,
        timestamp_ms: Option<u64>,
    ) -> Result<Self, VoiceError> {
        Self::new(AudioFormat::PCM_16KHZ_MONO, samples, timestamp_ms)
    }

    /// Decode and validate a little-endian PCM16 byte slice before allocating samples.
    pub fn from_pcm16_le_bytes(
        format: AudioFormat,
        bytes: &[u8],
        timestamp_ms: Option<u64>,
    ) -> Result<Self, VoiceError> {
        format.validate()?;
        if bytes.len() > DEFAULT_MAX_CHUNK_BYTES {
            return Err(VoiceError::BufferLimitExceeded {
                limit_bytes: DEFAULT_MAX_CHUNK_BYTES,
                attempted_bytes: bytes.len(),
            });
        }
        let (pairs, remainder) = bytes.as_chunks::<2>();
        if !remainder.is_empty() {
            return Err(VoiceError::InvalidAudio(
                "PCM16 byte buffer must have an even byte length".into(),
            ));
        }
        let samples = pairs.iter().map(|&pair| i16::from_le_bytes(pair)).collect();
        Ok(Self {
            format,
            samples,
            timestamp_ms,
        })
    }

    pub fn format(&self) -> AudioFormat {
        self.format
    }

    pub fn samples(&self) -> &[i16] {
        &self.samples
    }

    pub fn into_samples(self) -> Vec<i16> {
        self.samples
    }

    pub fn byte_len(&self) -> usize {
        self.samples.len().saturating_mul(PCM16_BYTES_PER_SAMPLE)
    }

    pub fn duration_ms(&self) -> u64 {
        self.format.duration_ms_for_samples(self.samples.len())
    }

    pub fn timestamp_ms(&self) -> Option<u64> {
        self.timestamp_ms
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }
}

/// Configuration for a streaming or batch voice transcription session.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceSessionConfig {
    /// Expected input audio format (16 kHz mono PCM16).
    pub format: AudioFormat,
    /// Optional ISO-639 / BCP-47 language hint (e.g. `"zh"`, `"en"`).
    pub language_hint: Option<String>,
    /// Optional custom dictionary / hotword hints for vocabulary biasing.
    pub vocabulary_hints: Vec<String>,
    /// Optional free-form prompt context for LLM/batch backends.
    pub prompt_hint: Option<String>,
    /// Optional VAD and endpointing configuration.
    pub vad: Option<VadConfig>,
    /// Whether to run second-pass refinement on endpoint/finish when supported.
    pub enable_second_pass: bool,
    /// Hard ceiling on total recording duration in milliseconds.
    pub max_duration_ms: u64,
    /// Hard ceiling on buffered audio bytes; each engine clamps this to its own capability limit.
    pub max_audio_bytes: usize,
}

impl Default for VoiceSessionConfig {
    fn default() -> Self {
        Self {
            format: AudioFormat::PCM_16KHZ_MONO,
            language_hint: None,
            vocabulary_hints: Vec::new(),
            prompt_hint: None,
            vad: Some(VadConfig::default()),
            enable_second_pass: false,
            max_duration_ms: DEFAULT_MAX_SESSION_DURATION_MS,
            max_audio_bytes: DEFAULT_MAX_SESSION_AUDIO_BYTES,
        }
    }
}

impl VoiceSessionConfig {
    pub fn continuous() -> Self {
        Self {
            max_duration_ms: MAX_ALLOWED_SESSION_DURATION_MS,
            max_audio_bytes: usize::MAX,
            ..Self::default()
        }
    }

    pub fn validate(&self) -> Result<(), VoiceError> {
        self.format.validate()?;
        if self.max_duration_ms == 0 || self.max_duration_ms > MAX_ALLOWED_SESSION_DURATION_MS {
            return Err(VoiceError::InvalidConfig(format!(
                "max_duration_ms must be between 1 and {MAX_ALLOWED_SESSION_DURATION_MS}"
            )));
        }
        if self.max_audio_bytes < PCM16_BYTES_PER_SAMPLE {
            return Err(VoiceError::InvalidConfig(format!(
                "max_audio_bytes must be at least {PCM16_BYTES_PER_SAMPLE} bytes"
            )));
        }
        if let Some(language) = self.language_hint.as_deref() {
            if language.chars().any(char::is_control) {
                return Err(VoiceError::InvalidConfig(
                    "language_hint contains control characters".into(),
                ));
            }
            if language.trim().chars().count() > MAX_DICTATION_LANGUAGE_CHARS {
                return Err(VoiceError::InvalidConfig(format!(
                    "language_hint exceeds {MAX_DICTATION_LANGUAGE_CHARS} characters"
                )));
            }
        }
        if let Some(prompt) = self.prompt_hint.as_deref() {
            if prompt.chars().any(char::is_control) {
                return Err(VoiceError::InvalidConfig(
                    "prompt_hint contains control characters".into(),
                ));
            }
            if prompt.trim().chars().count() > MAX_DICTATION_PROMPT_CHARS {
                return Err(VoiceError::InvalidConfig(format!(
                    "prompt_hint exceeds {MAX_DICTATION_PROMPT_CHARS} characters"
                )));
            }
        }
        if self.vocabulary_hints.len() > MAX_VOCABULARY_HINTS {
            return Err(VoiceError::InvalidConfig(format!(
                "vocabulary_hints exceeds {MAX_VOCABULARY_HINTS} entries"
            )));
        }
        for hint in &self.vocabulary_hints {
            if hint.chars().any(char::is_control) {
                return Err(VoiceError::InvalidConfig(
                    "vocabulary_hints contains control characters".into(),
                ));
            }
            if hint.trim().chars().count() > MAX_VOCABULARY_HINT_CHARS {
                return Err(VoiceError::InvalidConfig(format!(
                    "vocabulary hint exceeds {MAX_VOCABULARY_HINT_CHARS} characters"
                )));
            }
        }
        if let Some(vad) = &self.vad {
            vad.validate()?;
        }
        Ok(())
    }

    /// Return trimmed, non-empty, deduplicated vocabulary hints preserving insertion order.
    pub fn normalized_vocabulary_hints(&self) -> Vec<String> {
        let mut out = Vec::new();
        for hint in &self.vocabulary_hints {
            let trimmed = hint.trim();
            if trimmed.is_empty() {
                continue;
            }
            if !out.iter().any(|existing: &String| existing == trimmed) {
                out.push(trimmed.to_owned());
            }
        }
        out
    }
}

/// Hardware/execution tier for a pluggable voice engine backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceBackendTier {
    /// Local GPU-accelerated quality tier (e.g. Candle + Qwen3-ASR Metal / optional dynamic CUDA).
    QualityGpu,
    /// Local CPU quality tier (e.g. Candle + Qwen3-ASR Q8_0 cross-platform CPU fallback).
    QualityCpu,
    /// Local CPU-optimized fast tier (e.g. ort + Apache-2.0 ONNX ASR).
    FastCpu,
    /// Remote cloud or authorized loopback STT endpoint.
    Remote,
}

/// Static capability declaration of a `VoiceEngine`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceEngineCapabilities {
    pub tier: VoiceBackendTier,
    pub streaming: bool,
    pub built_in_vad: bool,
    pub second_pass_refinement: bool,
    pub vocabulary_biasing: bool,
    pub on_demand_runtime: bool,
    pub max_audio_bytes: usize,
    pub max_duration_ms: u64,
}

impl VoiceEngineCapabilities {
    pub(super) fn local_stream(tier: VoiceBackendTier, second_pass_refinement: bool) -> Self {
        Self {
            tier,
            streaming: true,
            built_in_vad: false,
            second_pass_refinement,
            vocabulary_biasing: false,
            on_demand_runtime: true,
            max_duration_ms: MAX_ALLOWED_SESSION_DURATION_MS,
            max_audio_bytes: AudioFormat::PCM_16KHZ_MONO
                .samples_for_duration_ms(MAX_ALLOWED_SESSION_DURATION_MS)
                .saturating_mul(PCM16_BYTES_PER_SAMPLE),
        }
    }
}

/// Half-open utterance timestamp interval in milliseconds from session start.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UtteranceRangeMs {
    pub start_ms: u64,
    pub end_ms: u64,
}

impl UtteranceRangeMs {
    pub fn duration_ms(&self) -> u64 {
        self.end_ms.saturating_sub(self.start_ms)
    }
}

/// First-class event stream emitted by a `VoiceSession`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TranscriptEvent {
    /// Incremental hypothesis for the active utterance.
    /// `stable_prefix` must grow monotonically within an utterance until an `Endpoint`.
    Partial {
        stable_prefix: String,
        unstable_tail: String,
        seq: u64,
    },
    /// Completed utterance boundary detected by VAD or explicit flush.
    Endpoint {
        utterance_id: u64,
        text: String,
        refined: bool,
        range_ms: UtteranceRangeMs,
    },
    /// Final session transcript produced on `finish()`.
    Final { text: String, refined: bool },
    /// Terminal event emitted once when a session transitions to `Cancelled`.
    Cancelled,
}

impl TranscriptEvent {
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Final { .. } | Self::Cancelled)
    }
}

/// Lifecycle state of a `VoiceSession`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceSessionState {
    Active,
    Finishing,
    Finished,
    Failed,
    Cancelled,
}

/// Reusable session lifecycle state machine shared by streaming and batch sessions.
///
/// Enforces:
/// - Strict audio format, byte ceiling, and duration ceiling checks before mutation
/// - Monotonic `stable_prefix` convergence and sequential `seq` on `Partial` events
/// - Sequential `utterance_id` allocation and prefix reset on `Endpoint` events
/// - Idempotent `cancel()` with zero post-cancel emissions or commits
#[derive(Clone, Debug)]
pub struct VoiceSessionStateMachine {
    state: VoiceSessionState,
    format: AudioFormat,
    max_pcm_bytes: usize,
    max_duration_ms: u64,
    max_samples: usize,
    total_samples: usize,
    total_bytes: usize,
    next_partial_seq: u64,
    last_stable_prefix: String,
    latest_partial: Option<TranscriptEvent>,
    next_utterance_id: u64,
}

impl VoiceSessionStateMachine {
    pub fn new(
        format: AudioFormat,
        max_pcm_bytes: usize,
        max_duration_ms: u64,
    ) -> Result<Self, VoiceError> {
        format.validate()?;
        if max_pcm_bytes < PCM16_BYTES_PER_SAMPLE {
            return Err(VoiceError::InvalidConfig(
                "max_pcm_bytes must fit at least one PCM16 sample".into(),
            ));
        }
        if max_duration_ms == 0 || max_duration_ms > MAX_ALLOWED_SESSION_DURATION_MS {
            return Err(VoiceError::InvalidConfig(format!(
                "max_duration_ms must be between 1 and {MAX_ALLOWED_SESSION_DURATION_MS}"
            )));
        }
        Ok(Self {
            state: VoiceSessionState::Active,
            format,
            max_pcm_bytes,
            max_duration_ms,
            max_samples: format.samples_for_duration_ms(max_duration_ms),
            total_samples: 0,
            total_bytes: 0,
            next_partial_seq: 1,
            last_stable_prefix: String::new(),
            latest_partial: None,
            next_utterance_id: 1,
        })
    }

    pub fn state(&self) -> VoiceSessionState {
        self.state
    }

    pub fn format(&self) -> AudioFormat {
        self.format
    }

    pub fn total_samples(&self) -> usize {
        self.total_samples
    }

    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    pub fn total_duration_ms(&self) -> u64 {
        self.format.duration_ms_for_samples(self.total_samples)
    }

    pub fn max_pcm_bytes(&self) -> usize {
        self.max_pcm_bytes
    }

    pub fn latest_partial(&self) -> Option<TranscriptEvent> {
        if self.state == VoiceSessionState::Active {
            self.latest_partial.clone()
        } else {
            None
        }
    }

    /// Validate state, format, byte ceiling, and duration ceiling before accepting a chunk.
    /// Returns `Ok(true)` if non-empty audio was accounted, or `Ok(false)` for an empty chunk.
    pub fn accept_chunk(&mut self, chunk: &AudioChunk) -> Result<bool, VoiceError> {
        self.ensure_active()?;
        if chunk.format() != self.format {
            return Err(VoiceError::UnsupportedAudioFormat(format!(
                "Chunk format {:?} does not match session format {:?}",
                chunk.format(),
                self.format
            )));
        }
        if chunk.is_empty() {
            return Ok(false);
        }
        let attempted_bytes = self.total_bytes.saturating_add(chunk.byte_len());
        if attempted_bytes > self.max_pcm_bytes {
            return Err(VoiceError::BufferLimitExceeded {
                limit_bytes: self.max_pcm_bytes,
                attempted_bytes,
            });
        }
        let attempted_samples = self.total_samples.saturating_add(chunk.samples().len());
        if attempted_samples > self.max_samples {
            return Err(VoiceError::DurationLimitExceeded {
                limit_ms: self.max_duration_ms,
                attempted_ms: self.format.duration_ms_for_samples_ceil(attempted_samples),
            });
        }
        self.total_bytes = attempted_bytes;
        self.total_samples = attempted_samples;
        Ok(true)
    }

    /// Record and return a `TranscriptEvent::Partial`, enforcing monotonic `stable_prefix`.
    pub fn emit_partial(
        &mut self,
        stable_prefix: String,
        unstable_tail: String,
    ) -> Result<TranscriptEvent, VoiceError> {
        self.ensure_active()?;
        if !stable_prefix.starts_with(&self.last_stable_prefix) {
            return Err(VoiceError::InvalidState(
                "Partial stable_prefix must converge monotonically within an utterance".into(),
            ));
        }
        let seq = self.next_partial_seq;
        self.next_partial_seq = self.next_partial_seq.saturating_add(1);
        self.last_stable_prefix = stable_prefix.clone();
        let event = TranscriptEvent::Partial {
            stable_prefix,
            unstable_tail,
            seq,
        };
        self.latest_partial = Some(event.clone());
        Ok(event)
    }

    /// Record and return a `TranscriptEvent::Endpoint`, resetting the active utterance prefix.
    pub fn emit_endpoint(
        &mut self,
        text: String,
        refined: bool,
        range_ms: UtteranceRangeMs,
    ) -> Result<TranscriptEvent, VoiceError> {
        self.ensure_active()?;
        if range_ms.end_ms < range_ms.start_ms {
            return Err(VoiceError::InvalidState(
                "Endpoint range_ms.end_ms must be >= range_ms.start_ms".into(),
            ));
        }
        let utterance_id = self.next_utterance_id;
        self.next_utterance_id = self.next_utterance_id.saturating_add(1);
        self.last_stable_prefix.clear();
        self.latest_partial = None;
        Ok(TranscriptEvent::Endpoint {
            utterance_id,
            text,
            refined,
            range_ms,
        })
    }

    /// Transition `Active -> Finishing`. Fails closed if already cancelled or finished.
    pub fn begin_finish(&mut self) -> Result<(), VoiceError> {
        self.ensure_active()?;
        self.state = VoiceSessionState::Finishing;
        self.latest_partial = None;
        Ok(())
    }

    /// Transition `Finishing -> Finished` and produce `TranscriptEvent::Final`.
    pub fn complete_finish(
        &mut self,
        text: String,
        refined: bool,
    ) -> Result<TranscriptEvent, VoiceError> {
        match self.state {
            VoiceSessionState::Finishing => {
                self.state = VoiceSessionState::Finished;
                self.latest_partial = None;
                Ok(TranscriptEvent::Final { text, refined })
            }
            VoiceSessionState::Cancelled => Err(VoiceError::SessionCancelled),
            VoiceSessionState::Finished | VoiceSessionState::Failed => {
                Err(VoiceError::SessionFinished)
            }
            VoiceSessionState::Active => Err(VoiceError::InvalidState(
                "complete_finish called before begin_finish".into(),
            )),
        }
    }

    /// Converge an in-flight `Finishing` session into the terminal `Failed` state
    /// so subsequent `cancel()` calls return `None` instead of emitting a stale `Cancelled`.
    pub fn fail_finish(&mut self) {
        if self.state == VoiceSessionState::Finishing {
            self.state = VoiceSessionState::Failed;
            self.last_stable_prefix.clear();
            self.latest_partial = None;
        }
    }

    /// Idempotently cancel the session.
    ///
    /// Returns `Some(TranscriptEvent::Cancelled)` on the first transition to `Cancelled`,
    /// and `None` if already cancelled, finished, or failed.
    pub fn cancel(&mut self) -> Option<TranscriptEvent> {
        match self.state {
            VoiceSessionState::Active | VoiceSessionState::Finishing => {
                self.state = VoiceSessionState::Cancelled;
                self.last_stable_prefix.clear();
                self.latest_partial = None;
                Some(TranscriptEvent::Cancelled)
            }
            VoiceSessionState::Cancelled
            | VoiceSessionState::Finished
            | VoiceSessionState::Failed => None,
        }
    }

    pub fn ensure_active(&self) -> Result<(), VoiceError> {
        match self.state {
            VoiceSessionState::Active => Ok(()),
            VoiceSessionState::Cancelled => Err(VoiceError::SessionCancelled),
            VoiceSessionState::Finishing
            | VoiceSessionState::Finished
            | VoiceSessionState::Failed => Err(VoiceError::SessionFinished),
        }
    }
}

/// Pluggable speech recognition engine factory (local GPU, local CPU, or remote).
pub trait VoiceEngine: Send + Sync {
    /// Stable diagnostic identifier for this engine.
    fn engine_id(&self) -> &str;

    /// Declared backend tier and supported capabilities.
    fn capabilities(&self) -> VoiceEngineCapabilities;

    /// Start a new bounded voice transcription session.
    fn start_session(
        &self,
        config: VoiceSessionConfig,
    ) -> BoxFuture<'_, Result<Box<dyn VoiceSession>, VoiceError>>;
}

/// Active streaming or batch voice transcription session.
///
/// Implementations must guarantee Drop safety: dropping a session releases
/// buffered audio/resources cleanly without committing transcripts.
pub trait VoiceSession: Send {
    /// Current lifecycle state of this session.
    fn state(&self) -> VoiceSessionState;

    /// Explicitly notify the session that an external VAD driver (such as
    /// `StreamingVoiceCoordinator`) is attached and will invoke `on_speech_started()`
    /// whenever speech onset is confirmed.
    ///
    /// Sessions must not assume `VoiceSessionConfig::vad.is_some()` alone means a caller
    /// will drive `on_speech_started()`; only after this method is called should a session
    /// defer speech activation to external `on_speech_started()` notifications.
    fn set_external_vad_attached(&mut self) {}

    /// Notification from an attached external VAD driver when speech onset is confirmed.
    fn on_speech_started(&mut self) {}

    /// Optional notification that capture has stopped and remaining queued audio is only
    /// being drained for finalization (intermediate partial decodes should be skipped).
    fn set_finishing(&mut self) {}

    /// Push a validated 16 kHz mono PCM16 chunk and return any immediate
    /// `Partial` / `Endpoint` events emitted.
    fn push_audio(
        &mut self,
        chunk: AudioChunk,
    ) -> BoxFuture<'_, Result<Vec<TranscriptEvent>, VoiceError>>;

    /// Snapshot of the latest `Partial` event for the active utterance, if any.
    fn latest_partial(&self) -> Option<TranscriptEvent>;

    /// Explicitly trigger endpointing / utterance flush.
    fn flush_endpoint(&mut self) -> BoxFuture<'_, Result<Option<TranscriptEvent>, VoiceError>>;

    /// Finalize the session, applying second-pass refinement when enabled and supported,
    /// and return `TranscriptEvent::Final`.
    ///
    /// # Cancel safety
    ///
    /// This future is **not** cancel-safe for resuming: if a caller drops an in-flight
    /// `finish()` future (for example inside `tokio::select!`), buffered audio may already
    /// have been moved out and the session may remain in `VoiceSessionState::Finishing`.
    /// After dropping an unfinished `finish()` future, callers must invoke `cancel()` (or
    /// drop the session) rather than calling `push_audio()` or `finish()` again; `cancel()`
    /// cleanly transitions `Finishing -> Cancelled` and guarantees no transcript is committed.
    fn finish(&mut self) -> BoxFuture<'_, Result<TranscriptEvent, VoiceError>>;

    /// Idempotently cancel the session and release all buffered audio immediately.
    ///
    /// Returns `Some(TranscriptEvent::Cancelled)` on the first transition to `Cancelled`,
    /// and `None` on subsequent calls or if already `Finished`.
    fn cancel(&mut self) -> Option<TranscriptEvent>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dictation::vad::{EndpointEvent, EndpointTracker, EnergyVadDetector};

    fn silence_chunk(ms: u64, ts: Option<u64>) -> AudioChunk {
        let count = ((u64::from(VOICE_SAMPLE_RATE_HZ) * ms) / 1000) as usize;
        AudioChunk::pcm_16khz_mono(vec![0i16; count], ts).unwrap()
    }

    fn speech_chunk(ms: u64, amplitude: i16, ts: Option<u64>) -> AudioChunk {
        let count = ((u64::from(VOICE_SAMPLE_RATE_HZ) * ms) / 1000) as usize;
        let samples = (0..count)
            .map(|i| if i % 2 == 0 { amplitude } else { -amplitude })
            .collect();
        AudioChunk::pcm_16khz_mono(samples, ts).unwrap()
    }

    /// Minimal chunk-size-invariant harness composing `VoiceSessionStateMachine`
    /// and `EndpointTracker<EnergyVadDetector>`.
    struct VadDrivenSession {
        enable_second_pass: bool,
        lifecycle: VoiceSessionStateMachine,
        tracker: EndpointTracker<EnergyVadDetector>,
        utterances: Vec<String>,
        in_speech: bool,
        utterance_start_ms: u64,
    }

    impl VadDrivenSession {
        fn new(config: VoiceSessionConfig) -> Result<Self, VoiceError> {
            config.validate()?;
            let vad_cfg = config.vad.clone().unwrap_or_default();
            let detector = EnergyVadDetector::from_config(&vad_cfg)?;
            let tracker = EndpointTracker::new(vad_cfg, detector)?;
            let lifecycle = VoiceSessionStateMachine::new(
                config.format,
                config.max_audio_bytes,
                config.max_duration_ms,
            )?;
            Ok(Self {
                enable_second_pass: config.enable_second_pass,
                lifecycle,
                tracker,
                utterances: Vec::new(),
                in_speech: false,
                utterance_start_ms: 0,
            })
        }

        fn format_range(&self, range_ms: UtteranceRangeMs) -> (String, bool) {
            let raw = format!("{}..{}", range_ms.start_ms, range_ms.end_ms);
            if self.enable_second_pass {
                (format!("{raw}!"), true)
            } else {
                (raw, false)
            }
        }
    }

    impl Drop for VadDrivenSession {
        fn drop(&mut self) {
            let _ = self.cancel();
        }
    }

    impl VoiceSession for VadDrivenSession {
        fn state(&self) -> VoiceSessionState {
            self.lifecycle.state()
        }

        fn push_audio(
            &mut self,
            chunk: AudioChunk,
        ) -> BoxFuture<'_, Result<Vec<TranscriptEvent>, VoiceError>> {
            Box::pin(async move {
                if !self.lifecycle.accept_chunk(&chunk)? {
                    return Ok(Vec::new());
                }
                let mut out = Vec::new();
                for event in self.tracker.push_samples(chunk.samples()) {
                    match event {
                        EndpointEvent::SpeechStarted { start_ms } => {
                            self.in_speech = true;
                            self.utterance_start_ms = start_ms;
                        }
                        EndpointEvent::EndpointReached { range_ms, .. } => {
                            self.in_speech = false;
                            let (text, refined) = self.format_range(range_ms);
                            self.utterances.push(text.clone());
                            out.push(self.lifecycle.emit_endpoint(text, refined, range_ms)?);
                        }
                    }
                }
                if self.in_speech {
                    let prefix = format!("s:{}", self.utterance_start_ms);
                    let tail = format!("..{}", self.tracker.processed_duration_ms());
                    out.push(self.lifecycle.emit_partial(prefix, tail)?);
                }
                Ok(out)
            })
        }

        fn latest_partial(&self) -> Option<TranscriptEvent> {
            self.lifecycle.latest_partial()
        }

        fn flush_endpoint(&mut self) -> BoxFuture<'_, Result<Option<TranscriptEvent>, VoiceError>> {
            Box::pin(async move {
                self.lifecycle.ensure_active()?;
                let Some(EndpointEvent::EndpointReached { range_ms, .. }) = self.tracker.flush()
                else {
                    return Ok(None);
                };
                self.in_speech = false;
                let (text, refined) = self.format_range(range_ms);
                self.utterances.push(text.clone());
                Ok(Some(self.lifecycle.emit_endpoint(text, refined, range_ms)?))
            })
        }

        fn finish(&mut self) -> BoxFuture<'_, Result<TranscriptEvent, VoiceError>> {
            Box::pin(async move {
                self.lifecycle.ensure_active()?;
                if self.lifecycle.total_samples() == 0 {
                    return Err(VoiceError::EmptyAudio);
                }
                self.lifecycle.begin_finish()?;
                if let Some(EndpointEvent::EndpointReached { range_ms, .. }) = self.tracker.flush()
                {
                    let (text, _) = self.format_range(range_ms);
                    self.utterances.push(text);
                }
                self.in_speech = false;
                let combined = self.utterances.join(" ");
                let refined = self.enable_second_pass && !combined.is_empty();
                self.lifecycle.complete_finish(combined, refined)
            })
        }

        fn cancel(&mut self) -> Option<TranscriptEvent> {
            self.utterances.clear();
            self.in_speech = false;
            self.tracker.reset();
            self.lifecycle.cancel()
        }
    }

    #[test]
    fn state_machine_enforces_monotonic_partial_endpoint_reset_cancel_and_fail_finish() {
        let mut sm =
            VoiceSessionStateMachine::new(AudioFormat::PCM_16KHZ_MONO, 4096, 1000).unwrap();

        let p1 = sm.emit_partial(String::new(), "hello".into()).unwrap();
        let p2 = sm.emit_partial("hello".into(), "maka".into()).unwrap();
        let p3 = sm.emit_partial("hello maka".into(), "!".into()).unwrap();
        assert_eq!(
            p1,
            TranscriptEvent::Partial {
                stable_prefix: String::new(),
                unstable_tail: "hello".into(),
                seq: 1,
            }
        );
        assert_eq!(
            p2,
            TranscriptEvent::Partial {
                stable_prefix: "hello".into(),
                unstable_tail: "maka".into(),
                seq: 2,
            }
        );
        assert_eq!(sm.latest_partial(), Some(p3));

        // Regressing stable_prefix within an utterance fails closed.
        assert!(matches!(
            sm.emit_partial("hello".into(), "drift".into()),
            Err(VoiceError::InvalidState(_))
        ));

        // Endpoint increments utterance_id and resets stable_prefix for the next utterance.
        let ep = sm
            .emit_endpoint(
                "hello maka!".into(),
                true,
                UtteranceRangeMs {
                    start_ms: 0,
                    end_ms: 500,
                },
            )
            .unwrap();
        assert_eq!(
            ep,
            TranscriptEvent::Endpoint {
                utterance_id: 1,
                text: "hello maka!".into(),
                refined: true,
                range_ms: UtteranceRangeMs {
                    start_ms: 0,
                    end_ms: 500,
                },
            }
        );
        assert_eq!(sm.latest_partial(), None);
        sm.emit_partial("next".into(), String::new()).unwrap();

        // Normal finish -> Finished; cancel after finish is a no-op.
        sm.begin_finish().unwrap();
        assert_eq!(
            sm.complete_finish("hello maka! next".into(), true).unwrap(),
            TranscriptEvent::Final {
                text: "hello maka! next".into(),
                refined: true,
            }
        );
        assert_eq!(sm.state(), VoiceSessionState::Finished);
        assert_eq!(sm.cancel(), None);

        // Dropping an in-flight finish future leaves Finishing -> cancel() transitions cleanly.
        let mut finishing =
            VoiceSessionStateMachine::new(AudioFormat::PCM_16KHZ_MONO, 4096, 1000).unwrap();
        finishing.begin_finish().unwrap();
        assert_eq!(finishing.state(), VoiceSessionState::Finishing);
        assert_eq!(finishing.cancel(), Some(TranscriptEvent::Cancelled));
        assert_eq!(finishing.cancel(), None);
        assert_eq!(
            finishing.complete_finish("late".into(), false).unwrap_err(),
            VoiceError::SessionCancelled
        );

        // Failing finish converges to Failed and suppresses stale Cancelled events.
        let mut failed =
            VoiceSessionStateMachine::new(AudioFormat::PCM_16KHZ_MONO, 4096, 1000).unwrap();
        failed.begin_finish().unwrap();
        failed.fail_finish();
        assert_eq!(failed.state(), VoiceSessionState::Failed);
        assert_eq!(failed.cancel(), None);
        assert_eq!(
            failed.ensure_active().unwrap_err(),
            VoiceError::SessionFinished
        );
        assert_eq!(
            failed.complete_finish("late".into(), false).unwrap_err(),
            VoiceError::SessionFinished
        );
    }

    #[tokio::test]
    async fn streaming_session_with_vad_is_chunk_size_invariant_and_enforces_cancel() {
        let config = VoiceSessionConfig {
            enable_second_pass: true,
            vad: Some(VadConfig {
                frame_duration_ms: 20,
                speech_threshold: 0.05,
                min_speech_ms: 60,
                silence_hangover_ms: 200,
                max_utterance_ms: 5_000,
            }),
            ..Default::default()
        };

        // Construct the exact same PCM stream: 300 ms speech + 220 ms silence + 100 ms speech.
        let mut raw_stream = Vec::new();
        raw_stream.extend_from_slice(speech_chunk(300, 9_000, None).samples());
        raw_stream.extend_from_slice(silence_chunk(220, None).samples());
        raw_stream.extend_from_slice(speech_chunk(100, 9_000, None).samples());

        let mut finals = Vec::new();
        for chunk_samples in [1_600usize, 400usize] {
            let mut session = VadDrivenSession::new(config.clone()).unwrap();
            let mut endpoints = Vec::new();
            let mut last_prefix = String::new();
            for piece in raw_stream.chunks(chunk_samples) {
                let chunk = AudioChunk::pcm_16khz_mono(piece.to_vec(), None).unwrap();
                for event in session.push_audio(chunk).await.unwrap() {
                    match event {
                        TranscriptEvent::Partial { stable_prefix, .. } => {
                            assert!(stable_prefix.starts_with(&last_prefix));
                            last_prefix = stable_prefix;
                        }
                        TranscriptEvent::Endpoint { .. } => {
                            last_prefix.clear();
                            endpoints.push(event);
                        }
                        _ => {}
                    }
                }
            }
            assert_eq!(
                endpoints,
                vec![TranscriptEvent::Endpoint {
                    utterance_id: 1,
                    text: "0..500!".into(),
                    refined: true,
                    range_ms: UtteranceRangeMs {
                        start_ms: 0,
                        end_ms: 500,
                    },
                }]
            );
            finals.push(session.finish().await.unwrap());
        }
        assert_eq!(finals[0], finals[1]);
        assert_eq!(
            finals[0],
            TranscriptEvent::Final {
                text: "0..500! 520..620!".into(),
                refined: true,
            }
        );

        // Mid-speech cancel is idempotent and blocks all post-cancel operations.
        let mut cancelled = VadDrivenSession::new(config).unwrap();
        let partial = cancelled
            .push_audio(speech_chunk(100, 9_000, Some(0)))
            .await
            .unwrap();
        assert_eq!(partial.len(), 1);
        assert!(cancelled.latest_partial().is_some());
        assert_eq!(cancelled.cancel(), Some(TranscriptEvent::Cancelled));
        assert_eq!(cancelled.cancel(), None);
        assert_eq!(cancelled.latest_partial(), None);
        assert_eq!(
            cancelled
                .push_audio(speech_chunk(100, 9_000, Some(100)))
                .await
                .unwrap_err(),
            VoiceError::SessionCancelled
        );
        assert_eq!(
            cancelled
                .push_audio(AudioChunk::pcm_16khz_mono(Vec::new(), None).unwrap())
                .await
                .unwrap_err(),
            VoiceError::SessionCancelled
        );
        assert_eq!(
            cancelled.flush_endpoint().await.unwrap_err(),
            VoiceError::SessionCancelled
        );
        assert_eq!(
            cancelled.finish().await.unwrap_err(),
            VoiceError::SessionCancelled
        );
    }

    #[tokio::test]
    async fn streaming_empty_audio_long_silence_and_explicit_flush_boundaries() {
        let mut empty = VadDrivenSession::new(VoiceSessionConfig::default()).unwrap();
        assert!(
            empty
                .push_audio(AudioChunk::pcm_16khz_mono(Vec::new(), None).unwrap())
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(empty.finish().await.unwrap_err(), VoiceError::EmptyAudio);

        let mut silent = VadDrivenSession::new(VoiceSessionConfig::default()).unwrap();
        for i in 0..3 {
            assert!(
                silent
                    .push_audio(silence_chunk(1_000, Some(i * 1_000)))
                    .await
                    .unwrap()
                    .is_empty()
            );
        }
        assert_eq!(silent.flush_endpoint().await.unwrap(), None);
        assert_eq!(
            silent.finish().await.unwrap(),
            TranscriptEvent::Final {
                text: String::new(),
                refined: false,
            }
        );

        let mut manual_flush = VadDrivenSession::new(VoiceSessionConfig::default()).unwrap();
        let _ = manual_flush
            .push_audio(speech_chunk(100, 9_000, Some(0)))
            .await
            .unwrap();
        assert_eq!(
            manual_flush.flush_endpoint().await.unwrap(),
            Some(TranscriptEvent::Endpoint {
                utterance_id: 1,
                text: "0..100".into(),
                refined: false,
                range_ms: UtteranceRangeMs {
                    start_ms: 0,
                    end_ms: 100,
                },
            })
        );
        assert_eq!(manual_flush.flush_endpoint().await.unwrap(), None);
    }

    #[test]
    fn audio_format_chunk_config_and_budget_boundaries() {
        assert!(matches!(
            AudioChunk::new(
                AudioFormat {
                    sample_rate_hz: 44_100,
                    channels: 1,
                    bits_per_sample: 16,
                },
                vec![0; 160],
                None,
            ),
            Err(VoiceError::UnsupportedAudioFormat(_))
        ));
        assert!(matches!(
            AudioChunk::new(
                AudioFormat {
                    sample_rate_hz: 16_000,
                    channels: 2,
                    bits_per_sample: 16,
                },
                vec![0; 160],
                None,
            ),
            Err(VoiceError::UnsupportedAudioFormat(_))
        ));
        assert!(matches!(
            AudioChunk::new(
                AudioFormat {
                    sample_rate_hz: 16_000,
                    channels: 1,
                    bits_per_sample: 8,
                },
                vec![0; 160],
                None,
            ),
            Err(VoiceError::UnsupportedAudioFormat(_))
        ));
        assert!(matches!(
            AudioChunk::from_pcm16_le_bytes(AudioFormat::PCM_16KHZ_MONO, &[1, 2, 3], None),
            Err(VoiceError::InvalidAudio(_))
        ));
        assert!(matches!(
            AudioChunk::pcm_16khz_mono(vec![0; DEFAULT_MAX_CHUNK_SAMPLES + 1], None),
            Err(VoiceError::BufferLimitExceeded { .. })
        ));

        // VoiceSessionConfig is decoupled from remote WAV ceilings (64 MiB local budget is valid).
        assert!(
            VoiceSessionConfig {
                max_audio_bytes: 64 * 1024 * 1024,
                ..Default::default()
            }
            .validate()
            .is_ok()
        );
        assert!(matches!(
            VoiceSessionConfig {
                max_audio_bytes: 1,
                ..Default::default()
            }
            .validate(),
            Err(VoiceError::InvalidConfig(_))
        ));
        assert!(matches!(
            VoiceSessionConfig {
                max_duration_ms: 0,
                ..Default::default()
            }
            .validate(),
            Err(VoiceError::InvalidConfig(_))
        ));
        assert!(matches!(
            VoiceSessionConfig {
                vocabulary_hints: vec!["ok".into(), "bad\nword".into()],
                ..Default::default()
            }
            .validate(),
            Err(VoiceError::InvalidConfig(_))
        ));
        assert!(matches!(
            VoiceSessionConfig {
                vocabulary_hints: vec!["term".into(); MAX_VOCABULARY_HINTS + 1],
                ..Default::default()
            }
            .validate(),
            Err(VoiceError::InvalidConfig(_))
        ));

        let raw_samples = [0i16, 1234, -5678, i16::MAX, i16::MIN];
        let mut le_bytes = Vec::new();
        for s in raw_samples {
            le_bytes.extend_from_slice(&s.to_le_bytes());
        }
        let chunk =
            AudioChunk::from_pcm16_le_bytes(AudioFormat::PCM_16KHZ_MONO, &le_bytes, Some(42))
                .unwrap();
        assert_eq!(chunk.samples(), &raw_samples);
        assert_eq!(chunk.timestamp_ms(), Some(42));

        let chunk_40ms = speech_chunk(40, 2_000, None); // 640 samples = 1280 bytes
        let mut tight_sm =
            VoiceSessionStateMachine::new(AudioFormat::PCM_16KHZ_MONO, 1000, 1000).unwrap();
        assert!(matches!(
            tight_sm.accept_chunk(&chunk_40ms),
            Err(VoiceError::BufferLimitExceeded {
                limit_bytes: 1000,
                attempted_bytes: 1280,
            })
        ));
        assert_eq!(tight_sm.total_bytes(), 0);

        let mut short_sm =
            VoiceSessionStateMachine::new(AudioFormat::PCM_16KHZ_MONO, 64_000, 30).unwrap();
        assert!(matches!(
            short_sm.accept_chunk(&chunk_40ms),
            Err(VoiceError::DurationLimitExceeded {
                limit_ms: 30,
                attempted_ms: 40,
            })
        ));
        assert_eq!(short_sm.total_samples(), 0);
    }
}
