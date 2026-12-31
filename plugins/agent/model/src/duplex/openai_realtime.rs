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

#[derive(Default)]
struct Speech {
    item_id: Option<String>,
    text: String,
}

#[derive(Default)]
struct PendingCall {
    name: Option<String>,
    arguments: Option<String>,
}

#[derive(Default)]
pub struct OpenAiRealtime {
    interrupt: tokio::sync::watch::Sender<u64>,
    ready: bool,
    draining: bool,
    manual_turns: bool,
    response: Option<String>,
    response_pending: bool,
    interrupted: Option<String>,
    speech: BTreeMap<String, Speech>,
    pending: BTreeMap<String, PendingCall>,
    calls: BTreeSet<String>,
    resume: bool,
}

fn recoverable_realtime_code(code: Option<&str>) -> Option<&'static str> {
    match code? {
        "session_expired" => Some("session_expired"),
        "context_length_exceeded" => Some("context_length_exceeded"),
        _ => None,
    }
}

impl OpenAiRealtime {
    fn interrupt(&mut self, out: &mut Batch) {
        if let Some(id) = self.response.take() {
            out.send
                .push(json!({"type":"response.cancel","response_id":id}));
            if self.speech.get(&id).is_some_and(|s| s.item_id.is_none()) {
                self.speech.remove(&id);
            }
            self.pending.clear();
            self.interrupted = Some(id);
        }
        self.resume = false;
        out.events.push(Event::StopAudio);
    }

    fn request_response(&mut self, out: &mut Batch) {
        if self.draining {
            return;
        }
        if self.calls.is_empty() && self.response.is_none() && !self.response_pending {
            self.resume = false;
            self.response_pending = true;
            out.send.push(json!({"type":"response.create"}));
        } else {
            self.resume = true;
        }
    }

    fn resume(&mut self, out: &mut Batch) {
        if self.resume {
            self.request_response(out);
        }
    }

    fn clear_active_state(&mut self) {
        self.ready = false;
        self.response = None;
        self.response_pending = false;
        self.interrupted = None;
        self.speech.clear();
        self.pending.clear();
        self.calls.clear();
        self.resume = false;
    }
}

impl RealtimeModelAdapter for OpenAiRealtime {
    fn capabilities(&self) -> RealtimeCapabilities {
        RealtimeCapabilities {
            input_hz: 24000,
            output_hz: 24000,
            encoding: Audio::Pcm16,
            unit_samples: None,
            vision: Vision::None,
            context: ContextSupport::ToolResultOnly,
            user_endpoint: true,
            emits_user_transcript: RealtimeProtocol::OpenaiRealtime.emits_user_transcript(),
            user_text: true,
            silence_interval: None,
            window: WindowSpec {
                policy: WindowPolicy::ServerSliding,
                max_session_age: Some(Duration::from_secs(60 * 60)),
            },
            session_relative_clock: false,
        }
    }

    fn open(&mut self, setup: Setup) -> Result<Value, String> {
        *self = Self {
            interrupt: setup.interrupt.clone(),
            ..Self::default()
        };
        let context = setup.context();
        let mut instructions = setup.system;
        if !context.is_empty() {
            instructions.push('\n');
            instructions.push_str(&context);
        }
        let tools = setup.tools.iter().map(|tool|json!({
            "type":"function","name":tool.name,"description":tool.description,"parameters":tool.input_schema
        })).collect::<Vec<_>>();
        let format = json!({"type":"audio/pcm","rate":24000});
        Ok(json!({"type":"session.update","session":{
            "type":"realtime","instructions":instructions,"tools":tools,
            "truncation":{"type":"retention_ratio","retention_ratio":0.8},
            "output_modalities":["audio"],
            "audio":{
                "input":{"format":format,"transcription":{"model":"gpt-4o-mini-transcribe"},
                    "turn_detection":{"type":"server_vad","create_response":true,"interrupt_response":false}},
                "output":{"format":format}
            }
        }}))
    }

    fn ready(&self) -> bool {
        self.ready
    }

    fn close(&self) -> Option<Value> {
        None
    }

    fn begin_drain(&mut self) -> Result<Batch, String> {
        let mut out = Batch::default();
        self.draining = true;
        self.ready = false;
        if self.response.is_some() {
            self.interrupt(&mut out);
        }
        // Unplayed audio transcripts lack confirmed playout alignment and must not be fabricated.
        self.speech.clear();
        out.signals.push(LifecycleSignal::Drained);
        Ok(out)
    }

