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
use super::{Call, FinalSpeech};
use maka_agent_facts::{
    configuration::{ConnectionVersionBasis, policy::DictationProtocol},
    durable::{CallSpeaker, FactId, UnixMillis},
    tool_call::call_fact_id as fact_id,
};
use maka_host_runtime::application::{Attachments, NativeRequest};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::sync::mpsc;

pub(crate) const DEFAULT_STATUS_TIMEOUT: Duration = Duration::from_secs(3);
pub(crate) const DEFAULT_WAIT_TIMEOUT: Duration = Duration::from_secs(6);
pub(crate) const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_ERROR_REASON_CHARS: usize = 240;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum SidecarAsrTarget {
    LocalNative {
        model_id: Option<String>,
        language: Option<String>,
    },
    Connection {
        basis: ConnectionVersionBasis,
        protocol: DictationProtocol,
        model: Option<String>,
        language: Option<String>,
        prompt: Option<String>,
    },
}

impl SidecarAsrTarget {
    pub(crate) fn transcribe_payload(&self, audio: String) -> Value {
        match self {
            Self::LocalNative { model_id, language } => {
                let mut payload = json!({
                    "localNative": true,
                    "audio": audio,
                });
                if let Some(model) = model_id {
                    payload["model"] = Value::String(model.clone());
                }
                if let Some(lang) = language {
                    payload["language"] = Value::String(lang.clone());
                }
                payload
            }
            Self::Connection {
                basis,
                protocol,
                model,
                language,
                prompt,
            } => {
                let mut payload = json!({
                    "connection": basis,
                    "audio": audio,
                    "protocol": protocol,
                });
                if let Some(model) = model {
                    payload["model"] = Value::String(model.clone());
                }
                if let Some(lang) = language {
                    payload["language"] = Value::String(lang.clone());
                }
                if let Some(prompt) = prompt {
                    payload["prompt"] = Value::String(prompt.clone());
                }
                payload
            }
        }
    }
}

