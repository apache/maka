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
use super::*;
use std::collections::VecDeque;

// Keep per-unit non-spoken decode (tool calls / thinking) within the 1s real-time audio budget
// in both audio and omni modes, preventing playout underruns while speaking.
const NON_SPOKEN_BUDGETS_WHILE_SPEAKING: [u32; 1] = [10];
// Safeguard against a runaway speaking turn without turn_eos starving a completed tool result.
const MAX_DEFERRED_TOOL_RESULT_UNITS: u8 = 8;

#[derive(Debug, Clone, Copy, Default)]
pub enum InputMode {
    Audio,
    #[default]
    Omni,
}

#[derive(Default, PartialEq)]
enum AudioState {
    #[default]
    TextOnly,
    Queued,
    Played,
}

#[derive(Default)]
struct Speech {
    text: String,
    audio: AudioState,
    ends_turn: bool,
}

#[derive(Default)]
pub struct MiniCpmOmniFc {
    interrupt: tokio::sync::watch::Sender<u64>,
    mode: InputMode,
    ready: bool,
    draining: bool,
    drain_close_sent: bool,
    initial: String,
    next: u64,
    muted_before: u64,
    pending: BTreeMap<u64, Vec<ActionRequest>>,
    outstanding: BTreeSet<String>,
    returned: BTreeSet<String>,
    speech: BTreeMap<u64, Speech>,
    awaiting_receipt: BTreeSet<String>,
    committed: Option<u64>,
    turn_open: bool,
    last_spoken_end: Option<u64>,
    deferred_tool_results: VecDeque<Value>,
    deferred_slot_eos: u8,
}

fn extract_limit(v: &Value) -> Option<u32> {
    for ptr in [
        "/metrics/n_ctx",
        "/metrics/context_window",
        "/metrics/max_context_tokens",
        "/config/n_ctx",
        "/config/context_window",
        "/config/max_context_tokens",
        "/diagnostic/n_ctx",
        "/diagnostic/context_window",
        "/diagnostic/max_context_tokens",
        "/diagnostic/limit_tokens",
        "/n_ctx",
        "/context_window",
        "/max_context_tokens",
    ] {
        if let Some(limit) = positive_u32(v.pointer(ptr)) {
            return Some(limit);
        }
    }
    None
}

fn extract_usage(v: &Value) -> Option<LifecycleSignal> {
    let used = v
        .pointer("/metrics/kv_cache_length")
        .or_else(|| v.get("kv_cache_length"))
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok());
    let limit = extract_limit(v);
    if used.is_some() || limit.is_some() {
        Some(LifecycleSignal::ContextUsage {
            used_tokens: used.unwrap_or(0),
            limit_tokens: limit,
        })
    } else {
        None
    }
}

impl MiniCpmOmniFc {
    pub fn new(mode: InputMode) -> Self {
        Self {
            mode,
            ..Default::default()
        }
    }

    fn id(&self, unit: u64) -> String {
        format!("fc:{unit}")
    }

    fn in_flight_units_settled(&self) -> bool {
        self.committed.map_or(0, |v| v + 1) >= self.next
    }

    fn flush_deferred_tool_results(&mut self, out: &mut Batch) {
        self.deferred_slot_eos = 0;
        out.send.extend(self.deferred_tool_results.drain(..));
    }

    fn flush_confirmed_speech_for_drain(&mut self, out: &mut Batch) {
        // First settle any already-completed turn prefix cleanly.
        self.settle(out, None);
        // Only finalize a contiguous prefix covered by at least one confirmed Played segment.
        // A TextOnly slot may share synthesized PCM with a later Queued unit, so trailing
        // TextOnly slots not covered by a later Played segment have no playout proof.
        let mut confirmed_count = 0usize;
        for (i, segment) in self.speech.values().enumerate() {
            match segment.audio {
                AudioState::Played => confirmed_count = i + 1,
                AudioState::TextOnly => {}
                AudioState::Queued => break,
            }
        }
        if confirmed_count > 0 {
            let first = *self.speech.first_key_value().unwrap().0;
            let mut text = String::new();
            for _ in 0..confirmed_count {
                text.push_str(&self.speech.pop_first().unwrap().1.text);
            }
            if !text.is_empty() {
                out.events
                    .push(Event::Transcript(TranscriptEvent::Finalized {
                        id: self.id(first),
                        start_ms: None,
                        speaker: CallSpeaker::Baka,
                        text,
                        interrupted: true,
                    }));
            }
        }
        self.speech.clear();
    }

