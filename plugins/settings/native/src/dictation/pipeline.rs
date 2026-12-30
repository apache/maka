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

//! Streaming dictation session coordinator wiring arbitrary-size PCM16 audio chunks
//! into pluggable `VadDetector` + `EndpointTracker` + `VoiceEngine`/`VoiceSession`.
//!
//! Guarantees:
//! - Single-actor serialized event ordering (`SequencedVoiceEvent::seq` strictly monotonic)
//! - Bounded command and event channels for explicit backpressure, paired with a dedicated
//!   non-blocking terminal delivery channel carrying an optional final `VadEndpoint` plus
//!   the unique terminal event (`Final` / `Cancelled` / `Failed`) so slow consumers never
//!   deadlock `finish()`/`cancel()` even with VAD enabled and never lose terminal events
//! - Atomic terminal commitment ensuring `finish()` return value, `coordinator.state()`,
//!   and the terminal event stream are 100% consistent under concurrent cancellation
//! - Dedicated single-owner off-executor `VadWorker` running asset verification, dynamic
//!   runtime/model loading, and ordered chunk VAD inference off Tokio worker threads
//! - Exact sample-index VAD boundary slicing for `streaming && !built_in_vad` engines so
//!   multi-utterance chunks stay strictly chunk-size invariant without millisecond rounding drift
//! - Zero regression to existing single-shot dictation (`execute_transcription()`)

use super::ResolvedEndpoint;
use super::assets::VoiceAssetManager;
use super::batch_adapter::BatchTranscriberEngine;
use super::silero_vad::{
    ActiveVadInfo, DEFAULT_SILERO_SPEECH_THRESHOLD, VadSelectionPolicy, resolve_vad_detector,
};
use super::streaming::{
    AudioChunk, AudioFormat, PCM16_BYTES_PER_SAMPLE, TranscriptEvent, UtteranceRangeMs,
    VoiceBackendTier, VoiceEngine, VoiceEngineCapabilities, VoiceError, VoiceSession,
    VoiceSessionConfig, VoiceSessionState,
};
use super::vad::{EndpointReason, EndpointTracker, SampleEndpointEvent, VadDetector};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

pub const DEFAULT_EVENT_CHANNEL_CAPACITY: usize = 64;
pub const MAX_EVENT_CHANNEL_CAPACITY: usize = 4096;
pub const DEFAULT_COMMAND_CHANNEL_CAPACITY: usize = 64;
pub const MAX_COMMAND_CHANNEL_CAPACITY: usize = 1024;

/// Configuration for a coordinated streaming voice session.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamingPipelineConfig {
    /// Underlying streaming/batch voice session configuration.
    pub session: VoiceSessionConfig,
    /// Selection policy for the session's VAD backend (default: prefer Silero, degrade to Energy).
    pub vad_policy: VadSelectionPolicy,
    /// Optional Silero VAD speech probability threshold (defaults to `0.5`).
    pub silero_threshold: Option<f32>,
    /// Bounded capacity of the outbound `SequencedVoiceEvent` channel.
    pub event_channel_capacity: usize,
    /// Bounded capacity of the inbound coordinator command channel.
    pub command_channel_capacity: usize,
}

impl Default for StreamingPipelineConfig {
    fn default() -> Self {
        Self {
            session: VoiceSessionConfig::default(),
            vad_policy: VadSelectionPolicy::AutoPreferSilero,
            silero_threshold: Some(DEFAULT_SILERO_SPEECH_THRESHOLD),
            event_channel_capacity: DEFAULT_EVENT_CHANNEL_CAPACITY,
            command_channel_capacity: DEFAULT_COMMAND_CHANNEL_CAPACITY,
        }
    }
}

impl StreamingPipelineConfig {
    pub fn validate(&self) -> Result<(), VoiceError> {
        self.session.validate()?;
        if self.event_channel_capacity == 0
            || self.event_channel_capacity > MAX_EVENT_CHANNEL_CAPACITY
        {
            return Err(VoiceError::InvalidConfig(format!(
                "event_channel_capacity must be between 1 and {MAX_EVENT_CHANNEL_CAPACITY}"
            )));
        }
        if self.command_channel_capacity == 0
            || self.command_channel_capacity > MAX_COMMAND_CHANNEL_CAPACITY
        {
            return Err(VoiceError::InvalidConfig(format!(
                "command_channel_capacity must be between 1 and {MAX_COMMAND_CHANNEL_CAPACITY}"
            )));
        }
        if let Some(threshold) = self.silero_threshold
            && (!threshold.is_finite() || !(0.0..=1.0).contains(&threshold))
        {
            return Err(VoiceError::InvalidConfig(
                "silero_threshold must be finite and within [0.0, 1.0]".into(),
            ));
        }
        Ok(())
    }
}

/// Ordered envelope emitted by `StreamingVoiceCoordinator`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SequencedVoiceEvent {
    /// Strictly monotonic 1-based sequence number across the lifetime of the session.
    pub seq: u64,
    pub event: StreamingVoiceEvent,
}

/// Events produced by the streaming dictation pipeline.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StreamingVoiceEvent {
    /// Emitted once as the first event (`seq == 1`) reporting active engine and VAD backend.
    SessionStarted {
        engine_id: String,
        tier: VoiceBackendTier,
        vad: Option<ActiveVadInfo>,
    },
    /// Confirmed speech onset from the active VAD + `EndpointTracker`.
    SpeechStarted { start_ms: u64 },
    /// Utterance boundary detected by the active VAD + `EndpointTracker`.
    VadEndpoint {
        range_ms: UtteranceRangeMs,
        reason: EndpointReason,
    },
    /// First-class transcription event (`Partial` / `Endpoint` / `Final` / `Cancelled`).
    Transcript(TranscriptEvent),
    /// Terminal error notification emitted when the session fails.
    Failed { code: String, message: String },
}

impl StreamingVoiceEvent {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Failed { .. }
                | Self::Transcript(TranscriptEvent::Final { .. } | TranscriptEvent::Cancelled)
        )
    }
}

/// Cloneable handle that cancels a running `StreamingVoiceCoordinator` from any task,
/// including while `finish()` is awaiting an in-flight transcription request.
#[derive(Clone, Debug)]
pub struct VoiceCancellationHandle {
    token: CancellationToken,
}

impl VoiceCancellationHandle {
    pub fn cancel(&self) {
        self.token.cancel();
    }

    pub fn is_cancelled(&self) -> bool {
        self.token.is_cancelled()
    }
}

/// Receiver half of the bounded, strictly ordered streaming voice event stream.
///
/// Drains all buffered non-terminal events from the bounded `mpsc` queue first, then
/// yields the optional final `VadEndpoint` and guaranteed terminal event (`Final`,
/// `Cancelled`, or `Failed`) in exact sequence order once the coordinator exits.
pub struct StreamingEventReceiver {
    rx: mpsc::Receiver<SequencedVoiceEvent>,
    terminal_rx: Option<oneshot::Receiver<Vec<SequencedVoiceEvent>>>,
    terminal_tail: VecDeque<SequencedVoiceEvent>,
    rx_closed: bool,
}

impl StreamingEventReceiver {
    pub async fn recv(&mut self) -> Option<SequencedVoiceEvent> {
        if !self.rx_closed {
            if let Some(ev) = self.rx.recv().await {
                return Some(ev);
            }
            self.rx_closed = true;
        }
        if let Some(ev) = self.terminal_tail.pop_front() {
            return Some(ev);
        }
        if let Some(term_rx) = self.terminal_rx.take()
            && let Ok(tail) = term_rx.await
        {
            self.terminal_tail.extend(tail);
            return self.terminal_tail.pop_front();
        }
        None
    }

    pub fn try_recv(&mut self) -> Result<SequencedVoiceEvent, mpsc::error::TryRecvError> {
        if !self.rx_closed {
            match self.rx.try_recv() {
                Ok(ev) => return Ok(ev),
                Err(mpsc::error::TryRecvError::Empty) => {
                    return Err(mpsc::error::TryRecvError::Empty);
                }
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    self.rx_closed = true;
                }
            }
        }
        if let Some(ev) = self.terminal_tail.pop_front() {
            return Ok(ev);
        }
        if let Some(mut term_rx) = self.terminal_rx.take() {
            match term_rx.try_recv() {
                Ok(tail) => {
                    self.terminal_tail.extend(tail);
                    if let Some(ev) = self.terminal_tail.pop_front() {
                        return Ok(ev);
                    }
                }
                Err(oneshot::error::TryRecvError::Empty) => {
                    self.terminal_rx = Some(term_rx);
                    return Err(mpsc::error::TryRecvError::Empty);
                }
                Err(oneshot::error::TryRecvError::Closed) => {}
            }
        }
        Err(mpsc::error::TryRecvError::Disconnected)
    }

    /// Drain all remaining events (including the terminal tail) until the stream completes.
    pub async fn collect_all(mut self) -> Vec<SequencedVoiceEvent> {
        let mut events = Vec::new();
        while let Some(ev) = self.recv().await {
            events.push(ev);
        }
        events
    }
}

enum CoordinatorCommand {
    PushAudio {
        chunk: AudioChunk,
        reply: oneshot::Sender<Result<(), VoiceError>>,
    },
    FlushEndpoint {
        reply: oneshot::Sender<Result<Option<TranscriptEvent>, VoiceError>>,
    },
    Finish {
        reply: oneshot::Sender<Result<TranscriptEvent, VoiceError>>,
    },
}

enum FinishOutcome {
    Committed(Result<TranscriptEvent, VoiceError>),
    Cancelled,
}

enum VadSliceOp {
    SpeechStarted {
        start_ms: u64,
    },
    AudioSegment {
        samples: Vec<i16>,
        offset_in_chunk: usize,
    },
    VadEndpoint {
        range_ms: UtteranceRangeMs,
        reason: EndpointReason,
    },
}

enum VadWorkerCommand {
    PushStandard {
        samples: Vec<i16>,
        reply: oneshot::Sender<Vec<SampleEndpointEvent>>,
    },
    SliceStreaming {
        samples: Vec<i16>,
        reply: oneshot::Sender<Vec<VadSliceOp>>,
    },
    Flush {
        reply: oneshot::Sender<Option<SampleEndpointEvent>>,
    },
    Reset,
}

/// Dedicated single-owner off-executor worker holding `EndpointTracker<Box<dyn VadDetector>>`.
///
/// Keeps synchronous neural VAD inference (e.g. Silero VAD v5) completely off Tokio worker
/// threads while avoiding per-frame task spawning by processing entire chunks in order on
/// one persistent blocking task for the lifetime of the session.
struct VadWorker {
    tx: Option<mpsc::UnboundedSender<VadWorkerCommand>>,
    handle: Option<JoinHandle<()>>,
}

