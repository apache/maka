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
//! - Bounded command and event channels for explicit backpressure
//! - Chunk-size invariance across arbitrary incoming PCM frame sizes
//! - Cancel-safe and drop-safe shutdown (interrupting in-flight `finish()` immediately,
//!   releasing buffered PCM audio, and never committing stale transcripts)
//! - Zero regression to existing single-shot dictation (`execute_transcription()`)

use super::ResolvedEndpoint;
use super::assets::VoiceAssetManager;
use super::batch_adapter::BatchTranscriberEngine;
use super::silero_vad::{
    ActiveVadInfo, DEFAULT_SILERO_SPEECH_THRESHOLD, VadSelectionPolicy, resolve_vad_detector,
};
use super::streaming::{
    AudioChunk, TranscriptEvent, UtteranceRangeMs, VoiceBackendTier, VoiceEngine,
    VoiceEngineCapabilities, VoiceError, VoiceSession, VoiceSessionConfig, VoiceSessionState,
};
use super::vad::{EndpointEvent, EndpointReason, EndpointTracker, VadDetector};
use serde::{Deserialize, Serialize};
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

/// Receiver half of the bounded, strictly ordered streaming voice event channel.
pub struct StreamingEventReceiver {
    rx: mpsc::Receiver<SequencedVoiceEvent>,
}

impl StreamingEventReceiver {
    pub async fn recv(&mut self) -> Option<SequencedVoiceEvent> {
        self.rx.recv().await
    }

    pub fn try_recv(&mut self) -> Result<SequencedVoiceEvent, mpsc::error::TryRecvError> {
        self.rx.try_recv()
    }