    fn maybe_finish_drain(&mut self, out: &mut Batch) {
        // Once all already-submitted units are committed, no further response.unit.started can arrive
        // because draining stops sending new units. Flush only confirmed speech, send session.close,
        // and wait for the server to release the single slot and close the WebSocket (EOF).
        if self.draining && !self.drain_close_sent && self.in_flight_units_settled() {
            let frame = self.close();
            self.drain_close_sent = true;
            self.flush_confirmed_speech_for_drain(out);
            if let Some(frame) = frame {
                out.send.push(frame);
            }
        }
    }

    fn settle(&mut self, out: &mut Batch, interruption: Option<u64>) {
        let mut count = 0;
        let mut complete = false;
        for (&index, segment) in &self.speech {
            // FC synthesis may emit a single PCM batch for multiple text slots.
            // Only a played turn tail can confirm slots without their own PCM.
            if interruption.is_some_and(|unit| index > unit)
                || match segment.audio {
                    AudioState::Played => false,
                    AudioState::Queued => true,
                    AudioState::TextOnly => segment.ends_turn || interruption.is_some(),
                }
            {
                break;
            }
            count += 1;
            if segment.ends_turn {
                complete = true;
                break;
            }
        }
        if count == 0 || (!complete && interruption.is_none()) {
            return;
        }
        let first = *self.speech.first_key_value().unwrap().0;
        let mut text = String::new();
        for _ in 0..count {
            text.push_str(&self.speech.pop_first().unwrap().1.text);
        }
        if text.is_empty() {
            return;
        }
        out.events
            .push(Event::Transcript(TranscriptEvent::Finalized {
                id: self.id(first),
                start_ms: None,
                speaker: CallSpeaker::Baka,
                text,
                interrupted: interruption.is_some(),
            }));
    }
}

impl RealtimeModelAdapter for MiniCpmOmniFc {
    fn capabilities(&self) -> RealtimeCapabilities {
        RealtimeCapabilities {
            input_hz: 16000,
            output_hz: 24000,
            encoding: Audio::Float32,
            vision: match self.mode {
                InputMode::Audio => Vision::None,
                InputMode::Omni => Vision::RequiredJpegPerUnit,
            },
            unit_samples: Some(16000),
            context: ContextSupport::StandaloneEvent,
            user_endpoint: false,
            emits_user_transcript: RealtimeProtocol::Minicpm.emits_user_transcript(),
            user_text: true,
            silence_interval: None,
            window: WindowSpec {
                policy: WindowPolicy::ClientRoll,
                max_session_age: None,
            },
            session_relative_clock: false,
        }
    }

    fn open(&mut self, mut setup: Setup) -> Result<Value, String> {
        if setup.tools.is_empty() {
            return Err("FC duplex requires tools".into());
        }
        *self = Self {
            mode: self.mode,
            initial: setup.context(),
            interrupt: setup.interrupt,
            ..Self::default()
        };
        setup.tools.sort_by(|a, b| a.name.cmp(&b.name));
        let tools = setup
            .tools
            .iter()
            .map(|t| {
                json!({
                    "type":"function",
                    "function":{"name":t.name,"description":t.description,"parameters":t.input_schema}
                })
            })
            .collect::<Vec<_>>();
        Ok(json!({
            "type":"session.init",
            "payload":{
                "mode":"full_duplex","fc_duplex":true,"input_mode":match self.mode { InputMode::Audio=>"audio",InputMode::Omni=>"omni"},
                "use_tts":true,"generate_audio":true,
                "system":{"segments":[{"kind":"text","text":setup.system}],"tools":tools},
                "config":{
                    "decoding_policy":"constrained_decoding",
                    "unit_policy":{"non_spoken_budgets_while_speaking":NON_SPOKEN_BUDGETS_WHILE_SPEAKING}
                }
            }
        }))
    }