impl VadWorker {
    fn spawn(
        mut tracker: EndpointTracker<Box<dyn VadDetector>>,
        cancel_token: CancellationToken,
    ) -> Self {
        let (tx, mut rx) = mpsc::unbounded_channel::<VadWorkerCommand>();
        let handle = tokio::task::spawn_blocking(move || {
            while let Some(cmd) = rx.blocking_recv() {
                match cmd {
                    VadWorkerCommand::PushStandard { samples, reply } => {
                        let events = run_standard_chunk(&mut tracker, &samples, &cancel_token);
                        let _ = reply.send(events);
                    }
                    VadWorkerCommand::SliceStreaming { samples, reply } => {
                        let ops = run_streaming_slice_chunk(&mut tracker, &samples, &cancel_token);
                        let _ = reply.send(ops);
                    }
                    VadWorkerCommand::Flush { reply } => {
                        let event = tracker.flush_exact();
                        let _ = reply.send(event);
                    }
                    VadWorkerCommand::Reset => {
                        tracker.reset();
                    }
                }
            }
            drop(tracker);
        });
        Self {
            tx: Some(tx),
            handle: Some(handle),
        }
    }

    async fn shutdown(mut self) -> Result<(), VoiceError> {
        drop(self.tx.take());
        if let Some(handle) = self.handle.take()
            && let Err(join_err) = handle.await
        {
            return Err(VoiceError::Backend(format!(
                "VAD worker terminated unexpectedly: {join_err}"
            )));
        }
        Ok(())
    }

    async fn push_standard(
        &self,
        samples: Vec<i16>,
    ) -> Result<Vec<SampleEndpointEvent>, VoiceError> {
        let tx = self
            .tx
            .as_ref()
            .ok_or_else(|| VoiceError::Backend("VAD worker channel is closed".into()))?;
        let (reply_tx, reply_rx) = oneshot::channel();
        tx.send(VadWorkerCommand::PushStandard {
            samples,
            reply: reply_tx,
        })
        .map_err(|_| VoiceError::Backend("VAD worker exited unexpectedly".into()))?;
        reply_rx
            .await
            .map_err(|_| VoiceError::Backend("VAD worker exited unexpectedly".into()))
    }

    async fn slice_streaming(&self, samples: Vec<i16>) -> Result<Vec<VadSliceOp>, VoiceError> {
        let tx = self
            .tx
            .as_ref()
            .ok_or_else(|| VoiceError::Backend("VAD worker channel is closed".into()))?;
        let (reply_tx, reply_rx) = oneshot::channel();
        tx.send(VadWorkerCommand::SliceStreaming {
            samples,
            reply: reply_tx,
        })
        .map_err(|_| VoiceError::Backend("VAD worker exited unexpectedly".into()))?;
        reply_rx
            .await
            .map_err(|_| VoiceError::Backend("VAD worker exited unexpectedly".into()))
    }

    async fn flush(&self) -> Result<Option<SampleEndpointEvent>, VoiceError> {
        let tx = self
            .tx
            .as_ref()
            .ok_or_else(|| VoiceError::Backend("VAD worker channel is closed".into()))?;
        let (reply_tx, reply_rx) = oneshot::channel();
        tx.send(VadWorkerCommand::Flush { reply: reply_tx })
            .map_err(|_| VoiceError::Backend("VAD worker exited unexpectedly".into()))?;
        reply_rx
            .await
            .map_err(|_| VoiceError::Backend("VAD worker exited unexpectedly".into()))
    }

    fn reset(&self) {
        if let Some(tx) = self.tx.as_ref() {
            let _ = tx.send(VadWorkerCommand::Reset);
        }
    }
}

fn run_standard_chunk(
    tracker: &mut EndpointTracker<Box<dyn VadDetector>>,
    samples: &[i16],
    cancel_token: &CancellationToken,
) -> Vec<SampleEndpointEvent> {
    let mut events = Vec::new();
    let frame_len = tracker.frame_samples();
    let mut cursor = 0usize;
    while cursor < samples.len() {
        if cancel_token.is_cancelled() {
            break;
        }
        let residual = tracker.pending_residual_len();
        let step = frame_len
            .saturating_sub(residual)
            .max(1)
            .min(samples.len() - cursor);
        events.extend(tracker.push_samples_exact(&samples[cursor..cursor + step]));
        cursor += step;
    }
    events
}

fn run_streaming_slice_chunk(
    tracker: &mut EndpointTracker<Box<dyn VadDetector>>,
    samples: &[i16],
    cancel_token: &CancellationToken,
) -> Vec<VadSliceOp> {
    let mut ops = Vec::new();
    let mut pending_pcm: Vec<i16> = Vec::new();
    let mut pending_start_offset = 0usize;
    let mut cursor = 0usize;

    while cursor < samples.len() {
        if cancel_token.is_cancelled() {
            break;
        }
        let frame_len = tracker.frame_samples();
        let residual = tracker.pending_residual_len();
        let step = frame_len
            .saturating_sub(residual)
            .max(1)
            .min(samples.len() - cursor);
        let sub = &samples[cursor..cursor + step];
        let sub_start_abs = tracker.total_samples();
        let sub_end_abs = sub_start_abs.saturating_add(step as u64);
        let vad_events = tracker.push_samples_exact(sub);

        let has_endpoint = vad_events
            .iter()
            .any(|ev| matches!(ev, SampleEndpointEvent::EndpointReached { .. }));
        if !has_endpoint {
            for ev in vad_events {
                if let SampleEndpointEvent::SpeechStarted { start_ms, .. } = ev {
                    ops.push(VadSliceOp::SpeechStarted { start_ms });
                }
            }
            pending_pcm.extend_from_slice(sub);
            cursor += step;
            continue;
        }

        let mut sub_consumed = 0usize;
        for ev in vad_events {
            match ev {
                SampleEndpointEvent::SpeechStarted { start_ms, .. } => {
                    ops.push(VadSliceOp::SpeechStarted { start_ms });
                }
                SampleEndpointEvent::EndpointReached {
                    end_sample,
                    range_ms,
                    reason,
                    ..
                } => {
                    // Use the tracker's exact sample boundary directly (never round-trip via ms).
                    let ep_abs = end_sample.clamp(
                        sub_start_abs.saturating_add(sub_consumed as u64),
                        sub_end_abs,
                    );
                    let ep_local = (ep_abs - sub_start_abs) as usize;
                    pending_pcm.extend_from_slice(&sub[sub_consumed..ep_local]);
                    sub_consumed = ep_local;

                    if !pending_pcm.is_empty() {
                        ops.push(VadSliceOp::AudioSegment {
                            samples: std::mem::take(&mut pending_pcm),
                            offset_in_chunk: pending_start_offset,
                        });
                    }
                    ops.push(VadSliceOp::VadEndpoint { range_ms, reason });
                    pending_start_offset = cursor + sub_consumed;
                }
            }
        }

        if sub_consumed < sub.len() {
            pending_pcm.extend_from_slice(&sub[sub_consumed..]);
        }
        cursor += step;
    }

    if !pending_pcm.is_empty() && !cancel_token.is_cancelled() {
        ops.push(VadSliceOp::AudioSegment {
            samples: pending_pcm,
            offset_in_chunk: pending_start_offset,
        });
    }

    ops
}

/// Owning control handle for an active streaming voice session.
///
/// Dropping the coordinator automatically signals cancellation so the background
/// coordinator task immediately cancels the underlying `VoiceSession`, frees any
/// buffered PCM samples, and exits without leaving orphan tasks.
pub struct StreamingVoiceCoordinator {
    engine_id: String,
    tier: VoiceBackendTier,
    vad_info: Option<ActiveVadInfo>,
    format: AudioFormat,
    cmd_tx: mpsc::Sender<CoordinatorCommand>,
    cancel_token: CancellationToken,
    finishing: Arc<AtomicBool>,
    state_rx: watch::Receiver<VoiceSessionState>,
    task_handle: Option<JoinHandle<Option<TranscriptEvent>>>,
}

impl StreamingVoiceCoordinator {
    /// Start a streaming session backed by Maka's existing batch `ResolvedEndpoint`
    /// (via `BatchTranscriberEngine` and `dictation::execute_transcription()`), with
    /// live Silero/Energy VAD endpoint tracking and graceful fallback.
    pub async fn start_with_batch_endpoint(
        endpoint: ResolvedEndpoint,
        network_policy: maka_network::Policy,
        config: StreamingPipelineConfig,
        assets: Option<&VoiceAssetManager>,
    ) -> Result<(Self, StreamingEventReceiver), VoiceError> {
        let engine = BatchTranscriberEngine::new(endpoint, network_policy);
        Self::start_with_engine(&engine, config, assets).await
    }

    /// Start a streaming session with any pluggable `VoiceEngine` and automatic VAD resolution
    /// (Silero VAD v5 when installed, transparently degrading to `EnergyVadDetector` otherwise).
    ///
    /// Performs asset integrity hashing, dynamic ONNX Runtime loading, and model initialization
    /// off Tokio worker threads via `spawn_blocking`.
    pub async fn start_with_engine(
        engine: &dyn VoiceEngine,
        config: StreamingPipelineConfig,
        assets: Option<&VoiceAssetManager>,
    ) -> Result<(Self, StreamingEventReceiver), VoiceError> {
        config.validate()?;
        let caps = engine.capabilities();
        let (tracker, vad_info) = match config.session.vad.clone() {
            Some(vad_cfg) if !caps.built_in_vad => {
                let silero_threshold = config.silero_threshold;
                let vad_policy = config.vad_policy;
                let owned_assets = assets.cloned();
                let (tracker, info) = tokio::task::spawn_blocking(move || {
                    let resolved = resolve_vad_detector(
                        &vad_cfg,
                        silero_threshold,
                        vad_policy,
                        owned_assets.as_ref(),
                    )?;
                    let tracker = EndpointTracker::new(vad_cfg, resolved.detector)?;
                    Ok::<_, VoiceError>((tracker, resolved.info))
                })
                .await
                .map_err(|_| VoiceError::Backend("VAD initialization task panicked".into()))??;
                (Some(tracker), Some(info))
            }
            _ => (None, None),
        };
        Self::start_inner(engine, config, tracker, vad_info).await
    }

    /// Start a streaming session with an explicitly injected `VadDetector` (for tests or
    /// custom neural VAD implementations).
    pub async fn start_with_custom_vad(
        engine: &dyn VoiceEngine,
        config: StreamingPipelineConfig,
        detector: Box<dyn VadDetector>,
        vad_info: ActiveVadInfo,
    ) -> Result<(Self, StreamingEventReceiver), VoiceError> {
        config.validate()?;
        let vad_cfg = config.session.vad.clone().ok_or_else(|| {
            VoiceError::InvalidConfig(
                "session.vad must be Some(..) when supplying a custom VadDetector".into(),
            )
        })?;
        let tracker = EndpointTracker::new(vad_cfg, detector)?;
        Self::start_inner(engine, config, Some(tracker), Some(vad_info)).await
    }

