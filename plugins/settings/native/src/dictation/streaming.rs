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

use super::vad::VadConfig;
use super::{OPENAI_MAX_WAV_BYTES, TranscriptionError};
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
pub const WAV_HEADER_BYTES: usize = 44;

/// Maximum samples permitted in a single `AudioChunk` (10 seconds @ 16 kHz)
/// to bound per-push allocation spikes.
pub const DEFAULT_MAX_CHUNK_SAMPLES: usize = (VOICE_SAMPLE_RATE_HZ as usize) * 10;
pub const DEFAULT_MAX_CHUNK_BYTES: usize = DEFAULT_MAX_CHUNK_SAMPLES * PCM16_BYTES_PER_SAMPLE;

/// Default maximum recording duration per session (120 seconds, matching workbench PCM capture).
pub const DEFAULT_MAX_SESSION_DURATION_MS: u64 = 120_000;
/// Hard ceiling for configurable session duration (10 minutes).
pub const MAX_ALLOWED_SESSION_DURATION_MS: u64 = 600_000;
/// Hard ceiling for buffered audio bytes per session (25 MiB).
pub const MAX_SESSION_AUDIO_BYTES: usize = OPENAI_MAX_WAV_BYTES;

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
    /// Hard ceiling on total buffered audio bytes (including WAV framing for batch backends).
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
            max_audio_bytes: MAX_SESSION_AUDIO_BYTES,
        }
    }
}