    fn ready(&self) -> bool {
        self.ready
    }

    fn close(&self) -> Option<Value> {
        (!self.drain_close_sent).then(|| json!({"type":"session.close"}))
    }

    fn begin_drain(&mut self) -> Result<Batch, String> {
        let mut out = Batch::default();
        self.draining = true;
        self.ready = false;
        self.turn_open = false;
        // Draining stops new input.append units, so deferred tool results cannot be consumed on this socket.
        self.deferred_slot_eos = 0;
        self.deferred_tool_results.clear();
        self.maybe_finish_drain(&mut out);
        Ok(out)
    }

    fn push_media(&mut self, media: Media) -> Result<Batch, String> {
        if !self.ready || self.draining || media.audio.len() != 64000 {
            return Err("invalid FC audio unit".into());
        }
        let unit = self.next;
        let mut input = json!({"input_id":format!("u{unit}"),"audio_base64":STANDARD.encode(media.audio),"force_listen":media.force_listen});
        match (self.mode, media.jpeg) {
            (InputMode::Audio, None) => {}
            (InputMode::Omni, Some(jpeg)) if jpeg.starts_with(&[255, 216]) => {
                input["video_frames"] = json!([STANDARD.encode(jpeg)])
            }
            _ => return Err("FC video does not match input mode".into()),
        }
        self.next += 1;
        let mut out = Batch::send(json!({"type":"input.append","input":input}));
        if media.force_listen {
            self.muted_before = self.next;
            self.turn_open = false;
            self.settle(&mut out, Some(unit));
            self.speech.clear();
            self.flush_deferred_tool_results(&mut out);
        }
        Ok(out)
    }

    fn append_context(&mut self, context: Context) -> Result<Batch, String> {
        if self.drain_close_sent || (!self.ready && !self.draining) {
            return Err("FC session not accepting context".into());
        }
        match context {
            Context::Background(text) if !self.draining => Ok(Batch::send(
                json!({"type":"input.standalone_event","event_id":uuid::Uuid::new_v4(),"content":text}),
            )),
            Context::UserText(text) if !self.draining => Ok(Batch::send(
                json!({"type":"input.standalone_event","event_id":uuid::Uuid::new_v4(),"content":format!("User (typed): {text}")}),
            )),
            Context::ToolResult { id, text, .. } => {
                if !self.outstanding.remove(&id) {
                    return Err("unknown or already returned tool".into());
                }
                self.returned.insert(id.clone());
                self.awaiting_receipt.insert(id.clone());
                let frame = json!({"type":"input.tool_result","tool_call_id":id,"content":text});
                if self.turn_open && !self.draining {
                    self.deferred_tool_results.push_back(frame);
                    Ok(Batch::default())
                } else {
                    Ok(Batch::send(frame))
                }
            }
            _ => Err("unsupported FC context".into()),
        }
    }

    fn report_playout(&mut self, playout: Playout) -> Batch {
        let mut out = Batch::default();
        let Output::Fc { generation, unit } = playout.output else {
            return out;
        };
        if generation != 0 || unit >= self.next || playout.state == Playback::Progress {
            return out;
        }
        let interrupted = playout.state == Playback::Interrupted;
        if interrupted {
            self.muted_before = self.next;
            out.events.push(Event::StopAudio);
        } else if playout.from_ms == 0
            && playout.through_ms > 0
            && let Some(segment) = self.speech.get_mut(&unit)
        {
            segment.audio = AudioState::Played;
        }
        self.settle(&mut out, interrupted.then_some(unit));
        if interrupted {
            self.speech.clear();
        }
        out
    }