    async fn start_inner(
        engine: &dyn VoiceEngine,
        config: StreamingPipelineConfig,
        tracker: Option<EndpointTracker<Box<dyn VadDetector>>>,
        vad_info: Option<ActiveVadInfo>,
    ) -> Result<(Self, StreamingEventReceiver), VoiceError> {
        let caps = engine.capabilities();
        let engine_id = engine.engine_id().to_owned();
        let format = config.session.format;
        let effective_max_bytes = config.session.max_audio_bytes.min(caps.max_audio_bytes);
        let effective_max_duration_ms = config.session.max_duration_ms.min(caps.max_duration_ms);
        let effective_max_samples = format.samples_for_duration_ms(effective_max_duration_ms);
        let mut session = engine.start_session(config.session).await?;
        if tracker.is_some() {
            session.set_external_vad_attached();
        }

        let (cmd_tx, cmd_rx) = mpsc::channel(config.command_channel_capacity);
        let (event_tx, event_rx) = mpsc::channel(config.event_channel_capacity);
        let (terminal_tx, terminal_rx) = oneshot::channel();
        let cancel_token = CancellationToken::new();
        let finishing = Arc::new(AtomicBool::new(false));
        let (state_tx, state_rx) = watch::channel(VoiceSessionState::Active);

        let vad_worker = tracker.map(|t| VadWorker::spawn(t, cancel_token.clone()));

        // Enqueue seq=1 SessionStarted deterministically before returning to the caller.
        let started = SequencedVoiceEvent {
            seq: 1,
            event: StreamingVoiceEvent::SessionStarted {
                engine_id: engine_id.clone(),
                tier: caps.tier,
                vad: vad_info.clone(),
            },
        };
        let _ = event_tx.try_send(started);

        let task_handle = tokio::spawn(run_coordinator_loop(CoordinatorActor {
            session,
            capabilities: caps,
            format,
            effective_max_bytes,
            effective_max_samples,
            accepted_bytes: 0,
            accepted_samples: 0,
            vad_worker,
            vad_worker_failed: false,
            cmd_rx,
            event_tx,
            terminal_tx: Some(terminal_tx),
            cancel_token: cancel_token.clone(),
            finishing: Arc::clone(&finishing),
            state_tx,
            next_seq: 2,
        }));

        Ok((
            Self {
                engine_id,
                tier: caps.tier,
                vad_info,
                format,
                cmd_tx,
                cancel_token,
                finishing,
                state_rx,
                task_handle: Some(task_handle),
            },
            StreamingEventReceiver {
                rx: event_rx,
                terminal_rx: Some(terminal_rx),
                terminal_tail: VecDeque::new(),
                rx_closed: false,
            },
        ))
    }

    pub fn engine_id(&self) -> &str {
        &self.engine_id
    }

    pub fn tier(&self) -> VoiceBackendTier {
        self.tier
    }

    /// Transparent diagnostic view of the active VAD backend (Silero v5, Energy fallback, or Custom).
    pub fn vad_info(&self) -> Option<&ActiveVadInfo> {
        self.vad_info.as_ref()
    }

    pub fn state(&self) -> VoiceSessionState {
        *self.state_rx.borrow()
    }

    /// Obtain a cloneable handle to cancel this session concurrently from another task.
    pub fn cancellation_handle(&self) -> VoiceCancellationHandle {
        VoiceCancellationHandle {
            token: self.cancel_token.clone(),
        }
    }

    /// Obtain a cloneable atomic flag that signals capture has stopped and remaining queued
    /// PCM should be drained solely for finalization (skipping intermediate partial decodes).
    pub fn finishing_handle(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.finishing)
    }

    /// Signal that capture has stopped so remaining queued pushes skip intermediate partials.
    pub fn mark_finishing(&self) {
        self.finishing.store(true, Ordering::Release);
    }

    /// Push a validated 16 kHz mono PCM16 chunk into the coordinator.
    /// Applies bounded backpressure when the coordinator queue is full.
    pub async fn push_audio(&self, chunk: AudioChunk) -> Result<(), VoiceError> {
        if self.cancel_token.is_cancelled() {
            return Err(VoiceError::SessionCancelled);
        }
        let (reply_tx, reply_rx) = oneshot::channel();
        tokio::select! {
            biased;
            _ = self.cancel_token.cancelled() => return Err(VoiceError::SessionCancelled),
            sent = self.cmd_tx.send(CoordinatorCommand::PushAudio { chunk, reply: reply_tx }) => {
                if sent.is_err() {
                    return Err(self.closed_error());
                }
            }
        }
        reply_rx.await.unwrap_or_else(|_| Err(self.closed_error()))
    }

    /// Decode little-endian PCM16 bytes and push them into the coordinator.
    pub async fn push_pcm16_le_bytes(
        &self,
        bytes: &[u8],
        timestamp_ms: Option<u64>,
    ) -> Result<(), VoiceError> {
        let chunk = AudioChunk::from_pcm16_le_bytes(self.format, bytes, timestamp_ms)?;
        self.push_audio(chunk).await
    }

    /// Explicitly flush the active utterance in both the VAD tracker and underlying session.
    pub async fn flush_endpoint(&self) -> Result<Option<TranscriptEvent>, VoiceError> {
        if self.cancel_token.is_cancelled() {
            return Err(VoiceError::SessionCancelled);
        }
        let (reply_tx, reply_rx) = oneshot::channel();
        tokio::select! {
            biased;
            _ = self.cancel_token.cancelled() => return Err(VoiceError::SessionCancelled),
            sent = self.cmd_tx.send(CoordinatorCommand::FlushEndpoint { reply: reply_tx }) => {
                if sent.is_err() {
                    return Err(self.closed_error());
                }
            }
        }
        reply_rx.await.unwrap_or_else(|_| Err(self.closed_error()))
    }

    /// Finalize the session, flush any open VAD utterance, run final transcription,
    /// and wait for the background coordinator task to finish cleanly.
    pub async fn finish(&mut self) -> Result<TranscriptEvent, VoiceError> {
        if self.cancel_token.is_cancelled() {
            let _ = self.await_task().await;
            return Err(self.closed_error());
        }
        let (reply_tx, reply_rx) = oneshot::channel();
        let send_ok = tokio::select! {
            biased;
            _ = self.cancel_token.cancelled() => false,
            sent = self.cmd_tx.send(CoordinatorCommand::Finish { reply: reply_tx }) => sent.is_ok(),
        };
        if !send_ok {
            let _ = self.await_task().await;
            return Err(self.closed_error());
        }
        let result = reply_rx.await.unwrap_or_else(|_| Err(self.closed_error()));
        let _ = self.await_task().await;
        result
    }

    /// Idempotently cancel the session, interrupt any in-flight work, release all buffers,
    /// and await clean background task termination.
    ///
    /// Returns `Some(TranscriptEvent::Cancelled)` if this call caused the cancellation
    /// transition, or `None` if already cancelled, finished, or failed.
    pub async fn cancel(&mut self) -> Option<TranscriptEvent> {
        self.cancel_token.cancel();
        self.await_task().await
    }

    async fn await_task(&mut self) -> Option<TranscriptEvent> {
        if let Some(handle) = self.task_handle.take() {
            handle.await.ok().flatten()
        } else {
            None
        }
    }

    fn closed_error(&self) -> VoiceError {
        match self.state() {
            VoiceSessionState::Cancelled => VoiceError::SessionCancelled,
            VoiceSessionState::Finished
            | VoiceSessionState::Finishing
            | VoiceSessionState::Failed => VoiceError::SessionFinished,
            VoiceSessionState::Active if self.cancel_token.is_cancelled() => {
                VoiceError::SessionCancelled
            }
            VoiceSessionState::Active => VoiceError::SessionFinished,
        }
    }
}

impl Drop for StreamingVoiceCoordinator {
    fn drop(&mut self) {
        self.cancel_token.cancel();
    }
}

struct CoordinatorActor {
    session: Box<dyn VoiceSession>,
    capabilities: VoiceEngineCapabilities,
    format: AudioFormat,
    effective_max_bytes: usize,
    effective_max_samples: usize,
    accepted_bytes: usize,
    accepted_samples: usize,
    vad_worker: Option<VadWorker>,
    vad_worker_failed: bool,
    cmd_rx: mpsc::Receiver<CoordinatorCommand>,
    event_tx: mpsc::Sender<SequencedVoiceEvent>,
    /// Dedicated non-blocking terminal delivery channel carrying an optional final
    /// `VadEndpoint` followed by the unique terminal event so slow consumers never
    /// deadlock `finish()`/`cancel()` and never lose terminal events.
    terminal_tx: Option<oneshot::Sender<Vec<SequencedVoiceEvent>>>,
    cancel_token: CancellationToken,
    finishing: Arc<AtomicBool>,
    state_tx: watch::Sender<VoiceSessionState>,
    next_seq: u64,
}

impl CoordinatorActor {
    fn next_envelope(&mut self, event: StreamingVoiceEvent) -> SequencedVoiceEvent {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        SequencedVoiceEvent { seq, event }
    }

    async fn emit_cancellable(&mut self, event: StreamingVoiceEvent) -> Result<(), ()> {
        // Reserve a channel slot BEFORE allocating a sequence number so cancellation while
        // backpressured never burns an unsent seq and keeps delivered sequences contiguous 1..=N.
        let permit = tokio::select! {
            biased;
            _ = self.cancel_token.cancelled() => return Err(()),
            res = self.event_tx.reserve() => match res {
                Ok(permit) => permit,
                Err(_) => return Ok(()),
            },
        };
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        permit.send(SequencedVoiceEvent { seq, event });
        Ok(())
    }

    /// Atomically commit optional trailing endpoint + unique terminal event into the
    /// non-blocking terminal slot.
    fn commit_terminal_with_tail(
        &mut self,
        tail_endpoint: Option<StreamingVoiceEvent>,
        terminal: StreamingVoiceEvent,
    ) -> bool {
        let Some(tx) = self.terminal_tx.take() else {
            return false;
        };
        let mut out = Vec::with_capacity(2);
        if let Some(ep) = tail_endpoint {
            out.push(self.next_envelope(ep));
        }
        out.push(self.next_envelope(terminal));
        let _ = tx.send(out);
        true
    }

    fn commit_terminal_failed(
        &mut self,
        tail_endpoint: Option<StreamingVoiceEvent>,
        err: &VoiceError,
    ) {
        let _ = self.state_tx.send(VoiceSessionState::Failed);
        self.commit_terminal_with_tail(
            tail_endpoint,
            StreamingVoiceEvent::Failed {
                code: err.code().to_owned(),
                message: err.to_string(),
            },
        );
    }

    async fn shutdown_vad_worker(&mut self) -> Result<(), VoiceError> {
        if let Some(worker) = self.vad_worker.take() {
            return worker.shutdown().await;
        }
        Ok(())
    }

    async fn fail_on_vad_worker_loss(&mut self, fallback_err: VoiceError) -> VoiceError {
        self.vad_worker_failed = true;
        let err = match self.shutdown_vad_worker().await {
            Err(join_err) => join_err,
            Ok(()) => fallback_err,
        };
        // Release buffered audio in the underlying session without emitting Cancelled.
        let _ = self.session.cancel();
        err
    }

    async fn finalize_cancelled(&mut self) -> Option<TranscriptEvent> {
        if let Some(worker) = &self.vad_worker {
            worker.reset();
        }
        let _ = self.shutdown_vad_worker().await;
        let cancelled = self.session.cancel();
        let _ = self.state_tx.send(VoiceSessionState::Cancelled);
        let ev = cancelled.clone().unwrap_or(TranscriptEvent::Cancelled);
        self.commit_terminal_with_tail(None, StreamingVoiceEvent::Transcript(ev));
        cancelled
    }