    /// Drain all remaining events until the coordinator closes the channel.
    pub async fn collect_all(mut self) -> Vec<SequencedVoiceEvent> {
        let mut events = Vec::new();
        while let Some(ev) = self.rx.recv().await {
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

/// Owning control handle for an active streaming voice session.
///
/// Dropping the coordinator automatically signals cancellation so the background
/// coordinator task immediately cancels the underlying `VoiceSession`, frees any
/// buffered PCM samples, and exits without leaving orphan tasks.
pub struct StreamingVoiceCoordinator {
    engine_id: String,
    tier: VoiceBackendTier,
    vad_info: Option<ActiveVadInfo>,
    format: super::streaming::AudioFormat,
    cmd_tx: mpsc::Sender<CoordinatorCommand>,
    cancel_token: CancellationToken,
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
    pub async fn start_with_engine(
        engine: &dyn VoiceEngine,
        config: StreamingPipelineConfig,
        assets: Option<&VoiceAssetManager>,
    ) -> Result<(Self, StreamingEventReceiver), VoiceError> {
        config.validate()?;
        let caps = engine.capabilities();
        let (tracker, vad_info) = match config.session.vad.clone() {
            Some(vad_cfg) if !caps.built_in_vad => {
                let resolved = resolve_vad_detector(
                    &vad_cfg,
                    config.silero_threshold,
                    config.vad_policy,
                    assets,
                )?;
                let tracker = EndpointTracker::new(vad_cfg, resolved.detector)?;
                (Some(tracker), Some(resolved.info))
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
        let session = engine.start_session(config.session).await?;

        let (cmd_tx, cmd_rx) = mpsc::channel(config.command_channel_capacity);
        let (event_tx, event_rx) = mpsc::channel(config.event_channel_capacity);
        let cancel_token = CancellationToken::new();
        let (state_tx, state_rx) = watch::channel(VoiceSessionState::Active);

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
            tracker,
            cmd_rx,
            event_tx,
            cancel_token: cancel_token.clone(),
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
                state_rx,
                task_handle: Some(task_handle),
            },
            StreamingEventReceiver { rx: event_rx },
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
            return Err(VoiceError::SessionCancelled);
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
    tracker: Option<EndpointTracker<Box<dyn VadDetector>>>,
    cmd_rx: mpsc::Receiver<CoordinatorCommand>,
    event_tx: mpsc::Sender<SequencedVoiceEvent>,
    cancel_token: CancellationToken,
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
        let envelope = self.next_envelope(event);
        tokio::select! {
            biased;
            _ = self.cancel_token.cancelled() => Err(()),
            res = self.event_tx.send(envelope) => {
                let _ = res;
                Ok(())
            }
        }
    }

    async fn emit_terminal(&mut self, event: StreamingVoiceEvent) {
        let envelope = self.next_envelope(event);
        let _ = self.event_tx.send(envelope).await;
    }

    fn finalize_cancelled(&mut self) -> Option<TranscriptEvent> {
        if let Some(tracker) = &mut self.tracker {
            tracker.reset();
        }
        let cancelled = self.session.cancel();
        let _ = self.state_tx.send(self.session.state());
        if let Some(ref ev) = cancelled {
            // Use try_send so a slow or paused consumer can never deadlock cancel().
            let envelope = self.next_envelope(StreamingVoiceEvent::Transcript(ev.clone()));
            let _ = self.event_tx.try_send(envelope);
        }
        cancelled
    }

    async fn handle_push_audio(&mut self, chunk: AudioChunk) -> Result<(), VoiceError> {
        let samples_for_vad = self.tracker.as_ref().map(|_| chunk.samples().to_vec());

        let session_events = tokio::select! {
            biased;
            _ = self.cancel_token.cancelled() => return Err(VoiceError::SessionCancelled),
            res = self.session.push_audio(chunk) => res?,
        };

        let vad_events = match (&mut self.tracker, samples_for_vad) {
            (Some(tracker), Some(samples)) => tracker.push_samples(&samples),
            _ => Vec::new(),
        };

        // Preserve exact chronological order of VAD transitions even when a large chunk spans
        // multiple utterances. Emit session transcript events (e.g. Partial) before the first
        // VAD endpoint in this chunk, or after any SpeechStarted when no endpoint occurred.
        let session_already_emitted_endpoint = session_events
            .iter()
            .any(|ev| matches!(ev, TranscriptEvent::Endpoint { .. }));
        let mut pending_session_events = Some(session_events);

        for ev in vad_events {
            match ev {
                EndpointEvent::SpeechStarted { start_ms } => {
                    if self
                        .emit_cancellable(StreamingVoiceEvent::SpeechStarted { start_ms })
                        .await
                        .is_err()
                    {
                        return Err(VoiceError::SessionCancelled);
                    }
                }
                EndpointEvent::EndpointReached { range_ms, reason } => {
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
                    if self.capabilities.streaming
                        && !self.capabilities.built_in_vad
                        && !session_already_emitted_endpoint
                    {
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

    async fn handle_flush_endpoint(&mut self) -> Result<Option<TranscriptEvent>, VoiceError> {
        if let Some(tracker) = &mut self.tracker
            && let Some(EndpointEvent::EndpointReached { range_ms, reason }) = tracker.flush()
            && self
                .emit_cancellable(StreamingVoiceEvent::VadEndpoint { range_ms, reason })
                .await
                .is_err()
        {
            return Err(VoiceError::SessionCancelled);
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

    async fn handle_finish(&mut self) -> Result<TranscriptEvent, VoiceError> {
        if let Some(tracker) = &mut self.tracker
            && let Some(EndpointEvent::EndpointReached { range_ms, reason }) = tracker.flush()
            && self
                .emit_cancellable(StreamingVoiceEvent::VadEndpoint { range_ms, reason })
                .await
                .is_err()
        {
            return Err(VoiceError::SessionCancelled);
        }

        let _ = self.state_tx.send(VoiceSessionState::Finishing);
        let outcome = tokio::select! {
            biased;
            _ = self.cancel_token.cancelled() => return Err(VoiceError::SessionCancelled),
            res = self.session.finish() => res,
        };

        match outcome {
            Ok(final_event) => {
                let _ = self.state_tx.send(self.session.state());
                self.emit_terminal(StreamingVoiceEvent::Transcript(final_event.clone()))
                    .await;
                Ok(final_event)
            }
            Err(err) => {
                let _ = self.state_tx.send(self.session.state());
                self.emit_terminal(StreamingVoiceEvent::Failed {
                    code: err.code().to_owned(),
                    message: err.to_string(),
                })
                .await;
                Err(err)
            }
        }
    }
}

async fn run_coordinator_loop(mut actor: CoordinatorActor) -> Option<TranscriptEvent> {
    loop {
        let cmd = tokio::select! {
            biased;
            _ = actor.cancel_token.cancelled() => {
                return actor.finalize_cancelled();
            }
            maybe_cmd = actor.cmd_rx.recv() => {
                match maybe_cmd {
                    Some(cmd) => cmd,
                    None => {
                        return actor.finalize_cancelled();
                    }
                }
            }
        };

        match cmd {
            CoordinatorCommand::PushAudio { chunk, reply } => {
                let res = actor.handle_push_audio(chunk).await;
                let cancelled = matches!(res, Err(VoiceError::SessionCancelled))
                    || actor.cancel_token.is_cancelled();
                let _ = reply.send(res);
                if cancelled {
                    return actor.finalize_cancelled();
                }
            }
            CoordinatorCommand::FlushEndpoint { reply } => {
                let res = actor.handle_flush_endpoint().await;
                let cancelled = matches!(res, Err(VoiceError::SessionCancelled))
                    || actor.cancel_token.is_cancelled();
                let _ = reply.send(res);
                if cancelled {
                    return actor.finalize_cancelled();
                }
            }
            CoordinatorCommand::Finish { reply } => {
                let res = actor.handle_finish().await;
                if matches!(res, Err(VoiceError::SessionCancelled))
                    || actor.cancel_token.is_cancelled()
                {
                    let cancelled = actor.finalize_cancelled();
                    let _ = reply.send(Err(VoiceError::SessionCancelled));
                    return cancelled;
                }
                let _ = reply.send(res);
                return None;
            }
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
    use crate::dictation::streaming::{
        VOICE_SAMPLE_RATE_HZ, VoiceEngineCapabilities, VoiceSessionStateMachine,
    };
    use crate::dictation::vad::VadConfig;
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

    struct SlowFinishEngine {
        cancel_count: Arc<AtomicUsize>,
    }

    struct SlowFinishSession {
        lifecycle: VoiceSessionStateMachine,
        cancel_count: Arc<AtomicUsize>,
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
            Box::pin(async move {
                let lifecycle = VoiceSessionStateMachine::new(
                    config.format,
                    config.max_audio_bytes,
                    config.max_duration_ms,
                )?;
                Ok(Box::new(SlowFinishSession {
                    lifecycle,
                    cancel_count,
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
            Box::pin(async move {
                self.lifecycle.begin_finish()?;
                tokio::time::sleep(Duration::from_secs(30)).await;
                self.lifecycle
                    .complete_finish("should never commit".into(), true)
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
        // Subsequent cancel is idempotent and returns None.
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

        // Feed speech + hangover silence via raw PCM16 LE bytes to exercise byte decoding path.
        let mut raw_pcm = Vec::new();
        for s in synth_pcm_utterance() {
            raw_pcm.extend_from_slice(&s.to_le_bytes());
        }
        coordinator
            .push_pcm16_le_bytes(&raw_pcm, Some(0))
            .await
            .unwrap();

        // Drop the coordinator without finishing -> must cancel session and close channel cleanly.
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
        let _ = VOICE_SAMPLE_RATE_HZ;
    }

    #[tokio::test]
    async fn slow_consumer_backpressure_never_deadlocks_cancel_and_http_error_emits_failed() {
        // 1. Bounded event channel (capacity = 2) filled without reading -> cancel completes immediately.
        let cancel_count = Arc::new(AtomicUsize::new(0));
        let engine = SlowFinishEngine {
            cancel_count: Arc::clone(&cancel_count),
        };
        let cfg = StreamingPipelineConfig {
            event_channel_capacity: 2,
            command_channel_capacity: 4,
            ..Default::default()
        };
        let (mut coordinator, _paused_rx) =
            StreamingVoiceCoordinator::start_with_engine(&engine, cfg, None)
                .await
                .unwrap();

        // Trigger backpressure by emitting 2 events into a capacity-2 channel already holding
        // SessionStarted (slot 1), then cancel concurrently to verify immediate unblock with zero deadlock.
        let cancel_handle = coordinator.cancellation_handle();
        let cancel_task = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(25)).await;
            cancel_handle.cancel();
        });

        let push_res = tokio::time::timeout(
            Duration::from_secs(1),
            coordinator
                .push_audio(AudioChunk::pcm_16khz_mono(vec![10_000i16; 1600], Some(0)).unwrap()),
        )
        .await
        .expect("backpressured push_audio must unblock immediately on cancel");
        assert_eq!(push_res.unwrap_err(), VoiceError::SessionCancelled);
        cancel_task.await.unwrap();

        let cancelled = tokio::time::timeout(Duration::from_secs(1), coordinator.cancel())
            .await
            .expect("cancel must never deadlock on full event channel");
        assert_eq!(cancelled, Some(TranscriptEvent::Cancelled));
        assert_eq!(cancel_count.load(Ordering::SeqCst), 1);

        // 2. Remote HTTP 500 error converges session to Failed and emits terminal Failed event.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut req = [0u8; 4096];
            let _ = socket.read(&mut req).await.unwrap();
            let resp = "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 4\r\nConnection: close\r\n\r\nfail";
            socket.write_all(resp.as_bytes()).await.unwrap();
        });

        let (mut batch_coord, rx) = StreamingVoiceCoordinator::start_with_batch_endpoint(
            loopback_endpoint(addr),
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

        // Two distinct utterances inside a single chunk.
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