    fn push_media(&mut self, media: Media) -> Result<Batch, String> {
        if !self.ready
            || self.draining
            || media.jpeg.is_some()
            || media.audio.is_empty()
            || !media.audio.len().is_multiple_of(2)
        {
            return Err("Expected Realtime PCM16 audio".into());
        }
        let mut out = Batch::default();
        if media.force_listen && self.response.is_some() {
            self.interrupt(&mut out);
        }
        out.send
            .push(json!({"type":"input_audio_buffer.append","audio":STANDARD.encode(media.audio)}));
        Ok(out)
    }

    fn append_context(&mut self, context: Context) -> Result<Batch, String> {
        let mut out = Batch::default();
        match context {
            Context::UserText(text) => {
                if !self.ready || self.draining {
                    return Err("Realtime session not ready".into());
                }
                if self.response.is_some() {
                    self.interrupt(&mut out);
                } else if !self.speech.is_empty() {
                    out.events.push(Event::StopAudio);
                }
                out.send.push(json!({
                    "type": "conversation.item.create",
                    "item": {
                        "type": "message",
                        "role": "user",
                        "content": [{"type": "input_text", "text": text}]
                    }
                }));
                self.request_response(&mut out);
            }
            Context::UserEndpoint { .. } => {
                // Server VAD commits and answers on its own. A second commit would target an empty buffer.
                if self.manual_turns && !self.draining {
                    out.send.push(json!({"type":"input_audio_buffer.commit"}));
                    self.request_response(&mut out);
                }
            }
            Context::ToolResult { id, text, .. } => {
                if !self.calls.remove(&id) {
                    return Err("Unknown Realtime function call".into());
                }
                out.send
                    .push(json!({"type":"conversation.item.create","item":{
                        "type":"function_call_output","call_id":id,"output":text
                    }}));
                self.resume(&mut out);
            }
            _ => return Err("Realtime accepts only tool results and user endpoints".into()),
        }
        Ok(out)
    }

    fn report_playout(&mut self, p: Playout) -> Batch {
        let mut out = Batch::default();
        let Output::Stream(id) = p.output else {
            return out;
        };
        match p.state {
            Playback::Progress => {}
            Playback::Interrupted => {
                let item = self.speech.remove(&id).and_then(|speech| speech.item_id);
                if self.response.as_ref() == Some(&id) {
                    self.interrupt(&mut out);
                }
                // Generation can finish before the speaker drains the queued audio.
                if let Some(item_id) = item {
                    out.send.push(json!({
                        "type": "conversation.item.truncate", "item_id": item_id,
                        "content_index": 0, "audio_end_ms": p.through_ms
                    }));
                }
            }
            Playback::Complete => {
                if let Some(Speech { text, .. }) = self.speech.remove(&id)
                    && !text.is_empty()
                    && p.from_ms == 0
                    && p.through_ms > 0
                {
                    out.events
                        .push(Event::Transcript(TranscriptEvent::Finalized {
                            id,
                            speaker: CallSpeaker::Baka,
                            start_ms: None,
                            text,
                            interrupted: false,
                        }));
                }
            }
        }
        out
    }