    async fn push_slice_to_session(
        &mut self,
        samples: Vec<i16>,
        timestamp_ms: Option<u64>,
    ) -> Result<bool, VoiceError> {
        let sample_count = samples.len();
        let byte_len = sample_count.saturating_mul(PCM16_BYTES_PER_SAMPLE);
        let chunk = AudioChunk::new(self.format, samples, timestamp_ms)?;
        let session_events = tokio::select! {
            biased;
            _ = self.cancel_token.cancelled() => return Err(VoiceError::SessionCancelled),
            res = self.session.push_audio(chunk) => res?,
        };
        self.accepted_samples = self.accepted_samples.saturating_add(sample_count);
        self.accepted_bytes = self.accepted_bytes.saturating_add(byte_len);

        let mut emitted_endpoint = false;
        for ev in session_events {
            if matches!(ev, TranscriptEvent::Endpoint { .. }) {
                emitted_endpoint = true;
            }
            if self
                .emit_cancellable(StreamingVoiceEvent::Transcript(ev))
                .await
                .is_err()
            {
                return Err(VoiceError::SessionCancelled);
            }
        }
        Ok(emitted_endpoint)
    }

    async fn handle_push_audio(&mut self, chunk: AudioChunk) -> Result<(), VoiceError> {
        if self.finishing.load(Ordering::Acquire) {
            self.session.set_finishing();
        }
        if self.capabilities.streaming
            && !self.capabilities.built_in_vad
            && self.vad_worker.is_some()
        {
            return self.handle_push_audio_streaming_external_vad(chunk).await;
        }
        self.handle_push_audio_standard(chunk).await
    }

    /// Standard path for batch engines or engines with built-in VAD / no external tracker.
    async fn handle_push_audio_standard(&mut self, chunk: AudioChunk) -> Result<(), VoiceError> {
        let samples_for_vad = self.vad_worker.as_ref().map(|_| chunk.samples().to_vec());
        let sample_count = chunk.samples().len();
        let byte_len = chunk.byte_len();

        let session_events = tokio::select! {
            biased;
            _ = self.cancel_token.cancelled() => return Err(VoiceError::SessionCancelled),
            res = self.session.push_audio(chunk) => res?,
        };
        self.accepted_samples = self.accepted_samples.saturating_add(sample_count);
        self.accepted_bytes = self.accepted_bytes.saturating_add(byte_len);

        let vad_events = match (&self.vad_worker, samples_for_vad) {
            (Some(worker), Some(samples)) => {
                let res = tokio::select! {
                    biased;
                    _ = self.cancel_token.cancelled() => return Err(VoiceError::SessionCancelled),
                    res = worker.push_standard(samples) => res,
                };
                match res {
                    Ok(events) => events,
                    Err(err) => return Err(self.fail_on_vad_worker_loss(err).await),
                }
            }
            _ => Vec::new(),
        };

        let mut pending_session_events = Some(session_events);
        for ev in vad_events {
            match ev {
                SampleEndpointEvent::SpeechStarted { start_ms, .. } => {
                    if self
                        .emit_cancellable(StreamingVoiceEvent::SpeechStarted { start_ms })
                        .await
                        .is_err()
                    {
                        return Err(VoiceError::SessionCancelled);
                    }
                }
                SampleEndpointEvent::EndpointReached {
                    range_ms, reason, ..
                } => {
                    if let Some(events) = pending_session_events.take() {
                        for sess_ev in events {
                            if self
                                .emit_cancellable(StreamingVoiceEvent::Transcript(sess_ev))
                                .await
                                .is_err()
                            {
                                return Err(VoiceError::SessionCancelled);
                            }
                        }
                    }
                    if self
                        .emit_cancellable(StreamingVoiceEvent::VadEndpoint { range_ms, reason })
                        .await
                        .is_err()
                    {
                        return Err(VoiceError::SessionCancelled);
                    }
                }
            }
        }

        if let Some(events) = pending_session_events.take() {
            for sess_ev in events {
                if self
                    .emit_cancellable(StreamingVoiceEvent::Transcript(sess_ev))
                    .await
                    .is_err()
                {
                    return Err(VoiceError::SessionCancelled);
                }
            }
        }

        let _ = self.state_tx.send(self.session.state());
        Ok(())
    }

    /// Sample-accurate VAD-sliced push path for `streaming: true && !built_in_vad`.
    ///
    /// Runs the external `EndpointTracker` off-executor via `VadWorker`, slicing PCM at the
    /// tracker's exact sample index boundaries so multi-utterance chunks remain strictly
    /// chunk-size invariant without millisecond rounding drift.
    async fn handle_push_audio_streaming_external_vad(
        &mut self,
        chunk: AudioChunk,
    ) -> Result<(), VoiceError> {
        if chunk.format() != self.format || chunk.is_empty() {
            let _ = tokio::select! {
                biased;
                _ = self.cancel_token.cancelled() => return Err(VoiceError::SessionCancelled),
                res = self.session.push_audio(chunk) => res?,
            };
            let _ = self.state_tx.send(self.session.state());
            return Ok(());
        }

        // Reject ceiling violations upfront via the session before mutating tracker state.
        let attempted_bytes = self.accepted_bytes.saturating_add(chunk.byte_len());
        let attempted_samples = self.accepted_samples.saturating_add(chunk.samples().len());
        if attempted_bytes > self.effective_max_bytes
            || attempted_samples > self.effective_max_samples
        {
            let _ = tokio::select! {
                biased;
                _ = self.cancel_token.cancelled() => return Err(VoiceError::SessionCancelled),
                res = self.session.push_audio(chunk) => res?,
            };
            let _ = self.state_tx.send(self.session.state());
            return Ok(());
        }

        let base_ts = chunk.timestamp_ms();
        let samples = chunk.into_samples();
        let ops_res = {
            let worker = self
                .vad_worker
                .as_ref()
                .expect("vad_worker verified present before entering external-VAD path");
            tokio::select! {
                biased;
                _ = self.cancel_token.cancelled() => return Err(VoiceError::SessionCancelled),
                res = worker.slice_streaming(samples) => res,
            }
        };
        let ops = match ops_res {
            Ok(ops) => ops,
            Err(err) => return Err(self.fail_on_vad_worker_loss(err).await),
        };

        let mut last_push_emitted_endpoint = false;
        for op in ops {
            match op {
                VadSliceOp::SpeechStarted { start_ms } => {
                    self.session.on_speech_started();
                    if self
                        .emit_cancellable(StreamingVoiceEvent::SpeechStarted { start_ms })
                        .await
                        .is_err()
                    {
                        return Err(VoiceError::SessionCancelled);
                    }
                }
                VadSliceOp::AudioSegment {
                    samples,
                    offset_in_chunk,
                } => {
                    let seg_ts = base_ts.map(|ts| {
                        ts.saturating_add(self.format.duration_ms_for_samples(offset_in_chunk))
                    });
                    last_push_emitted_endpoint =
                        self.push_slice_to_session(samples, seg_ts).await?;
                }
                VadSliceOp::VadEndpoint { range_ms, reason } => {
                    if self
                        .emit_cancellable(StreamingVoiceEvent::VadEndpoint { range_ms, reason })
                        .await
                        .is_err()
                    {
                        return Err(VoiceError::SessionCancelled);
                    }
                    if !last_push_emitted_endpoint {
                        let flushed = tokio::select! {
                            biased;
                            _ = self.cancel_token.cancelled() => return Err(VoiceError::SessionCancelled),
                            res = self.session.flush_endpoint() => res?,
                        };
                        if let Some(ep_ev) = flushed
                            && self
                                .emit_cancellable(StreamingVoiceEvent::Transcript(ep_ev))
                                .await
                                .is_err()
                        {
                            return Err(VoiceError::SessionCancelled);
                        }
                    }
                    last_push_emitted_endpoint = false;
                }
            }
        }

        let _ = self.state_tx.send(self.session.state());
        Ok(())
    }

    async fn handle_flush_endpoint(&mut self) -> Result<Option<TranscriptEvent>, VoiceError> {
        if let Some(worker) = &self.vad_worker {
            let flushed_vad_res = tokio::select! {
                biased;
                _ = self.cancel_token.cancelled() => return Err(VoiceError::SessionCancelled),
                res = worker.flush() => res,
            };
            let flushed_vad = match flushed_vad_res {
                Ok(ev) => ev,
                Err(err) => return Err(self.fail_on_vad_worker_loss(err).await),
            };
            if let Some(SampleEndpointEvent::EndpointReached {
                range_ms, reason, ..
            }) = flushed_vad
                && self
                    .emit_cancellable(StreamingVoiceEvent::VadEndpoint { range_ms, reason })
                    .await
                    .is_err()
            {
                return Err(VoiceError::SessionCancelled);
            }
        }

        let flushed = tokio::select! {
            biased;
            _ = self.cancel_token.cancelled() => return Err(VoiceError::SessionCancelled),
            res = self.session.flush_endpoint() => res?,
        };
        if let Some(ref ev) = flushed
            && self
                .emit_cancellable(StreamingVoiceEvent::Transcript(ev.clone()))
                .await
                .is_err()
        {
            return Err(VoiceError::SessionCancelled);
        }
        let _ = self.state_tx.send(self.session.state());
        Ok(flushed)
    }

    async fn handle_finish(&mut self) -> FinishOutcome {
        // Carry the optional last VAD endpoint outside the bounded queue alongside the
        // terminal event so finish() never hangs on a full event queue when VAD is enabled.
        let tail_vad_endpoint = if let Some(worker) = &self.vad_worker {
            let flushed_vad_res = tokio::select! {
                biased;
                _ = self.cancel_token.cancelled() => return FinishOutcome::Cancelled,
                res = worker.flush() => res,
            };
            let flushed_vad = match flushed_vad_res {
                Ok(ev) => ev,
                Err(err) => {
                    let err = self.fail_on_vad_worker_loss(err).await;
                    self.commit_terminal_failed(None, &err);
                    return FinishOutcome::Committed(Err(err));
                }
            };
            // Join the VAD worker now that flushing is complete so any worker panic/join
            // error surfaces before session finalization and ORT sessions release cleanly.
            if let Err(err) = self.shutdown_vad_worker().await {
                let err = self.fail_on_vad_worker_loss(err).await;
                self.commit_terminal_failed(None, &err);
                return FinishOutcome::Committed(Err(err));
            }
            match flushed_vad {
                Some(SampleEndpointEvent::EndpointReached {
                    range_ms, reason, ..
                }) => Some(StreamingVoiceEvent::VadEndpoint { range_ms, reason }),
                _ => None,
            }
        } else {
            None
        };

        self.finishing.store(true, Ordering::Release);
        self.session.set_finishing();
        let _ = self.state_tx.send(VoiceSessionState::Finishing);
        let outcome = tokio::select! {
            biased;
            _ = self.cancel_token.cancelled() => return FinishOutcome::Cancelled,
            res = self.session.finish() => res,
        };

        // Atomic commit point: if cancellation won before commitment, abort cleanly without
        // emitting the tail endpoint or Final/Failed; otherwise commit both in order.
        if self.cancel_token.is_cancelled() {
            return FinishOutcome::Cancelled;
        }

        match outcome {
            Ok(final_event) => {
                let _ = self.state_tx.send(VoiceSessionState::Finished);
                self.commit_terminal_with_tail(
                    tail_vad_endpoint,
                    StreamingVoiceEvent::Transcript(final_event.clone()),
                );
                FinishOutcome::Committed(Ok(final_event))
            }
            Err(err) => {
                // Always converge session state to Failed on finish() errors (including EmptyAudio
                // where the underlying session may still report Active).
                self.commit_terminal_failed(tail_vad_endpoint, &err);
                FinishOutcome::Committed(Err(err))
            }
        }
    }
}