impl VoiceSessionConfig {
    pub fn validate(&self) -> Result<(), VoiceError> {
        self.format.validate()?;
        if self.max_duration_ms == 0 || self.max_duration_ms > MAX_ALLOWED_SESSION_DURATION_MS {
            return Err(VoiceError::InvalidConfig(format!(
                "max_duration_ms must be between 1 and {MAX_ALLOWED_SESSION_DURATION_MS}"
            )));
        }
        let min_audio_bytes = WAV_HEADER_BYTES + PCM16_BYTES_PER_SAMPLE;
        if self.max_audio_bytes < min_audio_bytes || self.max_audio_bytes > MAX_SESSION_AUDIO_BYTES
        {
            return Err(VoiceError::InvalidConfig(format!(
                "max_audio_bytes must be between {min_audio_bytes} and {MAX_SESSION_AUDIO_BYTES}"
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

    /// Deterministic in-memory streaming session proving end-to-end integration of
    /// `VoiceSessionStateMachine` + `EndpointTracker<EnergyVadDetector>`.
    struct MockStreamingEngine {
        tokens: Vec<String>,
    }

    impl VoiceEngine for MockStreamingEngine {
        fn engine_id(&self) -> &str {
            "mock_streaming_engine"
        }

        fn capabilities(&self) -> VoiceEngineCapabilities {
            VoiceEngineCapabilities {
                tier: VoiceBackendTier::QualityGpu,
                streaming: true,
                built_in_vad: true,
                second_pass_refinement: true,
                vocabulary_biasing: true,
                on_demand_runtime: true,
                max_audio_bytes: MAX_SESSION_AUDIO_BYTES,
                max_duration_ms: DEFAULT_MAX_SESSION_DURATION_MS,
            }
        }

        fn start_session(
            &self,
            config: VoiceSessionConfig,
        ) -> BoxFuture<'_, Result<Box<dyn VoiceSession>, VoiceError>> {
            let tokens = self.tokens.clone();
            Box::pin(async move {
                config.validate()?;
                let vad_cfg = config.vad.clone().unwrap_or_default();
                let detector = EnergyVadDetector::from_config(&vad_cfg)?;
                let tracker = EndpointTracker::new(vad_cfg, detector)?;
                let lifecycle = VoiceSessionStateMachine::new(
                    config.format,
                    config.max_audio_bytes,
                    config.max_duration_ms,
                )?;
                Ok(Box::new(MockStreamingSession {
                    config,
                    lifecycle,
                    tracker,
                    tokens,
                    token_cursor: 0,
                    active_stable: Vec::new(),
                    active_unstable: None,
                    committed_utterances: Vec::new(),
                    in_speech: false,
                }) as Box<dyn VoiceSession>)
            })
        }
    }

    struct MockStreamingSession {
        config: VoiceSessionConfig,
        lifecycle: VoiceSessionStateMachine,
        tracker: EndpointTracker<EnergyVadDetector>,
        tokens: Vec<String>,
        token_cursor: usize,
        active_stable: Vec<String>,
        active_unstable: Option<String>,
        committed_utterances: Vec<String>,
        in_speech: bool,
    }

    impl MockStreamingSession {
        fn current_utterance_text(&self) -> String {
            let mut parts = self.active_stable.clone();
            if let Some(tail) = &self.active_unstable {
                parts.push(tail.clone());
            }
            parts.join(" ")
        }

        fn refine_text(&self, raw: &str) -> (String, bool) {
            if self.config.enable_second_pass && !raw.is_empty() {
                (format!("{raw}."), true)
            } else {
                (raw.to_owned(), false)
            }
        }
    }

    impl Drop for MockStreamingSession {
        fn drop(&mut self) {
            let _ = self.cancel();
        }
    }

    impl VoiceSession for MockStreamingSession {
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
                let vad_events = self.tracker.push_samples(chunk.samples());
                let mut out = Vec::new();
                let mut endpoint_hit = false;

                for event in vad_events {
                    match event {
                        EndpointEvent::SpeechStarted { .. } => {
                            self.in_speech = true;
                        }
                        EndpointEvent::EndpointReached { range_ms, .. } => {
                            endpoint_hit = true;
                            self.in_speech = false;
                            let raw = self.current_utterance_text();
                            let (text, refined) = self.refine_text(&raw);
                            if !text.is_empty() {
                                self.committed_utterances.push(text.clone());
                            }
                            self.active_stable.clear();
                            self.active_unstable = None;
                            out.push(self.lifecycle.emit_endpoint(text, refined, range_ms)?);
                        }
                    }
                }

                if self.in_speech && !endpoint_hit {
                    if let Some(prev_unstable) = self.active_unstable.take() {
                        self.active_stable.push(prev_unstable);
                    }
                    if let Some(next_token) = self.tokens.get(self.token_cursor).cloned() {
                        self.token_cursor += 1;
                        self.active_unstable = Some(next_token);
                    }
                    let stable_prefix = self.active_stable.join(" ");
                    let unstable_tail = self.active_unstable.clone().unwrap_or_default();
                    if !stable_prefix.is_empty() || !unstable_tail.is_empty() {
                        out.push(self.lifecycle.emit_partial(stable_prefix, unstable_tail)?);
                    }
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
                let raw = self.current_utterance_text();
                let (text, refined) = self.refine_text(&raw);
                if !text.is_empty() {
                    self.committed_utterances.push(text.clone());
                }
                self.active_stable.clear();
                self.active_unstable = None;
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
                if self.tracker.flush().is_some() || !self.current_utterance_text().is_empty() {
                    let raw = self.current_utterance_text();
                    let (text, _) = self.refine_text(&raw);
                    if !text.is_empty() {
                        self.committed_utterances.push(text);
                    }
                }
                self.active_stable.clear();
                self.active_unstable = None;
                self.in_speech = false;

                let combined = self.committed_utterances.join(" ");
                let refined = self.config.enable_second_pass && !combined.is_empty();
                self.lifecycle.complete_finish(combined, refined)
            })
        }

        fn cancel(&mut self) -> Option<TranscriptEvent> {
            self.active_stable.clear();
            self.active_unstable = None;
            self.committed_utterances.clear();
            self.in_speech = false;
            self.tracker.reset();
            self.lifecycle.cancel()
        }
    }

    #[tokio::test]
    async fn streaming_multi_chunk_partial_convergence_vad_endpoint_and_final_refinement() {
        let engine = MockStreamingEngine {
            tokens: vec![
                "hello".into(),
                "maka".into(),
                "native".into(),
                "voice".into(),
            ],
        };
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

        let mut session = engine.start_session(config).await.unwrap();
        assert_eq!(session.state(), VoiceSessionState::Active);

        // Chunk 1..3: speech produces monotonically converging Partial events.
        let e1 = session
            .push_audio(speech_chunk(100, 9_000, Some(0)))
            .await
            .unwrap();
        assert_eq!(
            e1,
            vec![TranscriptEvent::Partial {
                stable_prefix: String::new(),
                unstable_tail: "hello".into(),
                seq: 1,
            }]
        );

        let e2 = session
            .push_audio(speech_chunk(100, 9_000, Some(100)))
            .await
            .unwrap();
        assert_eq!(
            e2,
            vec![TranscriptEvent::Partial {
                stable_prefix: "hello".into(),
                unstable_tail: "maka".into(),
                seq: 2,
            }]
        );

        let e3 = session
            .push_audio(speech_chunk(100, 9_000, Some(200)))
            .await
            .unwrap();
        assert_eq!(
            e3,
            vec![TranscriptEvent::Partial {
                stable_prefix: "hello maka".into(),
                unstable_tail: "native".into(),
                seq: 3,
            }]
        );
        assert_eq!(session.latest_partial(), e3.last().cloned());

        // Trailing silence >= 200 ms triggers VAD Endpoint for utterance 1.
        let ep1 = session
            .push_audio(silence_chunk(220, Some(300)))
            .await
            .unwrap();
        assert_eq!(
            ep1,
            vec![TranscriptEvent::Endpoint {
                utterance_id: 1,
                text: "hello maka native.".into(),
                refined: true,
                range_ms: UtteranceRangeMs {
                    start_ms: 0,
                    end_ms: 500,
                },
            }]
        );
        assert_eq!(session.latest_partial(), None);

        // Second utterance starts fresh and finalizes via finish().
        let e4 = session
            .push_audio(speech_chunk(100, 9_000, Some(520)))
            .await
            .unwrap();
        assert_eq!(
            e4,
            vec![TranscriptEvent::Partial {
                stable_prefix: String::new(),
                unstable_tail: "voice".into(),
                seq: 4,
            }]
        );

        let final_event = session.finish().await.unwrap();
        assert_eq!(
            final_event,
            TranscriptEvent::Final {
                text: "hello maka native. voice.".into(),
                refined: true,
            }
        );
        assert_eq!(session.state(), VoiceSessionState::Finished);
        assert_eq!(session.latest_partial(), None);
        // Cancel after finish is a safe no-op.
        assert_eq!(session.cancel(), None);
        assert_eq!(session.state(), VoiceSessionState::Finished);
    }

    #[tokio::test]
    async fn cancel_is_idempotent_mid_speech_and_leaks_zero_events_afterward() {
        let engine = MockStreamingEngine {
            tokens: vec!["partial".into(), "secret".into()],
        };
        let mut session = engine
            .start_session(VoiceSessionConfig::default())
            .await
            .unwrap();

        let partial = session
            .push_audio(speech_chunk(100, 9_000, Some(0)))
            .await
            .unwrap();
        assert_eq!(partial.len(), 1);
        assert!(session.latest_partial().is_some());

        // First cancel emits Cancelled and clears partial snapshot.
        assert_eq!(session.cancel(), Some(TranscriptEvent::Cancelled));
        assert_eq!(session.state(), VoiceSessionState::Cancelled);
        assert_eq!(session.latest_partial(), None);

        // Subsequent cancels are strictly idempotent (no duplicate events).
        assert_eq!(session.cancel(), None);
        assert_eq!(session.cancel(), None);

        // Post-cancel operations fail closed with SessionCancelled.
        assert_eq!(
            session
                .push_audio(speech_chunk(100, 9_000, Some(100)))
                .await
                .unwrap_err(),
            VoiceError::SessionCancelled
        );
        assert_eq!(
            session
                .push_audio(AudioChunk::pcm_16khz_mono(Vec::new(), None).unwrap())
                .await
                .unwrap_err(),
            VoiceError::SessionCancelled
        );
        assert_eq!(
            session.flush_endpoint().await.unwrap_err(),
            VoiceError::SessionCancelled
        );
        assert_eq!(
            session.finish().await.unwrap_err(),
            VoiceError::SessionCancelled
        );
    }

    #[test]
    fn audio_format_chunk_and_state_machine_enforce_boundaries() {
        // Invalid sample rate / channels / bit depth.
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

        // Odd PCM16 byte slice and oversized single chunk.
        assert!(matches!(
            AudioChunk::from_pcm16_le_bytes(AudioFormat::PCM_16KHZ_MONO, &[1, 2, 3], None),
            Err(VoiceError::InvalidAudio(_))
        ));
        assert!(matches!(
            AudioChunk::pcm_16khz_mono(vec![0; DEFAULT_MAX_CHUNK_SAMPLES + 1], None),
            Err(VoiceError::BufferLimitExceeded { .. })
        ));

        // Monotonic stable_prefix regression is rejected by state machine.
        let mut sm =
            VoiceSessionStateMachine::new(AudioFormat::PCM_16KHZ_MONO, 4096, 1000).unwrap();
        sm.emit_partial("hello world".into(), "!".into()).unwrap();
        assert!(matches!(
            sm.emit_partial("hello".into(), "there".into()),
            Err(VoiceError::InvalidState(_))
        ));

        // Buffer ceiling & duration ceiling reject without mutating counters.
        let chunk_40ms = speech_chunk(40, 2_000, None); // 640 samples = 1280 bytes
        assert!(sm.accept_chunk(&chunk_40ms).unwrap());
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

    #[tokio::test]
    async fn streaming_long_silence_and_empty_audio_boundaries() {
        let engine = MockStreamingEngine {
            tokens: vec!["ignored".into()],
        };

        // Empty session fails closed on finish() with EmptyAudio.
        let mut empty_session = engine
            .start_session(VoiceSessionConfig::default())
            .await
            .unwrap();
        let empty_chunk = AudioChunk::pcm_16khz_mono(Vec::new(), None).unwrap();
        assert!(
            empty_session
                .push_audio(empty_chunk)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            empty_session.finish().await.unwrap_err(),
            VoiceError::EmptyAudio
        );

        // 3 seconds of silence produces zero partial/endpoint events and empty Final.
        let mut silent_session = engine
            .start_session(VoiceSessionConfig::default())
            .await
            .unwrap();
        for i in 0..3 {
            let ev = silent_session
                .push_audio(silence_chunk(1_000, Some(i * 1_000)))
                .await
                .unwrap();
            assert!(ev.is_empty());
        }
        assert_eq!(
            silent_session.finish().await.unwrap(),
            TranscriptEvent::Final {
                text: String::new(),
                refined: false,
            }
        );
    }

    #[test]
    fn voice_session_config_validation_and_pcm16_le_bytes_roundtrip() {
        assert!(VoiceSessionConfig::default().validate().is_ok());

        let bad_ctrl = VoiceSessionConfig {
            vocabulary_hints: vec!["ok".into(), "bad\nword".into()],
            ..Default::default()
        };
        assert!(matches!(
            bad_ctrl.validate(),
            Err(VoiceError::InvalidConfig(_))
        ));

        let too_many_hints = VoiceSessionConfig {
            vocabulary_hints: vec!["term".into(); MAX_VOCABULARY_HINTS + 1],
            ..Default::default()
        };
        assert!(matches!(
            too_many_hints.validate(),
            Err(VoiceError::InvalidConfig(_))
        ));

        let too_small_bytes = VoiceSessionConfig {
            max_audio_bytes: WAV_HEADER_BYTES,
            ..Default::default()
        };
        assert!(matches!(
            too_small_bytes.validate(),
            Err(VoiceError::InvalidConfig(_))
        ));

        let zero_duration = VoiceSessionConfig {
            max_duration_ms: 0,
            ..Default::default()
        };
        assert!(matches!(
            zero_duration.validate(),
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
        assert_eq!(chunk.byte_len(), raw_samples.len() * 2);
        assert_eq!(chunk.timestamp_ms(), Some(42));
    }

    #[tokio::test]
    async fn streaming_continuous_speech_forces_endpoint_split_and_explicit_flush() {
        let engine = MockStreamingEngine {
            tokens: vec!["one".into(), "two".into(), "three".into(), "four".into()],
        };
        let config = VoiceSessionConfig {
            vad: Some(VadConfig {
                frame_duration_ms: 20,
                speech_threshold: 0.05,
                min_speech_ms: 40,
                silence_hangover_ms: 200,
                max_utterance_ms: 200,
            }),
            ..Default::default()
        };

        let mut session = engine.start_session(config).await.unwrap();
        // 100 ms speech -> Partial ("one"), then another 100 ms -> hits 200 ms max_utterance_ms -> Endpoint 1.
        let p1 = session
            .push_audio(speech_chunk(100, 9_000, Some(0)))
            .await
            .unwrap();
        assert!(matches!(
            p1.as_slice(),
            [TranscriptEvent::Partial { seq: 1, .. }]
        ));

        let ep1 = session
            .push_audio(speech_chunk(100, 9_000, Some(100)))
            .await
            .unwrap();
        assert_eq!(
            ep1,
            vec![TranscriptEvent::Endpoint {
                utterance_id: 1,
                text: "one".into(),
                refined: false,
                range_ms: UtteranceRangeMs {
                    start_ms: 0,
                    end_ms: 200,
                },
            }]
        );

        // New speech followed by explicit flush_endpoint() emits Endpoint 2.
        let _ = session
            .push_audio(speech_chunk(100, 9_000, Some(200)))
            .await
            .unwrap();
        let flushed = session.flush_endpoint().await.unwrap();
        assert_eq!(
            flushed,
            Some(TranscriptEvent::Endpoint {
                utterance_id: 2,
                text: "two".into(),
                refined: false,
                range_ms: UtteranceRangeMs {
                    start_ms: 200,
                    end_ms: 300,
                },
            })
        );
        // Second explicit flush with no active speech is None.
        assert_eq!(session.flush_endpoint().await.unwrap(), None);
    }

    #[test]
    fn state_machine_fail_finish_converges_to_failed_and_suppresses_stale_cancel() {
        let mut sm =
            VoiceSessionStateMachine::new(AudioFormat::PCM_16KHZ_MONO, 4096, 1000).unwrap();
        sm.begin_finish().unwrap();
        assert_eq!(sm.state(), VoiceSessionState::Finishing);

        sm.fail_finish();
        assert_eq!(sm.state(), VoiceSessionState::Failed);
        assert_eq!(sm.cancel(), None);
        assert_eq!(sm.state(), VoiceSessionState::Failed);
        assert_eq!(sm.ensure_active().unwrap_err(), VoiceError::SessionFinished);
        assert_eq!(
            sm.complete_finish("late".into(), false).unwrap_err(),
            VoiceError::SessionFinished
        );
    }
}