fn non_empty_str(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

pub(crate) fn parse_dictation_status(status: &Value) -> Option<SidecarAsrTarget> {
    let policy = status.get("policy")?;
    let language = non_empty_str(policy.get("language"));
    let prompt = non_empty_str(policy.get("prompt"));
    // Require an explicit user-configured dictation target; never auto-upload
    // realtime speech to an implicitly resolved cloud chat connection.
    let target = policy.get("target").filter(|v| !v.is_null())?;
    let kind = target.get("kind").and_then(Value::as_str)?;

    match kind {
        "local_native" => {
            let local = status.get("localNative")?;
            if local.get("ready").and_then(Value::as_bool) != Some(true) {
                return None;
            }
            let model_id = non_empty_str(local.get("modelId"))
                .or_else(|| non_empty_str(target.get("modelId")));
            Some(SidecarAsrTarget::LocalNative { model_id, language })
        }
        "connection" => {
            let resolved = status.get("resolved")?;
            if resolved.get("ready").and_then(Value::as_bool) != Some(true) {
                return None;
            }
            if let Some(target_id) = non_empty_str(target.get("connectionId"))
                && non_empty_str(resolved.get("connectionId")).as_deref()
                    != Some(target_id.as_str())
            {
                return None;
            }
            let basis: ConnectionVersionBasis =
                serde_json::from_value(resolved.get("basis")?.clone()).ok()?;
            let protocol: DictationProtocol =
                serde_json::from_value(resolved.get("protocol")?.clone()).ok()?;
            let model = non_empty_str(resolved.get("model"));
            Some(SidecarAsrTarget::Connection {
                basis,
                protocol,
                model,
                language,
                prompt,
            })
        }
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum UserTranscriptCapability {
    ProtocolNative,
    SidecarAsr(SidecarAsrTarget),
    Unavailable,
}

impl UserTranscriptCapability {
    pub(crate) async fn resolve(emits_user_transcript: bool, request: &NativeRequest) -> Self {
        if emits_user_transcript {
            return Self::ProtocolNative;
        }
        match detect_target(request).await {
            Some(target) => Self::SidecarAsr(target),
            None => Self::Unavailable,
        }
    }

    pub(crate) fn allows_voice_choices(&self) -> bool {
        !matches!(self, Self::Unavailable)
    }

    pub(crate) fn uses_sidecar(&self) -> bool {
        matches!(self, Self::SidecarAsr(_))
    }

    pub(crate) fn into_sidecar_target(self) -> Option<SidecarAsrTarget> {
        match self {
            Self::SidecarAsr(target) => Some(target),
            Self::ProtocolNative | Self::Unavailable => None,
        }
    }
}

pub(crate) async fn detect_target(request: &NativeRequest) -> Option<SidecarAsrTarget> {
    let call = match request.call(
        "settings",
        0,
        "dictationStatus".into(),
        json!({}),
        Attachments::new(),
    ) {
        Ok(fut) => fut,
        Err(error) => {
            tracing::debug!(%error, "Sidecar ASR unavailable: settings import not ready");
            return None;
        }
    };
    match tokio::time::timeout(DEFAULT_STATUS_TIMEOUT, call).await {
        Ok(Ok(status)) => parse_dictation_status(&status),
        Ok(Err(error)) => {
            tracing::warn!(%error, "Sidecar ASR dictationStatus check failed");
            None
        }
        Err(_) => {
            tracing::warn!("Sidecar ASR dictationStatus check timed out");
            None
        }
    }
}

#[derive(Debug)]
pub(crate) enum SidecarInput {
    Started {
        turn_id: u64,
        occurred_at: UnixMillis,
    },
    Audio {
        turn_id: u64,
        audio: String,
    },
    Failed {
        turn_id: u64,
        reason: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SidecarAsrError {
    Timeout(String),
    EmptyTranscript(String),
    ServiceError(String),
}

impl SidecarAsrError {
    pub(crate) fn to_evidence_error(&self) -> VoiceChoiceEvidenceError {
        match self {
            Self::Timeout(reason) => VoiceChoiceEvidenceError::SidecarAsrTimeout(reason.clone()),
            Self::EmptyTranscript(reason) => {
                VoiceChoiceEvidenceError::EmptyUserTranscript(reason.clone())
            }
            Self::ServiceError(reason) => {
                VoiceChoiceEvidenceError::SidecarAsrFailed(reason.clone())
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum VoiceChoiceEvidenceError {
    SidecarAsrFailed(String),
    SidecarAsrTimeout(String),
    EmptyUserTranscript(String),
    SupersededByNewUtterance,
    MissingUserUtterance,
}

impl VoiceChoiceEvidenceError {
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::SidecarAsrFailed(_) => "sidecar_asr_failed",
            Self::SidecarAsrTimeout(_) => "sidecar_asr_timeout",
            Self::EmptyUserTranscript(_) => "empty_user_transcript",
            Self::SupersededByNewUtterance => "user_utterance_superseded",
            Self::MissingUserUtterance => "missing_user_utterance",
        }
    }

    pub(crate) fn to_tool_error_json(&self) -> String {
        let (reason, action) = match self {
            Self::SidecarAsrFailed(detail) => (
                detail.as_str(),
                "Tell the user briefly that voice transcription failed, so you cannot submit this choice card by voice right now. Ask them to click the option directly in the UI or try again later. Do not retry RespondBakaChoice for this utterance.",
            ),
            Self::SidecarAsrTimeout(detail) => (
                detail.as_str(),
                "Tell the user briefly that voice transcription timed out, so you cannot submit this choice card by voice right now. Ask them to click the option directly in the UI or speak again in a moment. Do not retry RespondBakaChoice without a new user utterance.",
            ),
            Self::EmptyUserTranscript(detail) => (
                detail.as_str(),
                "Tell the user briefly that their spoken confirmation could not be transcribed clearly, so you cannot submit this choice card yet. Ask them to click the option in the UI or repeat their choice clearly. Do not retry RespondBakaChoice until they speak again.",
            ),
            Self::SupersededByNewUtterance => (
                "The user started speaking again before transcription of the previous utterance finished.",
                "Do not submit the previous choice yet. Re-evaluate based on the user's latest utterance or ask them to click the option directly in the UI. Do not retry RespondBakaChoice for the superseded utterance.",
            ),
            Self::MissingUserUtterance => (
                "No verified user speech utterance is available to confirm this choice card.",
                "Wait for the user to explicitly speak their confirmation or click the choice card in the UI. Do not retry RespondBakaChoice until the user responds.",
            ),
        };
        json!({
            "error": self.code(),
            "reason": reason,
            "action": action,
            "retryable": false,
        })
        .to_string()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum UserTranscriptState {
    Idle,
    InFlight {
        turn_id: u64,
    },
    Ready {
        turn_id: u64,
        fact_id: FactId,
    },
    TypedReady {
        fact_id: FactId,
        dropped_watermark: u64,
    },
    Failed {
        turn_id: u64,
        error: SidecarAsrError,
    },
}

#[derive(Default)]
pub(crate) struct UserTranscriptTracker {
    state: UserTranscriptState,
    latest_turn_id: Option<u64>,
    started_at_by_turn: BTreeMap<u64, UnixMillis>,
}

impl Default for UserTranscriptState {
    fn default() -> Self {
        Self::Idle
    }
}

impl UserTranscriptTracker {
    pub(crate) fn state(&self) -> &UserTranscriptState {
        &self.state
    }

    pub(crate) fn note_protocol_user_transcript(&mut self, sealed: Option<FactId>) {
        let turn_id = self.latest_turn_id.map_or(1, |id| id.saturating_add(1));
        self.latest_turn_id = Some(turn_id);
        self.state = match sealed {
            Some(fact_id) => UserTranscriptState::Ready { turn_id, fact_id },
            None => UserTranscriptState::Idle,
        };
    }

    pub(crate) fn note_typed_user_text(&mut self, sealed: Option<FactId>, dropped_watermark: u64) {
        // Typed text must never advance latest_turn_id, so subsequent sidecar speech turns
        // starting at turn_id=1 (or continuing monotonically) are never rejected as stale.
        if let Some(fact_id) = sealed {
            self.state = UserTranscriptState::TypedReady {
                fact_id,
                dropped_watermark,
            };
        }
    }

    pub(crate) fn note_speech_started(&mut self, turn_id: u64, occurred_at: UnixMillis) {
        if self.latest_turn_id.is_some_and(|latest| turn_id < latest) {
            return;
        }
        self.latest_turn_id = Some(turn_id);
        self.started_at_by_turn.insert(turn_id, occurred_at);
        let floor = turn_id.saturating_sub(16);
        self.started_at_by_turn.retain(|&id, _| id >= floor);
        self.state = UserTranscriptState::InFlight { turn_id };
    }

    pub(crate) fn latest_turn_id(&self) -> Option<u64> {
        self.latest_turn_id
    }

    fn speech_turn_supersedes_current(&self, turn_id: u64) -> bool {
        match self.latest_turn_id {
            None => true,
            Some(latest) if turn_id > latest => true,
            Some(latest) if turn_id == latest => {
                !matches!(self.state, UserTranscriptState::TypedReady { .. })
            }
            Some(_) => false,
        }
    }

    pub(crate) fn note_speech_audio(&mut self, turn_id: u64) -> Option<UnixMillis> {
        let Some(occurred_at) = self.started_at_by_turn.remove(&turn_id) else {
            if self.speech_turn_supersedes_current(turn_id) {
                self.latest_turn_id = Some(turn_id);
                self.state = UserTranscriptState::Failed {
                    turn_id,
                    error: SidecarAsrError::ServiceError(
                        "Speech start timestamp was missing for the latest user utterance.".into(),
                    ),
                };
            }
            return None;
        };
        if self.speech_turn_supersedes_current(turn_id) {
            self.latest_turn_id = Some(turn_id);
            self.state = UserTranscriptState::InFlight { turn_id };
        }
        Some(occurred_at)
    }

    pub(crate) fn note_speech_failed(&mut self, turn_id: u64, reason: String) {
        self.started_at_by_turn.remove(&turn_id);
        if self.speech_turn_supersedes_current(turn_id) {
            self.latest_turn_id = Some(turn_id);
            self.state = UserTranscriptState::Failed {
                turn_id,
                error: SidecarAsrError::ServiceError(truncate_reason(&reason)),
            };
        }
    }

    pub(crate) fn apply_sidecar_result(
        &mut self,
        turn_id: u64,
        result: Result<Option<FactId>, SidecarAsrError>,
    ) {
        if self.latest_turn_id != Some(turn_id)
            || matches!(self.state, UserTranscriptState::TypedReady { .. })
        {
            return;
        }
        self.state = match result {
            Ok(Some(fact_id)) => UserTranscriptState::Ready { turn_id, fact_id },
            Ok(None) => UserTranscriptState::Failed {
                turn_id,
                error: SidecarAsrError::EmptyTranscript(
                    "Voice transcription returned empty text for the latest user utterance.".into(),
                ),
            },
            Err(error) => UserTranscriptState::Failed { turn_id, error },
        };
    }
}

pub(crate) struct SidecarConfig {
    pub target: SidecarAsrTarget,
    pub input_rx: mpsc::Receiver<SidecarInput>,
    pub dropped_turn: Arc<AtomicU64>,
    pub wait_timeout: Duration,
    pub request_timeout: Duration,
}

impl SidecarConfig {
    pub(crate) fn new(
        target: SidecarAsrTarget,
        input_rx: mpsc::Receiver<SidecarInput>,
        dropped_turn: Arc<AtomicU64>,
    ) -> Self {
        Self {
            target,
            input_rx,
            dropped_turn,
            wait_timeout: DEFAULT_WAIT_TIMEOUT,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
        }
    }
}

pub(crate) struct SidecarCompletion {
    turn_id: u64,
    occurred_at: UnixMillis,
    outcome: Result<String, SidecarAsrError>,
}

pub(crate) enum SidecarEvent {
    Input(Option<SidecarInput>),
    Completion(SidecarCompletion),
}

pub(crate) struct SidecarDriver {
    target: SidecarAsrTarget,
    input_rx: mpsc::Receiver<SidecarInput>,
    dropped_turn: Arc<AtomicU64>,
    input_closed: bool,
    done_tx: mpsc::Sender<SidecarCompletion>,
    done_rx: mpsc::Receiver<SidecarCompletion>,
    in_flight_requests: usize,
    wait_timeout: Duration,
    request_timeout: Duration,
}

impl SidecarDriver {
    pub(crate) fn new(config: SidecarConfig) -> Self {
        let (done_tx, done_rx) = mpsc::channel(32);
        Self {
            target: config.target,
            input_rx: config.input_rx,
            dropped_turn: config.dropped_turn,
            input_closed: false,
            done_tx,
            done_rx,
            in_flight_requests: 0,
            wait_timeout: config.wait_timeout,
            request_timeout: config.request_timeout,
        }
    }

    pub(crate) fn wait_timeout(&self) -> Duration {
        self.wait_timeout
    }

    pub(crate) fn dropped_turn(&self) -> u64 {
        self.dropped_turn.load(Ordering::Acquire)
    }

    pub(crate) fn is_exhausted(&self) -> bool {
        self.input_closed && self.in_flight_requests == 0
    }

    /// Cancel-safe receive of the next sidecar event (never holds an in-progress DB write across select).
    pub(crate) async fn recv_event(&mut self) -> Option<SidecarEvent> {
        if self.is_exhausted() {
            return None;
        }
        tokio::select! {
            biased;
            done = self.done_rx.recv(), if self.in_flight_requests > 0 => {
                done.map(SidecarEvent::Completion)
            }
            input = self.input_rx.recv(), if !self.input_closed => {
                Some(SidecarEvent::Input(input))
            }
        }
    }

    pub(crate) async fn process_event(
        &mut self,
        call: &mut Call,
        request: &NativeRequest,
        tracker: &mut UserTranscriptTracker,
        event: SidecarEvent,
    ) {
        match event {
            SidecarEvent::Input(Some(input)) => self.handle_input(request, tracker, input),
            SidecarEvent::Input(None) => self.input_closed = true,
            SidecarEvent::Completion(completion) => {
                self.handle_completion(call, tracker, completion).await;
            }
        }
    }

    pub(crate) async fn drain_ready(
        &mut self,
        call: &mut Call,
        request: &NativeRequest,
        tracker: &mut UserTranscriptTracker,
    ) {
        loop {
            let mut progressed = false;
            while let Ok(input) = self.input_rx.try_recv() {
                self.handle_input(request, tracker, input);
                progressed = true;
            }
            while let Ok(completion) = self.done_rx.try_recv() {
                self.handle_completion(call, tracker, completion).await;
                progressed = true;
            }
            if !progressed {
                break;
            }
        }
    }

    fn handle_input(
        &mut self,
        request: &NativeRequest,
        tracker: &mut UserTranscriptTracker,
        input: SidecarInput,
    ) {
        match input {
            SidecarInput::Started {
                turn_id,
                occurred_at,
            } => {
                tracker.note_speech_started(turn_id, occurred_at);
            }
            SidecarInput::Failed { turn_id, reason } => {
                tracing::warn!(turn_id, %reason, "Sidecar user speech delivery failed");
                tracker.note_speech_failed(turn_id, reason);
            }
            SidecarInput::Audio { turn_id, audio } => {
                let Some(occurred_at) = tracker.note_speech_audio(turn_id) else {
                    tracing::warn!(
                        turn_id,
                        "Dropped sidecar speech audio without start timestamp"
                    );
                    return;
                };
                if audio.trim().is_empty() {
                    tracker.apply_sidecar_result(
                        turn_id,
                        Err(SidecarAsrError::EmptyTranscript(
                            "User speech segment contained no audio.".into(),
                        )),
                    );
                    return;
                }
                let payload = self.target.transcribe_payload(audio);
                let call = match request.call(
                    "settings",
                    0,
                    "transcribeDictation".into(),
                    payload,
                    Attachments::new(),
                ) {
                    Ok(fut) => fut,
                    Err(error) => {
                        let reason = format!(
                            "Speech-to-text service unavailable: {}",
                            truncate_reason(&error.to_string())
                        );
                        tracing::warn!(turn_id, %reason, "Sidecar ASR dispatch failed");
                        tracker.apply_sidecar_result(
                            turn_id,
                            Err(SidecarAsrError::ServiceError(reason)),
                        );
                        return;
                    }
                };
                self.in_flight_requests += 1;
                let done_tx = self.done_tx.clone();
                let timeout = self.request_timeout;
                tokio::spawn(async move {
                    let outcome = match tokio::time::timeout(timeout, call).await {
                        Ok(Ok(value)) => match value.as_str().map(str::trim) {
                            Some(text) if !text.is_empty() => Ok(text.to_owned()),
                            Some(_) => Err(SidecarAsrError::EmptyTranscript(
                                "Voice transcription returned empty text for the latest user utterance."
                                    .into(),
                            )),
                            None => Err(SidecarAsrError::ServiceError(
                                "Speech-to-text service returned an unexpected response.".into(),
                            )),
                        },
                        Ok(Err(error)) => {
                            let detail = truncate_reason(&error.to_string());
                            let lower = detail.to_ascii_lowercase();
                            if lower.contains("timed out") || lower.contains("timeout") {
                                Err(SidecarAsrError::Timeout(format!(
                                    "Speech-to-text request timed out: {detail}"
                                )))
                            } else {
                                Err(SidecarAsrError::ServiceError(format!(
                                    "Speech-to-text service failed: {detail}"
                                )))
                            }
                        }
                        Err(_) => Err(SidecarAsrError::Timeout(
                            "Speech-to-text request timed out before returning a transcript."
                                .into(),
                        )),
                    };
                    let _ = done_tx
                        .send(SidecarCompletion {
                            turn_id,
                            occurred_at,
                            outcome,
                        })
                        .await;
                });
            }
        }
    }

    async fn handle_completion(
        &mut self,
        call: &mut Call,
        tracker: &mut UserTranscriptTracker,
        completion: SidecarCompletion,
    ) {
        self.in_flight_requests = self.in_flight_requests.saturating_sub(1);
        match completion.outcome {
            Ok(text) => {
                let fact = fact_id(
                    "speech",
                    &format!(
                        "{}:{:?}:sidecar:{}",
                        call.execution.run_id,
                        CallSpeaker::User,
                        completion.turn_id
                    ),
                );
                let speech = FinalSpeech::User {
                    text,
                    backchannel: false,
                };
                match call
                    .finalize_at(fact, Some(completion.occurred_at), speech, false)
                    .await
                {
                    Ok(sealed) => {
                        tracker.apply_sidecar_result(completion.turn_id, Ok(sealed));
                    }
                    Err(error) => {
                        let detail = truncate_reason(&error);
                        tracing::warn!(
                            turn_id = completion.turn_id,
                            %detail,
                            "Failed to persist sidecar user transcript"
                        );
                        tracker.apply_sidecar_result(
                            completion.turn_id,
                            Err(SidecarAsrError::ServiceError(format!(
                                "Failed to record user transcript: {detail}"
                            ))),
                        );
                    }
                }
            }
            Err(error) => {
                tracing::warn!(
                    turn_id = completion.turn_id,
                    ?error,
                    "Sidecar ASR failed for user utterance"
                );
                tracker.apply_sidecar_result(completion.turn_id, Err(error));
            }
        }
    }
}

fn truncate_reason(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "unknown error".into();
    }
    let mut out = String::new();
    for (idx, ch) in trimmed.chars().enumerate() {
        if idx >= MAX_ERROR_REASON_CHARS {
            out.push_str("...");
            break;
        }
        out.push(ch);
    }
    out
}

pub(crate) async fn resolve_voice_choice_evidence(
    call: &mut Call,
    request: &NativeRequest,
    tracker: &mut UserTranscriptTracker,
    sidecar: &mut Option<SidecarDriver>,
) -> Result<FactId, VoiceChoiceEvidenceError> {
    let dropped = if let Some(driver) = sidecar.as_mut() {
        driver.drain_ready(call, request, tracker).await;
        driver.dropped_turn()
    } else {
        0
    };
    if let UserTranscriptState::TypedReady {
        fact_id,
        dropped_watermark,
    } = tracker.state()
    {
        if dropped > *dropped_watermark {
            return Err(VoiceChoiceEvidenceError::SidecarAsrFailed(
                "Sidecar voice transcription queue overflowed while capturing the latest user utterance."
                    .into(),
            ));
        }
        return Ok(*fact_id);
    }
    if dropped > 0
        && tracker
            .latest_turn_id()
            .is_none_or(|latest| dropped >= latest)
    {
        return Err(VoiceChoiceEvidenceError::SidecarAsrFailed(
            "Sidecar voice transcription queue overflowed while capturing the latest user utterance."
                .into(),
        ));
    }
    let waiting_turn_id = match tracker.state() {
        UserTranscriptState::Ready { fact_id, .. } => return Ok(*fact_id),
        UserTranscriptState::TypedReady { fact_id, .. } => return Ok(*fact_id),
        UserTranscriptState::Idle => return Err(VoiceChoiceEvidenceError::MissingUserUtterance),
        UserTranscriptState::Failed { error, .. } => return Err(error.to_evidence_error()),
        UserTranscriptState::InFlight { turn_id } => *turn_id,
    };

    let Some(driver) = sidecar.as_mut() else {
        return Err(VoiceChoiceEvidenceError::MissingUserUtterance);
    };

    let deadline = tokio::time::Instant::now() + driver.wait_timeout();
    loop {
        let dropped = driver.dropped_turn();
        if dropped > waiting_turn_id {
            return Err(VoiceChoiceEvidenceError::SupersededByNewUtterance);
        }
        if dropped == waiting_turn_id {
            return Err(VoiceChoiceEvidenceError::SidecarAsrFailed(
                "Sidecar voice transcription queue overflowed while capturing the latest user utterance."
                    .into(),
            ));
        }
        match tracker.state() {
            UserTranscriptState::Ready { turn_id, fact_id } if *turn_id == waiting_turn_id => {
                return Ok(*fact_id);
            }
            UserTranscriptState::Ready { .. } | UserTranscriptState::TypedReady { .. } => {
                return Err(VoiceChoiceEvidenceError::SupersededByNewUtterance);
            }
            UserTranscriptState::InFlight { turn_id } if *turn_id != waiting_turn_id => {
                return Err(VoiceChoiceEvidenceError::SupersededByNewUtterance);
            }
            UserTranscriptState::Failed { turn_id, error } if *turn_id == waiting_turn_id => {
                return Err(error.to_evidence_error());
            }
            UserTranscriptState::Failed { .. } => {
                return Err(VoiceChoiceEvidenceError::SupersededByNewUtterance);
            }
            UserTranscriptState::Idle => {
                return Err(VoiceChoiceEvidenceError::MissingUserUtterance);
            }
            UserTranscriptState::InFlight { .. } => {}
        }
        if driver.is_exhausted() {
            return Err(VoiceChoiceEvidenceError::SidecarAsrFailed(
                "Sidecar voice transcription channel closed before transcription completed.".into(),
            ));
        }
        let next = tokio::select! {
            biased;
            _ = call.parent.cancellation.cancelled() => {
                return Err(VoiceChoiceEvidenceError::SidecarAsrFailed(
                    "Call was cancelled while waiting for voice transcription.".into(),
                ));
            }
            _ = tokio::time::sleep_until(deadline) => {
                return Err(VoiceChoiceEvidenceError::SidecarAsrTimeout(
                    "Timed out waiting for voice transcription of the latest user utterance.".into(),
                ));
            }
            event = driver.recv_event() => event,
        };
        if let Some(event) = next {
            driver.process_event(call, request, tracker, event).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ready_local_native_and_rejects_unready_without_cloud_fallback() {
        let ready = json!({
            "revision": 1,
            "policy": {
                "target": { "kind": "local_native", "modelId": "qwen3-asr-0.6b-q8" },
                "language": "zh"
            },
            "localNative": {
                "modelId": "qwen3-asr-0.6b-q8",
                "ready": true
            },
            "resolved": {
                "connectionId": "cloud",
                "ready": true,
                "protocol": "openai_transcriptions",
                "basis": { "connectionId": "cloud", "revision": 1 }
            }
        });
        assert_eq!(
            parse_dictation_status(&ready),
            Some(SidecarAsrTarget::LocalNative {
                model_id: Some("qwen3-asr-0.6b-q8".into()),
                language: Some("zh".into()),
            })
        );

        let unready = json!({
            "revision": 1,
            "policy": {
                "target": { "kind": "local_native", "modelId": "whisper-base-int8" }
            },
            "localNative": {
                "modelId": "whisper-base-int8",
                "ready": false,
                "blockedReason": "local_assets_not_installed"
            },
            "resolved": {
                "connectionId": "cloud",
                "ready": true,
                "protocol": "openai_transcriptions",
                "basis": { "connectionId": "cloud", "revision": 1 }
            }
        });
        assert_eq!(parse_dictation_status(&unready), None);
    }

    #[test]
    fn rejects_implicitly_resolved_cloud_connection_when_policy_target_is_none() {
        let implicit = json!({
            "revision": 3,
            "policy": {
                "target": null
            },
            "resolved": {
                "connectionId": "openai-chat",
                "basis": { "connectionId": "openai-chat", "revision": 4 },
                "protocol": "openai_audio_transcriptions",
                "model": "whisper-1",
                "ready": true
            }
        });
        assert_eq!(parse_dictation_status(&implicit), None);
    }

    #[test]
    fn note_speech_audio_without_start_never_fabricates_timestamp_and_clears_stale_ready() {
        let mut tracker = UserTranscriptTracker::default();
        let f1 = fact_id("speech", "turn-1");
        tracker.note_speech_started(1, UnixMillis(1000));
        tracker.apply_sidecar_result(1, Ok(Some(f1)));
        assert_eq!(
            tracker.state(),
            &UserTranscriptState::Ready {
                turn_id: 1,
                fact_id: f1,
            }
        );

        // Turn 2 audio arrives without a matching Started event -> must fail and clear Ready(f1).
        assert_eq!(tracker.note_speech_audio(2), None);
        assert!(matches!(
            tracker.state(),
            UserTranscriptState::Failed {
                turn_id: 2,
                error: SidecarAsrError::ServiceError(_),
            }
        ));
    }

    #[test]
    fn parses_ready_cloud_or_loopback_connection_target() {
        let status = json!({
            "revision": 2,
            "policy": {
                "target": {
                    "kind": "connection",
                    "connectionId": "openai-1",
                    "protocol": "openai_audio_transcriptions",
                    "model": "whisper-1"
                },
                "language": "en",
                "prompt": "Maka"
            },
            "resolved": {
                "connectionId": "openai-1",
                "basis": { "connectionId": "openai-1", "revision": 7 },
                "protocol": "openai_audio_transcriptions",
                "model": "whisper-1",
                "ready": true
            }
        });
        let target = parse_dictation_status(&status).expect("ready connection");
        assert_eq!(
            target,
            SidecarAsrTarget::Connection {
                basis: ConnectionVersionBasis {
                    connection_id: "openai-1".into(),
                    revision: 7,
                },
                protocol: DictationProtocol::OpenaiAudioTranscriptions,
                model: Some("whisper-1".into()),
                language: Some("en".into()),
                prompt: Some("Maka".into()),
            }
        );
        let payload = target.transcribe_payload("UklGRg==".into());
        assert_eq!(payload["connection"]["connectionId"], "openai-1");
        assert_eq!(payload["connection"]["revision"], 7);
        assert_eq!(payload["protocol"], "openai_audio_transcriptions");
        assert_eq!(payload["model"], "whisper-1");
        assert_eq!(payload["language"], "en");
        assert_eq!(payload["prompt"], "Maka");
        assert_eq!(payload["audio"], "UklGRg==");
    }

    #[test]
    fn tracker_clears_previous_evidence_on_new_turn_and_ignores_stale_completion() {
        let mut tracker = UserTranscriptTracker::default();
        let f1 = fact_id("speech", "turn-1");
        let f2 = fact_id("speech", "turn-2");

        tracker.note_speech_started(1, UnixMillis(1000));
        assert_eq!(
            tracker.state(),
            &UserTranscriptState::InFlight { turn_id: 1 }
        );
        tracker.apply_sidecar_result(1, Ok(Some(f1)));
        assert_eq!(
            tracker.state(),
            &UserTranscriptState::Ready {
                turn_id: 1,
                fact_id: f1,
            }
        );

        // New user speech immediately clears old evidence.
        tracker.note_speech_started(2, UnixMillis(2000));
        assert_eq!(
            tracker.state(),
            &UserTranscriptState::InFlight { turn_id: 2 }
        );

        // Stale completion for turn 1 cannot overwrite turn 2.
        tracker.apply_sidecar_result(1, Ok(Some(f1)));
        assert_eq!(
            tracker.state(),
            &UserTranscriptState::InFlight { turn_id: 2 }
        );

        // Turn 2 completion becomes authoritative.
        tracker.apply_sidecar_result(2, Ok(Some(f2)));
        assert_eq!(
            tracker.state(),
            &UserTranscriptState::Ready {
                turn_id: 2,
                fact_id: f2,
            }
        );
    }

    #[test]
    fn ax_errors_include_clear_code_reason_action_and_non_retryable() {
        for (err, expected_code) in [
            (
                VoiceChoiceEvidenceError::SidecarAsrFailed("model not loaded".into()),
                "sidecar_asr_failed",
            ),
            (
                VoiceChoiceEvidenceError::SidecarAsrTimeout("timed out".into()),
                "sidecar_asr_timeout",
            ),
            (
                VoiceChoiceEvidenceError::EmptyUserTranscript("empty".into()),
                "empty_user_transcript",
            ),
            (
                VoiceChoiceEvidenceError::SupersededByNewUtterance,
                "user_utterance_superseded",
            ),
            (
                VoiceChoiceEvidenceError::MissingUserUtterance,
                "missing_user_utterance",
            ),
        ] {
            let parsed: Value = serde_json::from_str(&err.to_tool_error_json()).unwrap();
            assert_eq!(parsed["error"], expected_code);
            assert!(parsed["reason"].as_str().is_some_and(|s| !s.is_empty()));
            assert!(parsed["action"].as_str().is_some_and(|s| s.contains("UI")));
            assert_eq!(parsed["retryable"], false);
        }
    }

    #[test]
    fn typed_text_interleaved_with_sidecar_speech_preserves_turn_ids_and_evidence() {
        let mut tracker = UserTranscriptTracker::default();
        let typed_1 = fact_id("speech", "call:User:typed:0");
        let speech_1 = fact_id("speech", "call:User:sidecar:1");
        let typed_2 = fact_id("speech", "call:User:typed:1");
        let speech_2 = fact_id("speech", "call:User:sidecar:2");

        // 1. Typing before any sidecar speech must NOT advance latest_turn_id.
        tracker.note_typed_user_text(Some(typed_1), 0);
        assert_eq!(tracker.latest_turn_id(), None);
        assert_eq!(
            tracker.state(),
            &UserTranscriptState::TypedReady {
                fact_id: typed_1,
                dropped_watermark: 0,
            }
        );

        // 2. Subsequent sidecar speech turn 1 is accepted (not rejected as stale).
        tracker.note_speech_started(1, UnixMillis(1000));
        assert_eq!(tracker.latest_turn_id(), Some(1));
        assert_eq!(
            tracker.state(),
            &UserTranscriptState::InFlight { turn_id: 1 }
        );
        assert_eq!(tracker.note_speech_audio(1), Some(UnixMillis(1000)));

        // 3. User types while turn 1 ASR is still in flight; latest_turn_id stays Some(1).
        tracker.note_typed_user_text(Some(typed_2), 0);
        assert_eq!(tracker.latest_turn_id(), Some(1));
        assert_eq!(
            tracker.state(),
            &UserTranscriptState::TypedReady {
                fact_id: typed_2,
                dropped_watermark: 0,
            }
        );

        // 4. Late completion for earlier speech turn 1 must NOT clobber newer typed_2 evidence.
        tracker.apply_sidecar_result(1, Ok(Some(speech_1)));
        assert_eq!(
            tracker.state(),
            &UserTranscriptState::TypedReady {
                fact_id: typed_2,
                dropped_watermark: 0,
            }
        );

        // 5. Next sidecar speech turn 2 cleanly supersedes typed_2.
        tracker.note_speech_started(2, UnixMillis(2000));
        assert_eq!(tracker.latest_turn_id(), Some(2));
        assert_eq!(
            tracker.state(),
            &UserTranscriptState::InFlight { turn_id: 2 }
        );
        assert_eq!(tracker.note_speech_audio(2), Some(UnixMillis(2000)));
        tracker.apply_sidecar_result(2, Ok(Some(speech_2)));
        assert_eq!(
            tracker.state(),
            &UserTranscriptState::Ready {
                turn_id: 2,
                fact_id: speech_2,
            }
        );
    }
}