async fn run_coordinator_loop(mut actor: CoordinatorActor) -> Option<TranscriptEvent> {
    loop {
        let cmd = tokio::select! {
            biased;
            _ = actor.cancel_token.cancelled() => {
                return actor.finalize_cancelled().await;
            }
            maybe_cmd = actor.cmd_rx.recv() => {
                match maybe_cmd {
                    Some(cmd) => cmd,
                    None => {
                        return actor.finalize_cancelled().await;
                    }
                }
            }
        };

        match cmd {
            CoordinatorCommand::PushAudio { chunk, reply } => {
                let res = actor.handle_push_audio(chunk).await;
                let cancelled = matches!(res, Err(VoiceError::SessionCancelled))
                    || actor.cancel_token.is_cancelled();
                if cancelled {
                    let cancelled_ev = actor.finalize_cancelled().await;
                    let _ = reply.send(Err(VoiceError::SessionCancelled));
                    return cancelled_ev;
                }
                if let Err(ref err) = res {
                    let st = actor.session.state();
                    if actor.vad_worker_failed || st == VoiceSessionState::Failed {
                        let _ = actor.shutdown_vad_worker().await;
                        actor.commit_terminal_failed(None, err);
                        let _ = reply.send(res);
                        return None;
                    }
                    let _ = actor.state_tx.send(st);
                }
                let _ = reply.send(res);
            }
            CoordinatorCommand::FlushEndpoint { reply } => {
                let res = actor.handle_flush_endpoint().await;
                let cancelled = matches!(res, Err(VoiceError::SessionCancelled))
                    || actor.cancel_token.is_cancelled();
                if cancelled {
                    let cancelled_ev = actor.finalize_cancelled().await;
                    let _ = reply.send(Err(VoiceError::SessionCancelled));
                    return cancelled_ev;
                }
                if let Err(ref err) = res {
                    let st = actor.session.state();
                    if actor.vad_worker_failed || st == VoiceSessionState::Failed {
                        let _ = actor.shutdown_vad_worker().await;
                        actor.commit_terminal_failed(None, err);
                        let _ = reply.send(res);
                        return None;
                    }
                    let _ = actor.state_tx.send(st);
                }
                let _ = reply.send(res);
            }
            CoordinatorCommand::Finish { reply } => match actor.handle_finish().await {
                FinishOutcome::Committed(res) => {
                    let _ = actor.shutdown_vad_worker().await;
                    let _ = reply.send(res);
                    return None;
                }
                FinishOutcome::Cancelled => {
                    let cancelled = actor.finalize_cancelled().await;
                    let _ = reply.send(Err(VoiceError::SessionCancelled));
                    return cancelled;
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dictation::silero_vad::{
        SILERO_V5_FRAME_SAMPLES, SILERO_V5_INPUT_LEN, SILERO_V5_STATE_LEN, SileroInferenceBackend,
        SileroVadDetector, VadBackendKind,
    };
    use crate::dictation::streaming::{VoiceEngineCapabilities, VoiceSessionStateMachine};
    use crate::dictation::vad::{VadConfig, VadDecision};
    use futures_util::future::BoxFuture;
    use maka_agent_facts::configuration::policy::{DictationAudioDestination, DictationProtocol};
    use reqwest::Url;
    use std::net::SocketAddr;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn loopback_endpoint(addr: SocketAddr) -> ResolvedEndpoint {
        ResolvedEndpoint {
            protocol: DictationProtocol::OpenaiAudioTranscriptions,
            url: Url::parse(&format!("http://{addr}/v1/audio/transcriptions")).unwrap(),
            is_loopback: true,
            audio_destination: DictationAudioDestination::HostLoopback,
            api_key: Some("sk-loopback-test".into()),
            model: Some("whisper-1".into()),
        }
    }

    fn synth_pcm_utterance() -> Vec<i16> {
        let mut samples = Vec::new();
        samples.extend(vec![0i16; 1600]); // 100 ms silence
        samples.extend(vec![10_000i16; 6400]); // 400 ms speech
        samples.extend(vec![0i16; 4800]); // 300 ms trailing silence
        samples
    }

    fn assert_strictly_monotonic_seq(events: &[SequencedVoiceEvent]) {
        for (idx, ev) in events.iter().enumerate() {
            assert_eq!(
                ev.seq,
                (idx as u64) + 1,
                "event sequence must be strictly monotonic 1..=N"
            );
        }
    }

    #[tokio::test]
    async fn batch_pipeline_end_to_end_loopback_is_chunk_size_invariant_and_reports_vad_fallback() {
        let full_pcm = synth_pcm_utterance();
        let vad_cfg = VadConfig {
            frame_duration_ms: 20,
            speech_threshold: 0.02,
            min_speech_ms: 60,
            silence_hangover_ms: 200,
            max_utterance_ms: 10_000,
        };

        let mut baseline_vad_events: Option<Vec<StreamingVoiceEvent>> = None;

        for chunk_samples in [111usize, 320, 777, 2500] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut req = Vec::new();
                let mut buf = [0u8; 4096];
                loop {
                    let n = socket.read(&mut buf).await.unwrap();
                    if n == 0 {
                        break;
                    }
                    req.extend_from_slice(&buf[..n]);
                    if req.windows(4).any(|w| w == b"RIFF") && req.len() > 20_000 {
                        break;
                    }
                }
                let body = r#"{"text":"hello streaming pipeline"}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                socket.write_all(resp.as_bytes()).await.unwrap();
            });

            let config = StreamingPipelineConfig {
                session: VoiceSessionConfig {
                    vad: Some(vad_cfg.clone()),
                    ..Default::default()
                },
                vad_policy: VadSelectionPolicy::AutoPreferSilero,
                ..Default::default()
            };

            let (mut coordinator, rx) = StreamingVoiceCoordinator::start_with_batch_endpoint(
                loopback_endpoint(addr),
                maka_network::Policy::default(),
                config,
                None,
            )
            .await
            .unwrap();

            // Without assets installed, VAD transparently degrades to EnergyFallback.
            let vad_info = coordinator.vad_info().expect("vad info must be reported");
            assert_eq!(vad_info.backend, VadBackendKind::EnergyFallback);
            assert!(vad_info.fallback_reason.is_some());

            for slice in full_pcm.chunks(chunk_samples) {
                coordinator
                    .push_audio(AudioChunk::pcm_16khz_mono(slice.to_vec(), None).unwrap())
                    .await
                    .unwrap();
            }

            let final_ev = coordinator.finish().await.unwrap();
            assert_eq!(
                final_ev,
                TranscriptEvent::Final {
                    text: "hello streaming pipeline".into(),
                    refined: false,
                }
            );
            assert_eq!(coordinator.state(), VoiceSessionState::Finished);
            assert_eq!(coordinator.cancel().await, None);

            let events = rx.collect_all().await;
            assert_strictly_monotonic_seq(&events);
            assert!(matches!(
                events.first().unwrap().event,
                StreamingVoiceEvent::SessionStarted {
                    tier: VoiceBackendTier::Remote,
                    ..
                }
            ));
            assert_eq!(
                events.last().unwrap().event,
                StreamingVoiceEvent::Transcript(final_ev)
            );

            let vad_only: Vec<StreamingVoiceEvent> = events
                .into_iter()
                .map(|e| e.event)
                .filter(|e| {
                    matches!(
                        e,
                        StreamingVoiceEvent::SpeechStarted { .. }
                            | StreamingVoiceEvent::VadEndpoint { .. }
                    )
                })
                .collect();
            assert_eq!(vad_only.len(), 2);
            if let Some(ref baseline) = baseline_vad_events {
                assert_eq!(
                    &vad_only, baseline,
                    "VAD timeline must be chunk-size invariant for chunk_samples={chunk_samples}"
                );
            } else {
                baseline_vad_events = Some(vad_only);
            }

            server.await.unwrap();
        }
    }

    #[tokio::test]
    async fn finish_with_vad_enabled_and_full_event_queue_never_hangs_and_delivers_tail_in_order() {
        // Exact repro from PR review: batch adapter, Energy VAD, queue capacity 2,
        // 1,600 loud samples (amp 10,000) -> SessionStarted + SpeechStarted fill the queue.
        // Calling finish() BEFORE draining rx must complete promptly and deliver both the
        // flushed VadEndpoint and Final transcript in strict order 1..=4.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut req = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = socket.read(&mut buf).await.unwrap();
                if n == 0 {
                    break;
                }
                req.extend_from_slice(&buf[..n]);
                if req.windows(4).any(|w| w == b"RIFF") && req.len() > 3_200 {
                    break;
                }
            }
            let body = r#"{"text":"finished without hang"}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            socket.write_all(resp.as_bytes()).await.unwrap();
        });

        let config = StreamingPipelineConfig {
            session: VoiceSessionConfig {
                vad: Some(VadConfig::default()),
                ..Default::default()
            },
            vad_policy: VadSelectionPolicy::ForceEnergy,
            event_channel_capacity: 2,
            ..Default::default()
        };

        let (mut coordinator, rx) = StreamingVoiceCoordinator::start_with_batch_endpoint(
            loopback_endpoint(addr),
            maka_network::Policy::default(),
            config,
            None,
        )
        .await
        .unwrap();

        coordinator
            .push_audio(AudioChunk::pcm_16khz_mono(vec![10_000i16; 1_600], Some(0)).unwrap())
            .await
            .unwrap();

        // Queue is now full (SessionStarted + SpeechStarted). finish() must NOT hang!
        let final_ev = tokio::time::timeout(Duration::from_secs(2), coordinator.finish())
            .await
            .expect("finish() with VAD enabled must never hang on a full event queue")
            .unwrap();
        assert_eq!(
            final_ev,
            TranscriptEvent::Final {
                text: "finished without hang".into(),
                refined: false,
            }
        );
        assert_eq!(coordinator.state(), VoiceSessionState::Finished);

        // Drain afterwards: must yield SessionStarted(1) -> SpeechStarted(2) ->
        // VadEndpoint(ExplicitFlush)(3) -> Final(4) in exact order.
        let events = rx.collect_all().await;
        assert_strictly_monotonic_seq(&events);
        assert_eq!(events.len(), 4);
        assert!(matches!(
            events[0].event,
            StreamingVoiceEvent::SessionStarted { .. }
        ));
        assert!(matches!(
            events[1].event,
            StreamingVoiceEvent::SpeechStarted { start_ms: 0 }
        ));
        assert!(matches!(
            events[2].event,
            StreamingVoiceEvent::VadEndpoint {
                reason: EndpointReason::ExplicitFlush,
                ..
            }
        ));
        assert_eq!(events[3].event, StreamingVoiceEvent::Transcript(final_ev));

        server.await.unwrap();
    }

    struct SlowFinishEngine {
        cancel_count: Arc<AtomicUsize>,
        finish_delay: Duration,
    }

    struct SlowFinishSession {
        lifecycle: VoiceSessionStateMachine,
        cancel_count: Arc<AtomicUsize>,
        finish_delay: Duration,
    }

    impl VoiceEngine for SlowFinishEngine {
        fn engine_id(&self) -> &str {
            "mock_slow_streaming"
        }

        fn capabilities(&self) -> VoiceEngineCapabilities {
            VoiceEngineCapabilities {
                tier: VoiceBackendTier::FastCpu,
                streaming: true,
                built_in_vad: false,
                second_pass_refinement: true,
                vocabulary_biasing: false,
                on_demand_runtime: true,
                max_audio_bytes: 4 * 1024 * 1024,
                max_duration_ms: 60_000,
            }
        }

        fn start_session(
            &self,
            config: VoiceSessionConfig,
        ) -> BoxFuture<'_, Result<Box<dyn VoiceSession>, VoiceError>> {
            let cancel_count = Arc::clone(&self.cancel_count);
            let finish_delay = self.finish_delay;
            Box::pin(async move {
                let lifecycle = VoiceSessionStateMachine::new(
                    config.format,
                    config.max_audio_bytes,
                    config.max_duration_ms,
                )?;
                Ok(Box::new(SlowFinishSession {
                    lifecycle,
                    cancel_count,
                    finish_delay,
                }) as Box<dyn VoiceSession>)
            })
        }
    }

    impl VoiceSession for SlowFinishSession {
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
                let p = self.lifecycle.emit_partial(
                    String::new(),
                    format!("ms:{}", self.lifecycle.total_duration_ms()),
                )?;
                Ok(vec![p])
            })
        }

        fn latest_partial(&self) -> Option<TranscriptEvent> {
            self.lifecycle.latest_partial()
        }

        fn flush_endpoint(&mut self) -> BoxFuture<'_, Result<Option<TranscriptEvent>, VoiceError>> {
            Box::pin(async move {
                self.lifecycle.ensure_active()?;
                let end = self.lifecycle.total_duration_ms();
                let ep = self.lifecycle.emit_endpoint(
                    "segment".into(),
                    false,
                    UtteranceRangeMs {
                        start_ms: 0,
                        end_ms: end,
                    },
                )?;
                Ok(Some(ep))
            })
        }

        fn finish(&mut self) -> BoxFuture<'_, Result<TranscriptEvent, VoiceError>> {
            let delay = self.finish_delay;
            Box::pin(async move {
                self.lifecycle.begin_finish()?;
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                self.lifecycle
                    .complete_finish("completed transcript".into(), true)
            })
        }

        fn cancel(&mut self) -> Option<TranscriptEvent> {
            let ev = self.lifecycle.cancel();
            if ev.is_some() {
                self.cancel_count.fetch_add(1, Ordering::SeqCst);
            }
            ev
        }
    }

    #[tokio::test]
    async fn concurrent_cancel_interrupts_inflight_finish_and_never_commits_transcript() {
        let cancel_count = Arc::new(AtomicUsize::new(0));
        let engine = SlowFinishEngine {
            cancel_count: Arc::clone(&cancel_count),
            finish_delay: Duration::from_secs(30),
        };
        let (mut coordinator, rx) = StreamingVoiceCoordinator::start_with_engine(
            &engine,
            StreamingPipelineConfig::default(),
            None,
        )
        .await
        .unwrap();

        coordinator
            .push_audio(AudioChunk::pcm_16khz_mono(vec![8_000i16; 1600], Some(0)).unwrap())
            .await
            .unwrap();

        let cancel_handle = coordinator.cancellation_handle();
        let cancel_task = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(25)).await;
            cancel_handle.cancel();
        });

        let finish_err = coordinator.finish().await.unwrap_err();
        cancel_task.await.unwrap();

        assert_eq!(finish_err, VoiceError::SessionCancelled);
        assert_eq!(coordinator.state(), VoiceSessionState::Cancelled);
        assert_eq!(cancel_count.load(Ordering::SeqCst), 1);
        assert_eq!(coordinator.cancel().await, None);

        let events = rx.collect_all().await;
        assert_strictly_monotonic_seq(&events);
        assert!(
            !events.iter().any(|e| matches!(
                e.event,
                StreamingVoiceEvent::Transcript(TranscriptEvent::Final { .. })
            )),
            "Cancelled session must never emit Final transcript"
        );
        assert_eq!(
            events.last().unwrap().event,
            StreamingVoiceEvent::Transcript(TranscriptEvent::Cancelled)
        );
    }

    #[tokio::test]
    async fn full_event_queue_never_deadlocks_finish_or_cancel_and_always_delivers_terminal() {
        // 1. Capacity-1 event channel completely full (SessionStarted already occupies slot 1):
        //    finish() completes without blocking AND slow consumer still receives Final in order!
        let cancel_count = Arc::new(AtomicUsize::new(0));
        let fast_engine = SlowFinishEngine {
            cancel_count: Arc::clone(&cancel_count),
            finish_delay: Duration::ZERO,
        };
        let cfg = StreamingPipelineConfig {
            session: VoiceSessionConfig {
                vad: None,
                ..Default::default()
            },
            event_channel_capacity: 1,
            command_channel_capacity: 4,
            ..Default::default()
        };
        let (mut coord, rx) = StreamingVoiceCoordinator::start_with_engine(&fast_engine, cfg, None)
            .await
            .unwrap();

        let final_ev = tokio::time::timeout(Duration::from_secs(1), coord.finish())
            .await
            .expect("finish() must never deadlock when bounded event queue is full")
            .unwrap();
        assert_eq!(
            final_ev,
            TranscriptEvent::Final {
                text: "completed transcript".into(),
                refined: true,
            }
        );
        assert_eq!(coord.state(), VoiceSessionState::Finished);

        // Slow consumer draining afterwards must see SessionStarted followed by Final.
        let events = rx.collect_all().await;
        assert_strictly_monotonic_seq(&events);
        assert_eq!(events.len(), 2);
        assert_eq!(events[1].event, StreamingVoiceEvent::Transcript(final_ev));

        // 2. Full queue + backpressured push_audio + concurrent cancel -> no deadlock AND Cancelled delivered!
        let slow_engine = SlowFinishEngine {
            cancel_count: Arc::clone(&cancel_count),
            finish_delay: Duration::from_secs(30),
        };
        let cfg2 = StreamingPipelineConfig {
            event_channel_capacity: 2,
            command_channel_capacity: 4,
            ..Default::default()
        };
        let (mut coord2, rx2) =
            StreamingVoiceCoordinator::start_with_engine(&slow_engine, cfg2, None)
                .await
                .unwrap();

        let cancel_handle = coord2.cancellation_handle();
        let cancel_task = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(25)).await;
            cancel_handle.cancel();
        });

        let push_res = tokio::time::timeout(
            Duration::from_secs(1),
            coord2.push_audio(AudioChunk::pcm_16khz_mono(vec![10_000i16; 1600], Some(0)).unwrap()),
        )
        .await
        .expect("backpressured push_audio must unblock immediately on cancel");
        assert_eq!(push_res.unwrap_err(), VoiceError::SessionCancelled);
        cancel_task.await.unwrap();

        let cancelled = tokio::time::timeout(Duration::from_secs(1), coord2.cancel())
            .await
            .expect("cancel must never deadlock on full event channel");
        assert_eq!(cancelled, Some(TranscriptEvent::Cancelled));
        assert_eq!(cancel_count.load(Ordering::SeqCst), 1);

        // Even though event queue was completely full when cancelled, terminal slot MUST deliver Cancelled!
        let events2 = rx2.collect_all().await;
        assert_strictly_monotonic_seq(&events2);
        assert_eq!(
            events2.last().unwrap().event,
            StreamingVoiceEvent::Transcript(TranscriptEvent::Cancelled)
        );
    }

    #[tokio::test]
    async fn finish_vs_concurrent_cancel_race_keeps_return_state_and_events_consistent() {
        for delay_us in [0u64, 50, 200, 500, 1000, 2000] {
            let cancel_count = Arc::new(AtomicUsize::new(0));
            let engine = SlowFinishEngine {
                cancel_count,
                finish_delay: Duration::from_micros(500),
            };
            let (mut coord, rx) = StreamingVoiceCoordinator::start_with_engine(
                &engine,
                StreamingPipelineConfig {
                    session: VoiceSessionConfig {
                        vad: None,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                None,
            )
            .await
            .unwrap();

            let cancel_handle = coord.cancellation_handle();
            let racer = tokio::spawn(async move {
                if delay_us > 0 {
                    tokio::time::sleep(Duration::from_micros(delay_us)).await;
                }
                cancel_handle.cancel();
            });

            let finish_res = coord.finish().await;
            racer.await.unwrap();
            let final_state = coord.state();
            let events = rx.collect_all().await;
            assert_strictly_monotonic_seq(&events);
            let terminal = &events.last().unwrap().event;

            match finish_res {
                Ok(final_ev) => {
                    assert_eq!(final_state, VoiceSessionState::Finished);
                    assert_eq!(terminal, &StreamingVoiceEvent::Transcript(final_ev));
                    assert_eq!(coord.cancel().await, None);
                }
                Err(VoiceError::SessionCancelled) => {
                    assert_eq!(final_state, VoiceSessionState::Cancelled);
                    assert_eq!(
                        terminal,
                        &StreamingVoiceEvent::Transcript(TranscriptEvent::Cancelled)
                    );
                    assert_eq!(coord.cancel().await, None);
                }
                other => panic!("unexpected finish race outcome: {other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn empty_audio_finish_and_http_error_converge_state_and_events_to_failed() {
        let addr: SocketAddr = "127.0.0.1:9".parse().unwrap();
        let (mut empty_coord, empty_rx) = StreamingVoiceCoordinator::start_with_batch_endpoint(
            loopback_endpoint(addr),
            maka_network::Policy::default(),
            StreamingPipelineConfig::default(),
            None,
        )
        .await
        .unwrap();

        let empty_err = empty_coord.finish().await.unwrap_err();
        assert_eq!(empty_err, VoiceError::EmptyAudio);
        // Must converge to Failed (never remain Active!) so state and Failed event match.
        assert_eq!(empty_coord.state(), VoiceSessionState::Failed);
        assert_eq!(empty_coord.cancel().await, None);
        let empty_events = empty_rx.collect_all().await;
        assert_strictly_monotonic_seq(&empty_events);
        assert!(matches!(
            empty_events.last().unwrap().event,
            StreamingVoiceEvent::Failed { ref code, .. } if code == "voice_empty_audio"
        ));

        // Remote HTTP 500 error also converges to Failed.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let http_addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut req = [0u8; 4096];
            let _ = socket.read(&mut req).await.unwrap();
            let resp = "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 4\r\nConnection: close\r\n\r\nfail";
            socket.write_all(resp.as_bytes()).await.unwrap();
        });

        let (mut batch_coord, rx) = StreamingVoiceCoordinator::start_with_batch_endpoint(
            loopback_endpoint(http_addr),
            maka_network::Policy::default(),
            StreamingPipelineConfig::default(),
            None,
        )
        .await
        .unwrap();
        batch_coord
            .push_audio(AudioChunk::pcm_16khz_mono(vec![6_000i16; 3200], Some(0)).unwrap())
            .await
            .unwrap();
        let err = batch_coord.finish().await.unwrap_err();
        assert_eq!(err.code(), "dictation_service_unavailable");
        assert_eq!(batch_coord.state(), VoiceSessionState::Failed);
        assert_eq!(batch_coord.cancel().await, None);

        let events = rx.collect_all().await;
        assert_strictly_monotonic_seq(&events);
        assert!(matches!(
            events.last().unwrap().event,
            StreamingVoiceEvent::Failed { ref code, .. } if code == "dictation_service_unavailable"
        ));
        server.await.unwrap();
    }

    /// Mock streaming engine without built-in VAD that fingerprints the exact PCM samples
    /// received in each utterance before `flush_endpoint()` to prove chunk-size invariance.
    struct UtteranceFingerprintEngine;
    struct UtteranceFingerprintSession {
        lifecycle: VoiceSessionStateMachine,
        active_samples: Vec<i16>,
        utterances: Vec<String>,
    }

    impl VoiceEngine for UtteranceFingerprintEngine {
        fn engine_id(&self) -> &str {
            "mock_utterance_fingerprint"
        }

        fn capabilities(&self) -> VoiceEngineCapabilities {
            VoiceEngineCapabilities {
                tier: VoiceBackendTier::FastCpu,
                streaming: true,
                built_in_vad: false,
                second_pass_refinement: false,
                vocabulary_biasing: false,
                on_demand_runtime: false,
                max_audio_bytes: 4 * 1024 * 1024,
                max_duration_ms: 60_000,
            }
        }

        fn start_session(
            &self,
            config: VoiceSessionConfig,
        ) -> BoxFuture<'_, Result<Box<dyn VoiceSession>, VoiceError>> {
            Box::pin(async move {
                let lifecycle = VoiceSessionStateMachine::new(
                    config.format,
                    config.max_audio_bytes,
                    config.max_duration_ms,
                )?;
                Ok(Box::new(UtteranceFingerprintSession {
                    lifecycle,
                    active_samples: Vec::new(),
                    utterances: Vec::new(),
                }) as Box<dyn VoiceSession>)
            })
        }
    }

    impl VoiceSession for UtteranceFingerprintSession {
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
                self.active_samples.extend_from_slice(chunk.samples());
                Ok(Vec::new())
            })
        }

        fn latest_partial(&self) -> Option<TranscriptEvent> {
            None
        }

        fn flush_endpoint(&mut self) -> BoxFuture<'_, Result<Option<TranscriptEvent>, VoiceError>> {
            Box::pin(async move {
                self.lifecycle.ensure_active()?;
                let samples = std::mem::take(&mut self.active_samples);
                let active_non_zero: usize = samples.iter().filter(|&&s| s != 0).count();
                let max_amp: i16 = samples.iter().copied().max().unwrap_or(0);
                let text = format!(
                    "len={}:nz={}:max={}",
                    samples.len(),
                    active_non_zero,
                    max_amp
                );
                self.utterances.push(text.clone());
                let ep = self.lifecycle.emit_endpoint(
                    text,
                    false,
                    UtteranceRangeMs {
                        start_ms: 0,
                        end_ms: self.lifecycle.total_duration_ms(),
                    },
                )?;
                Ok(Some(ep))
            })
        }

        fn finish(&mut self) -> BoxFuture<'_, Result<TranscriptEvent, VoiceError>> {
            Box::pin(async move {
                self.lifecycle.begin_finish()?;
                let joined = self.utterances.join("|");
                self.lifecycle.complete_finish(joined, false)
            })
        }

        fn cancel(&mut self) -> Option<TranscriptEvent> {
            self.active_samples.clear();
            self.lifecycle.cancel()
        }
    }

    #[tokio::test]
    async fn streaming_external_vad_multi_utterance_chunk_is_strictly_chunk_size_invariant() {
        let vad_cfg = VadConfig {
            frame_duration_ms: 20,
            speech_threshold: 0.02,
            min_speech_ms: 60,
            silence_hangover_ms: 160,
            max_utterance_ms: 10_000,
        };

        let mut two_utterances = Vec::new();
        two_utterances.extend(vec![5_000i16; 3200]); // 200 ms speech #1 (amp 5000)
        two_utterances.extend(vec![0i16; 4800]); // 300 ms silence -> endpoint #1
        two_utterances.extend(vec![15_000i16; 4800]); // 300 ms speech #2 (amp 15000)
        two_utterances.extend(vec![0i16; 4800]); // 300 ms silence -> endpoint #2

        let mut baseline_endpoints: Option<Vec<String>> = None;
        let mut baseline_final: Option<TranscriptEvent> = None;

        for chunk_size in [two_utterances.len(), 113, 320, 777, 2500] {
            let (mut coordinator, rx) = StreamingVoiceCoordinator::start_with_engine(
                &UtteranceFingerprintEngine,
                StreamingPipelineConfig {
                    session: VoiceSessionConfig {
                        vad: Some(vad_cfg.clone()),
                        ..Default::default()
                    },
                    vad_policy: VadSelectionPolicy::ForceEnergy,
                    ..Default::default()
                },
                None,
            )
            .await
            .unwrap();

            for slice in two_utterances.chunks(chunk_size) {
                coordinator
                    .push_audio(AudioChunk::pcm_16khz_mono(slice.to_vec(), None).unwrap())
                    .await
                    .unwrap();
            }

            let final_ev = coordinator.finish().await.unwrap();
            let events = rx.collect_all().await;
            assert_strictly_monotonic_seq(&events);

            let endpoints: Vec<String> = events
                .iter()
                .filter_map(|e| match &e.event {
                    StreamingVoiceEvent::Transcript(TranscriptEvent::Endpoint { text, .. }) => {
                        Some(text.clone())
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(endpoints.len(), 2);
            assert!(
                endpoints[0].ends_with(":max=5000"),
                "utterance 1 leaked speech2 samples for chunk_size={chunk_size}: {}",
                endpoints[0]
            );
            assert!(
                endpoints[1].ends_with(":max=15000"),
                "utterance 2 did not capture speech2 for chunk_size={chunk_size}: {}",
                endpoints[1]
            );

            if let Some(ref expected) = baseline_endpoints {
                assert_eq!(
                    &endpoints, expected,
                    "endpoint payloads must be identical across chunk_size={chunk_size}"
                );
            } else {
                baseline_endpoints = Some(endpoints);
            }

            if let Some(ref expected_final) = baseline_final {
                assert_eq!(&final_ev, expected_final);
            } else {
                baseline_final = Some(final_ev);
            }
        }
    }

    #[tokio::test]
    async fn streaming_external_vad_preserves_exact_sample_cut_after_non_ms_aligned_flush() {
        // Exact repro from PR review: 20 ms Energy frames, 20 ms hangover.
        // Flush after 1,007 loud samples (not a multiple of 16 samples/ms), then send
        // 960 loud samples + 320 zeros (1,280 total) either as one chunk or as 1,279 + 1.
        // Exact sample slicing must yield the identical 1,280-sample utterance in all cases.
        let vad_cfg = VadConfig {
            frame_duration_ms: 20,
            speech_threshold: 0.02,
            min_speech_ms: 60,
            silence_hangover_ms: 20,
            max_utterance_ms: 10_000,
        };

        let mut second_utterance = Vec::with_capacity(1_280);
        second_utterance.extend(vec![12_000i16; 960]);
        second_utterance.extend(vec![0i16; 320]);

        let patterns: [Vec<usize>; 3] = [vec![1_280], vec![1_279, 1], vec![111, 500, 669]];
        let mut results = Vec::new();

        for splits in patterns {
            let (mut coordinator, rx) = StreamingVoiceCoordinator::start_with_engine(
                &UtteranceFingerprintEngine,
                StreamingPipelineConfig {
                    session: VoiceSessionConfig {
                        vad: Some(vad_cfg.clone()),
                        ..Default::default()
                    },
                    vad_policy: VadSelectionPolicy::ForceEnergy,
                    ..Default::default()
                },
                None,
            )
            .await
            .unwrap();

            // Utterance 1: 1,007 loud samples + explicit flush (shifts sample counter to 1,007).
            coordinator
                .push_audio(AudioChunk::pcm_16khz_mono(vec![8_000i16; 1_007], None).unwrap())
                .await
                .unwrap();
            let _ = coordinator.flush_endpoint().await.unwrap();

            // Utterance 2: feed the exact same 1,280 samples under different chunk splits.
            let mut offset = 0usize;
            for len in splits {
                let slice = second_utterance[offset..offset + len].to_vec();
                offset += len;
                coordinator
                    .push_audio(AudioChunk::pcm_16khz_mono(slice, None).unwrap())
                    .await
                    .unwrap();
            }
            assert_eq!(offset, second_utterance.len());

            let final_ev = coordinator.finish().await.unwrap();
            let events = rx.collect_all().await;
            assert_strictly_monotonic_seq(&events);

            let endpoints: Vec<String> = events
                .iter()
                .filter_map(|e| match &e.event {
                    StreamingVoiceEvent::Transcript(TranscriptEvent::Endpoint { text, .. }) => {
                        Some(text.clone())
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(endpoints.len(), 2);
            assert_eq!(endpoints[0], "len=1007:nz=1007:max=8000");
            assert_eq!(endpoints[1], "len=1280:nz=960:max=12000");
            results.push((endpoints, final_ev));
        }

        assert_eq!(results[0], results[1]);
        assert_eq!(results[0], results[2]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn slow_vad_inference_runs_off_tokio_worker_without_blocking_concurrent_tasks() {
        struct SlowBlockingVad {
            frames_seen: Arc<AtomicUsize>,
        }

        impl VadDetector for SlowBlockingVad {
            fn frame_samples(&self) -> usize {
                512
            }

            fn detect(&mut self, _samples: &[i16]) -> VadDecision {
                std::thread::sleep(Duration::from_millis(15));
                self.frames_seen.fetch_add(1, Ordering::SeqCst);
                VadDecision {
                    is_speech: true,
                    confidence: 0.9,
                    rms_energy: 0.2,
                }
            }

            fn reset(&mut self) {}
        }

        let frames_seen = Arc::new(AtomicUsize::new(0));
        let vad = SlowBlockingVad {
            frames_seen: Arc::clone(&frames_seen),
        };
        let vad_info = ActiveVadInfo {
            backend: VadBackendKind::Custom,
            frame_samples: 512,
            speech_threshold: 0.5,
            fallback_reason: None,
        };
        let cfg = StreamingPipelineConfig {
            session: VoiceSessionConfig {
                vad: Some(VadConfig {
                    frame_duration_ms: 32,
                    speech_threshold: 0.5,
                    min_speech_ms: 32,
                    silence_hangover_ms: 160,
                    max_utterance_ms: 10_000,
                }),
                ..Default::default()
            },
            ..Default::default()
        };

        let (mut coordinator, _rx) = StreamingVoiceCoordinator::start_with_custom_vad(
            &UtteranceFingerprintEngine,
            cfg,
            Box::new(vad),
            vad_info,
        )
        .await
        .unwrap();

        // Spawn a concurrent task on the SAME single-threaded Tokio worker; if VAD ran
        // synchronously on the worker, this timer loop could not tick during the 10-frame
        // (~150 ms) blocking VAD run.
        let ticks = Arc::new(AtomicUsize::new(0));
        let ticks_bg = Arc::clone(&ticks);
        let ticker = tokio::spawn(async move {
            for _ in 0..8 {
                tokio::time::sleep(Duration::from_millis(10)).await;
                ticks_bg.fetch_add(1, Ordering::SeqCst);
            }
        });

        coordinator
            .push_audio(AudioChunk::pcm_16khz_mono(vec![8_000i16; 512 * 10], Some(0)).unwrap())
            .await
            .unwrap();
        let observed_ticks_during_vad = ticks.load(Ordering::SeqCst);
        ticker.await.unwrap();
        let _ = coordinator.cancel().await;

        assert_eq!(frames_seen.load(Ordering::SeqCst), 10);
        assert!(
            observed_ticks_during_vad >= 3,
            "expected single-threaded Tokio worker to remain responsive during blocking VAD, got {observed_ticks_during_vad} ticks"
        );
    }

    #[tokio::test]
    async fn panicking_vad_worker_fails_session_emits_single_failed_event_and_rejects_further_pushes()
     {
        struct PanicOnSecondFrameVad {
            calls: usize,
        }

        impl VadDetector for PanicOnSecondFrameVad {
            fn frame_samples(&self) -> usize {
                320
            }

            fn detect(&mut self, _samples: &[i16]) -> VadDecision {
                self.calls += 1;
                if self.calls == 2 {
                    panic!("simulated vad detector panic on second chunk");
                }
                VadDecision {
                    is_speech: true,
                    confidence: 0.9,
                    rms_energy: 0.2,
                }
            }

            fn reset(&mut self) {}
        }

        let vad_info = ActiveVadInfo {
            backend: VadBackendKind::Custom,
            frame_samples: 320,
            speech_threshold: 0.5,
            fallback_reason: None,
        };
        let cfg = StreamingPipelineConfig {
            session: VoiceSessionConfig {
                vad: Some(VadConfig {
                    frame_duration_ms: 20,
                    speech_threshold: 0.5,
                    min_speech_ms: 20,
                    silence_hangover_ms: 160,
                    max_utterance_ms: 10_000,
                }),
                ..Default::default()
            },
            ..Default::default()
        };

        let (mut coordinator, rx) = StreamingVoiceCoordinator::start_with_custom_vad(
            &UtteranceFingerprintEngine,
            cfg,
            Box::new(PanicOnSecondFrameVad { calls: 0 }),
            vad_info,
        )
        .await
        .unwrap();

        // First chunk succeeds.
        coordinator
            .push_audio(AudioChunk::pcm_16khz_mono(vec![8_000i16; 320], Some(0)).unwrap())
            .await
            .unwrap();

        // Second chunk panics inside VadDetector::detect() -> MUST propagate backend failure!
        let err = coordinator
            .push_audio(AudioChunk::pcm_16khz_mono(vec![8_000i16; 320], Some(20)).unwrap())
            .await
            .unwrap_err();
        assert_eq!(err.code(), "voice_backend_error");
        assert_eq!(coordinator.state(), VoiceSessionState::Failed);

        // Further pushes, flush, and finish MUST all be rejected; cancel() returns None.
        assert_eq!(
            coordinator
                .push_audio(AudioChunk::pcm_16khz_mono(vec![8_000i16; 320], Some(40)).unwrap())
                .await
                .unwrap_err(),
            VoiceError::SessionFinished
        );
        assert_eq!(
            coordinator.flush_endpoint().await.unwrap_err(),
            VoiceError::SessionFinished
        );
        assert_eq!(
            coordinator.finish().await.unwrap_err(),
            VoiceError::SessionFinished
        );
        assert_eq!(coordinator.cancel().await, None);

        let events = rx.collect_all().await;
        assert_strictly_monotonic_seq(&events);
        let failed_events: Vec<_> = events
            .iter()
            .filter(|e| matches!(e.event, StreamingVoiceEvent::Failed { .. }))
            .collect();
        assert_eq!(failed_events.len(), 1);
        assert!(matches!(
            events.last().unwrap().event,
            StreamingVoiceEvent::Failed { ref code, .. } if code == "voice_backend_error"
        ));
        assert!(!events.iter().any(|e| matches!(
            e.event,
            StreamingVoiceEvent::Transcript(
                TranscriptEvent::Final { .. } | TranscriptEvent::Cancelled
            )
        )));
    }

    #[tokio::test]
    async fn panicking_vad_worker_during_finish_flush_propagates_backend_failure() {
        struct PanicOnResetVad;

        impl VadDetector for PanicOnResetVad {
            fn frame_samples(&self) -> usize {
                320
            }

            fn detect(&mut self, _samples: &[i16]) -> VadDecision {
                VadDecision {
                    is_speech: true,
                    confidence: 0.9,
                    rms_energy: 0.2,
                }
            }

            fn reset(&mut self) {
                panic!("simulated vad detector panic on flush reset");
            }
        }

        let vad_info = ActiveVadInfo {
            backend: VadBackendKind::Custom,
            frame_samples: 320,
            speech_threshold: 0.5,
            fallback_reason: None,
        };
        let cfg = StreamingPipelineConfig {
            session: VoiceSessionConfig {
                vad: Some(VadConfig {
                    frame_duration_ms: 20,
                    speech_threshold: 0.5,
                    min_speech_ms: 20,
                    silence_hangover_ms: 160,
                    max_utterance_ms: 10_000,
                }),
                ..Default::default()
            },
            ..Default::default()
        };

        let (mut coordinator, rx) = StreamingVoiceCoordinator::start_with_custom_vad(
            &UtteranceFingerprintEngine,
            cfg,
            Box::new(PanicOnResetVad),
            vad_info,
        )
        .await
        .unwrap();

        coordinator
            .push_audio(AudioChunk::pcm_16khz_mono(vec![8_000i16; 320], Some(0)).unwrap())
            .await
            .unwrap();

        // finish() triggers tracker.flush_exact() -> detector.reset() panics -> backend error!
        let err = coordinator.finish().await.unwrap_err();
        assert_eq!(err.code(), "voice_backend_error");
        assert_eq!(coordinator.state(), VoiceSessionState::Failed);
        assert_eq!(coordinator.cancel().await, None);

        let events = rx.collect_all().await;
        assert_strictly_monotonic_seq(&events);
        assert!(matches!(
            events.last().unwrap().event,
            StreamingVoiceEvent::Failed { ref code, .. } if code == "voice_backend_error"
        ));
    }

    #[tokio::test]
    async fn custom_silero_vad_drives_streaming_engine_endpoints_and_drop_cancels_cleanly() {
        struct MockSilero;
        impl SileroInferenceBackend for MockSilero {
            fn infer_step(
                &mut self,
                input: &[f32; SILERO_V5_INPUT_LEN],
                _state: &mut [f32; SILERO_V5_STATE_LEN],
                _sample_rate: i64,
            ) -> Result<f32, VoiceError> {
                let rms = (input[64..].iter().map(|v| v * v).sum::<f32>() / 512.0).sqrt();
                Ok(if rms >= 0.05 { 0.95 } else { 0.01 })
            }
        }

        let cancel_count = Arc::new(AtomicUsize::new(0));
        let engine = SlowFinishEngine {
            cancel_count: Arc::clone(&cancel_count),
            finish_delay: Duration::from_secs(30),
        };
        let vad = SileroVadDetector::with_backend(MockSilero, 0.5).unwrap();
        let vad_info = ActiveVadInfo {
            backend: VadBackendKind::SileroV5,
            frame_samples: SILERO_V5_FRAME_SAMPLES,
            speech_threshold: 0.5,
            fallback_reason: None,
        };
        let cfg = StreamingPipelineConfig {
            session: VoiceSessionConfig {
                vad: Some(VadConfig {
                    frame_duration_ms: 32,
                    speech_threshold: 0.5,
                    min_speech_ms: 64,
                    silence_hangover_ms: 160,
                    max_utterance_ms: 5_000,
                }),
                ..Default::default()
            },
            ..Default::default()
        };

        let (coordinator, rx) =
            StreamingVoiceCoordinator::start_with_custom_vad(&engine, cfg, Box::new(vad), vad_info)
                .await
                .unwrap();

        let mut raw_pcm = Vec::new();
        for s in synth_pcm_utterance() {
            raw_pcm.extend_from_slice(&s.to_le_bytes());
        }
        coordinator
            .push_pcm16_le_bytes(&raw_pcm, Some(0))
            .await
            .unwrap();

        // Drop the coordinator without finishing -> must cancel session and deliver Cancelled.
        drop(coordinator);
        let events = rx.collect_all().await;
        assert_strictly_monotonic_seq(&events);
        assert_eq!(cancel_count.load(Ordering::SeqCst), 1);
        assert!(
            events
                .iter()
                .any(|e| matches!(e.event, StreamingVoiceEvent::SpeechStarted { .. }))
        );
        assert!(events.iter().any(|e| matches!(
            e.event,
            StreamingVoiceEvent::VadEndpoint {
                reason: EndpointReason::SilenceHangover,
                ..
            }
        )));
        assert!(events.iter().any(|e| matches!(
            e.event,
            StreamingVoiceEvent::Transcript(TranscriptEvent::Endpoint { .. })
        )));
        assert_eq!(
            events.last().unwrap().event,
            StreamingVoiceEvent::Transcript(TranscriptEvent::Cancelled)
        );
    }

    #[tokio::test]
    async fn single_large_chunk_with_multiple_utterances_preserves_vad_chronology() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let vad_cfg = VadConfig {
            frame_duration_ms: 20,
            speech_threshold: 0.02,
            min_speech_ms: 60,
            silence_hangover_ms: 160,
            max_utterance_ms: 10_000,
        };
        let (mut coordinator, rx) = StreamingVoiceCoordinator::start_with_batch_endpoint(
            loopback_endpoint(addr),
            maka_network::Policy::default(),
            StreamingPipelineConfig {
                session: VoiceSessionConfig {
                    vad: Some(vad_cfg),
                    ..Default::default()
                },
                vad_policy: VadSelectionPolicy::ForceEnergy,
                ..Default::default()
            },
            None,
        )
        .await
        .unwrap();

        let mut two_utterances = Vec::new();
        two_utterances.extend(vec![10_000i16; 3200]); // 200 ms speech #1
        two_utterances.extend(vec![0i16; 4800]); // 300 ms silence -> endpoint #1
        two_utterances.extend(vec![10_000i16; 3200]); // 200 ms speech #2
        two_utterances.extend(vec![0i16; 4800]); // 300 ms silence -> endpoint #2

        coordinator
            .push_audio(AudioChunk::pcm_16khz_mono(two_utterances, Some(0)).unwrap())
            .await
            .unwrap();
        assert_eq!(coordinator.cancel().await, Some(TranscriptEvent::Cancelled));

        let events = rx.collect_all().await;
        assert_strictly_monotonic_seq(&events);
        let vad_timeline: Vec<&str> = events
            .iter()
            .filter_map(|e| match &e.event {
                StreamingVoiceEvent::SpeechStarted { .. } => Some("start"),
                StreamingVoiceEvent::VadEndpoint { .. } => Some("end"),
                _ => None,
            })
            .collect();
        assert_eq!(vad_timeline, vec!["start", "end", "start", "end"]);
    }
}