    fn receive(&mut self, v: Value) -> Result<Batch, String> {
        let mut out = Batch::default();
        match field(&v, "type")? {
            "session.created" => {
                if !self.draining {
                    self.ready = true;
                    if !self.initial.is_empty() {
                        let text = std::mem::take(&mut self.initial);
                        out = self.append_context(Context::Background(text))?;
                    }
                    out.events.push(Event::ActivityHint(ActivityHint::Ready));
                }
                if let Some(usage) = extract_usage(&v) {
                    out.signals.push(usage);
                }
            }
            "response.unit.metrics" => {
                if let Some(usage) = extract_usage(&v) {
                    out.signals.push(usage);
                }
            }
            "response.unit.started" => {
                let unit = number(&v, "unit_index")?;
                if field(&v, "input_id")? != format!("u{unit}") {
                    return Err("FC unit identity mismatch".into());
                }
                let receipts = |key: &str| -> Result<Vec<Value>, String> {
                    match v.get(key) {
                        Some(value) => {
                            serde_json::from_value(value.clone()).map_err(|e| e.to_string())
                        }
                        None => Ok(vec![]),
                    }
                };
                let tool_events = receipts("tool_events")?;
                for event in &tool_events {
                    if matches!(
                        event["type"].as_str(),
                        Some("tool_result" | "input.tool_result")
                    ) && let Some(id) = event["tool_call_id"].as_str()
                        && self.returned.contains(id)
                    {
                        self.awaiting_receipt.remove(id);
                    }
                }
                out.events
                    .push(Event::ActivityHint(ActivityHint::UnitStarted {
                        unit,
                        standalone_events: receipts("standalone_events")?,
                        tool_events,
                    }));
                self.maybe_finish_drain(&mut out);
            }
            "response.spoken.delta" => {
                let unit = number(&v, "unit_index")?;
                if unit < self.muted_before {
                    return Ok(out);
                }
                if self.last_spoken_end.is_none_or(|end| unit > end)
                    && self.committed.is_none_or(|last| unit > last)
                {
                    self.turn_open = true;
                }
                if v["audio"].is_string() {
                    if number(&v, "sample_rate")? != 24000 {
                        return Err("unexpected FC audio rate".into());
                    }
                    self.speech.entry(unit).or_default().audio = AudioState::Queued;
                    out.events.push(Event::BakaAudio {
                        output: Output::Fc {
                            generation: 0,
                            unit,
                        },
                        bytes: audio(&v, "audio", 4)?,
                    });
                }
                if let Some(steps) = v["steps"].as_array() {
                    let mut delta = String::new();
                    for step in steps.iter().filter(|s| s["kind"] == "text") {
                        delta.push_str(field(step, "text")?);
                    }
                    if !delta.is_empty() {
                        let id = self.id(unit);
                        let text = &mut self.speech.entry(unit).or_default().text;
                        text.push_str(&delta);
                        out.events.push(Event::Transcript(TranscriptEvent::Updated {
                            id,
                            speaker: CallSpeaker::Baka,
                            text: text.clone(),
                        }));
                    }
                }
            }
            "response.spoken.end" => {
                let reason = field(&v, "reason")?;
                let unit = number(&v, "unit_index")?;
                self.last_spoken_end = Some(self.last_spoken_end.map_or(unit, |end| end.max(unit)));
                let state = if unit < self.muted_before {
                    FcTurnState::Listening
                } else {
                    match reason {
                        "slot_eos" | "tts_pad" => FcTurnState::Speaking,
                        "turn_eos" => FcTurnState::TurnEnded,
                        _ => FcTurnState::Listening,
                    }
                };
                if state == FcTurnState::TurnEnded {
                    // FC can send the tail PCM after turn_eos, with no text in that unit.
                    self.speech.entry(unit).or_default().ends_turn = true;
                    self.settle(&mut out, None);
                }
                self.turn_open = state == FcTurnState::Speaking;
                if !self.turn_open {
                    self.flush_deferred_tool_results(&mut out);
                } else if !self.deferred_tool_results.is_empty() {
                    self.deferred_slot_eos = self.deferred_slot_eos.saturating_add(1);
                    if self.deferred_slot_eos >= MAX_DEFERRED_TOOL_RESULT_UNITS {
                        self.flush_deferred_tool_results(&mut out);
                    }
                }
                out.events
                    .push(Event::ActivityHint(ActivityHint::FcDecision {
                        unit,
                        state,
                    }));
            }
            "response.tool_call.done" => {
                if match &v["error"] {
                    Value::Null => false,
                    Value::String(s) => !s.trim().is_empty(),
                    Value::Object(e) => !e.is_empty(),
                    _ => true,
                } {
                    return Ok(Batch::event(Event::ActivityHint(ActivityHint::Status(
                        v["error"].to_string(),
                    ))));
                }
                let unit = number(&v, "unit_index")?;
                let id = field(&v, "tool_call_id")?.to_owned();
                let call = &v["call"];
                if !call["arguments"].is_object() {
                    return Err("missing FC tool arguments".into());
                }
                // Never drop tool calls emitted by units that were already submitted before draining.
                if self.committed.is_none_or(|last| unit > last) {
                    self.pending
                        .entry(unit)
                        .or_default()
                        .push(ActionRequest::ToolCall {
                            interrupt: *self.interrupt.borrow(),
                            id,
                            name: field(call, "name")?.into(),
                            arguments: call["arguments"].clone(),
                        });
                }
            }
            "response.unit.committed" => {
                let unit = number(&v, "unit_index")?;
                if self.committed.is_some_and(|last| last >= unit) {
                    return Ok(out);
                }
                self.committed = Some(unit);
                if let Some(usage) = extract_usage(&v) {
                    out.signals.push(usage);
                }
                if self.speech.contains_key(&unit) {
                    out.events
                        .push(Event::ActivityHint(ActivityHint::AwaitPlayout {
                            id: self.id(unit),
                            output: Output::Fc {
                                generation: 0,
                                unit,
                            },
                        }));
                }
                for call in self.pending.remove(&unit).into_iter().flatten() {
                    if let ActionRequest::ToolCall {
                        interrupt,
                        id,
                        name,
                        arguments,
                    } = call
                        && !self.returned.contains(&id)
                        && self.outstanding.insert(id.clone())
                    {
                        out.events.push(Event::Action(ActionRequest::ToolCall {
                            interrupt,
                            id,
                            name,
                            arguments,
                        }));
                    }
                }
                self.maybe_finish_drain(&mut out);
            }
            "session.closed" => {
                self.ready = false;
                self.drain_close_sent = true;
                let reason = v["reason"].as_str().unwrap_or("");
                let violation = v.pointer("/diagnostic/violation").and_then(Value::as_str);
                let wire_limit_tokens = extract_limit(&v);
                if reason == "context_full" || violation == Some("context_full") {
                    // Preserve overflow classification and authoritative wire limit even during draining,
                    // and wait for server WS EOF so the single GPU slot is released before reconnecting.
                    self.flush_confirmed_speech_for_drain(&mut out);
                    out.events.push(Event::StopAudio);
                    out.signals.push(LifecycleSignal::Recoverable {
                        recovery: RecoveryMode::Rebuild,
                        reason: "context_full".into(),
                        wire_limit_tokens,
                        wait_for_eof: true,
                    });
                } else if self.draining {
                    if let Some(limit_tokens) = wire_limit_tokens {
                        out.signals.push(LifecycleSignal::ContextUsage {
                            used_tokens: 0,
                            limit_tokens: Some(limit_tokens),
                        });
                    }
                    self.flush_confirmed_speech_for_drain(&mut out);
                } else {
                    out.events
                        .push(Event::Closed(field(&v, "reason")?.to_owned()));
                }
            }
            "response.warning" => out
                .events
                .push(Event::ActivityHint(ActivityHint::Status(v.to_string()))),
            "error" => return Err(v.to_string()),
            _ => {}
        }
        Ok(out)
    }
}