    fn receive(&mut self, v: Value) -> Result<Batch, String> {
        let mut out = Batch::default();
        let kind = field(&v, "type")?;
        if let Some(cancelled) = &self.interrupted
            && v["response_id"]
                .as_str()
                .or_else(|| v["response"]["id"].as_str())
                == Some(cancelled)
        {
            if kind == "response.done" {
                self.interrupted = None;
            }
            return Ok(out);
        }
        match kind {
            "session.updated" => {
                let session = &v["session"];
                self.manual_turns = session
                    .pointer("/audio/input/turn_detection")
                    .or_else(|| session.get("turn_detection"))
                    .is_some_and(Value::is_null);
                if !self.ready && !self.draining {
                    self.ready = true;
                    out.events.push(Event::ActivityHint(ActivityHint::Ready));
                }
            }
            "input_audio_buffer.speech_started" => self.interrupt(&mut out),
            "conversation.item.input_audio_transcription.completed" => {
                out.events
                    .push(Event::Transcript(TranscriptEvent::Finalized {
                        id: field(&v, "item_id")?.into(),
                        speaker: CallSpeaker::User,
                        start_ms: None,
                        text: field(&v, "transcript")?.into(),
                        interrupted: false,
                    }));
            }
            "response.created" => {
                self.response_pending = false;
                self.response = Some(field(&v["response"], "id")?.into());
            }
            "response.output_audio.delta"
            | "response.audio.delta"
            | "response.output_audio_transcript.delta"
            | "response.audio_transcript.delta" => {
                let id = field(&v, "response_id")?.to_owned();
                let speech = self.speech.entry(id.clone()).or_default();
                if kind.ends_with("audio.delta") {
                    if speech.item_id.is_none() {
                        speech.item_id = v["item_id"].as_str().map(str::to_owned);
                    }
                    out.events.push(Event::BakaAudio {
                        bytes: audio(&v, "delta", 2)?,
                        output: Output::Stream(id),
                    });
                } else {
                    speech.text.push_str(field(&v, "delta")?);
                    out.events.push(Event::Transcript(TranscriptEvent::Updated {
                        id,
                        speaker: CallSpeaker::Baka,
                        text: speech.text.clone(),
                    }));
                }
            }
            "response.output_item.added" if v["item"]["type"] == "function_call" => {
                let item = &v["item"];
                let call = self
                    .pending
                    .entry(field(item, "call_id")?.into())
                    .or_default();
                call.name = item["name"].as_str().map(str::to_owned);
            }
            "response.function_call_arguments.done" => {
                let call = self
                    .pending
                    .entry(field(&v, "call_id")?.into())
                    .or_default();
                if let Some(name) = v["name"].as_str() {
                    call.name = Some(name.into());
                }
                // Cancelled calls can emit incomplete JSON before the item status arrives.
                call.arguments = Some(field(&v, "arguments")?.into());
            }
            "response.output_item.done" if v["item"]["type"] == "function_call" => {
                let item = &v["item"];
                let id = field(item, "call_id")?.to_owned();
                let pending = self.pending.remove(&id).unwrap_or_default();
                if item["status"] != "completed" || !self.calls.insert(id.clone()) {
                    return Ok(out);
                }
                let name = item["name"]
                    .as_str()
                    .or(pending.name.as_deref())
                    .ok_or("Missing function name")?;
                let raw = item["arguments"]
                    .as_str()
                    .or(pending.arguments.as_deref())
                    .ok_or("Missing function arguments")?;
                let arguments = serde_json::from_str(raw).map_err(|e| e.to_string())?;
                self.resume = true;
                out.events.push(Event::Action(ActionRequest::ToolCall {
                    interrupt: *self.interrupt.borrow(),
                    id,
                    name: name.into(),
                    arguments,
                }));
            }
            "response.done" => {
                let response = &v["response"];
                let id = field(response, "id")?.to_owned();
                if self.response.as_ref() == Some(&id) {
                    self.response = None;
                    self.response_pending = false;
                    self.pending.clear();
                }
                if let Some(usage) = response.get("usage")
                    && let Some(used_tokens) = positive_u32(
                        usage
                            .get("input_tokens")
                            .or_else(|| usage.get("total_tokens")),
                    )
                {
                    let limit_tokens = positive_u32(
                        usage
                            .get("max_context_tokens")
                            .or_else(|| usage.get("context_window")),
                    );
                    out.signals.push(LifecycleSignal::ContextUsage {
                        used_tokens,
                        limit_tokens,
                    });
                }
                if response["status"] == "failed" {
                    let details = &response["status_details"];
                    let code = details
                        .pointer("/error/code")
                        .and_then(Value::as_str)
                        .or_else(|| details["code"].as_str());
                    if let Some(reason) = recoverable_realtime_code(code) {
                        let wire_limit_tokens = positive_u32(
                            details
                                .pointer("/error/max_context_tokens")
                                .or_else(|| details.pointer("/error/context_window"))
                                .or_else(|| details.pointer("/error/n_ctx")),
                        );
                        self.clear_active_state();
                        out.events.push(Event::StopAudio);
                        out.signals.push(LifecycleSignal::Recoverable {
                            recovery: RecoveryMode::Rebuild,
                            reason: reason.into(),
                            wire_limit_tokens,
                            wait_for_eof: false,
                        });
                        return Ok(out);
                    }
                    return Err(details.to_string());
                }
                if response["status"] == "cancelled" {
                    self.speech.remove(&id);
                    self.resume = false;
                } else if self.speech.contains_key(&id) {
                    out.events
                        .push(Event::ActivityHint(ActivityHint::AwaitPlayout {
                            output: Output::Stream(id.clone()),
                            id,
                        }));
                }
                self.resume(&mut out);
            }
            "error" if v["error"]["code"] == "response_cancel_not_active" => {}
            "error" => {
                let err = &v["error"];
                if let Some(reason) = recoverable_realtime_code(err["code"].as_str()) {
                    let wire_limit_tokens = positive_u32(
                        err.get("max_context_tokens")
                            .or_else(|| err.get("context_window"))
                            .or_else(|| err.get("n_ctx")),
                    );
                    self.clear_active_state();
                    out.events.push(Event::StopAudio);
                    out.signals.push(LifecycleSignal::Recoverable {
                        recovery: RecoveryMode::Rebuild,
                        reason: reason.into(),
                        wire_limit_tokens,
                        wait_for_eof: false,
                    });
                    return Ok(out);
                }
                return Err(err.to_string());
            }
            _ => {}
        }
        Ok(out)
    }
}
