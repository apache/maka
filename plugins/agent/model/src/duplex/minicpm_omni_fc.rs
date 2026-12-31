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
    initial: String,
    static_head: Value,
    rolling: bool,
    generation: u64,
    next: u64,
    muted_before: u64,
    pending: BTreeMap<u64, Vec<ActionRequest>>,
    outstanding: BTreeMap<String, String>,
    returned: BTreeSet<String>,
    speech: BTreeMap<u64, Speech>,
    awaiting_receipt: BTreeSet<String>,
    committed: Option<u64>,
}

impl MiniCpmOmniFc {
    pub fn new(mode: InputMode) -> Self {
        Self {
            mode,
            ..Default::default()
        }
    }
    fn id(&self, unit: u64) -> String {
        format!("fc:{}:{unit}", self.generation)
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
            silence_interval: None,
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
        let tools=setup.tools.iter().map(|t|json!({
            "type":"function",
            "function":{"name":t.name,"description":t.description,"parameters":t.input_schema}
        })).collect::<Vec<_>>();
        self.static_head = json!({
            "type":"session.init",
            "payload":{
                "mode":"full_duplex","fc_duplex":true,"input_mode":match self.mode { InputMode::Audio=>"audio",InputMode::Omni=>"omni"},
                "use_tts":true,"generate_audio":true,
                "system":{"segments":[{"kind":"text","text":setup.system}],"tools":tools},
                "config":{"decoding_policy":"constrained_decoding"}
            }
        });
        Ok(self.static_head.clone())
    }
    fn ready(&self) -> bool {
        self.ready
    }
    fn close(&self) -> Option<Value> {
        Some(json!({"type":"session.close"}))
    }
    fn push_media(&mut self, media: Media) -> Result<Batch, String> {
        if !self.ready || media.audio.len() != 64000 {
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
            self.settle(&mut out, Some(unit));
            self.speech.clear();
        }
        Ok(out)
    }
    fn append_context(&mut self, context: Context) -> Result<Batch, String> {
        if !self.ready {
            return Err("FC session not created".into());
        }
        match context {
            Context::RollWindow(bootstrap) => {
                if !self.outstanding.is_empty()
                    || !self.awaiting_receipt.is_empty()
                    || !self.speech.is_empty()
                    || self.committed.map_or(0, |v| v + 1) != self.next
                {
                    return Err("finish current FC unit and tools before rotating".into());
                }
                self.rolling = true;
                self.ready = false;
                self.initial = bootstrap_text(&bootstrap);
                Ok(Batch::send(self.close().expect("FC session close")))
            }
            Context::Background(text) => Ok(Batch::send(
                json!({"type":"input.standalone_event","event_id":uuid::Uuid::new_v4(),"content":text}),
            )),
            Context::ToolResult { id, text, .. } => {
                let id = self
                    .outstanding
                    .remove(&id)
                    .ok_or("unknown or already returned tool")?;
                self.returned.insert(id.clone());
                self.awaiting_receipt.insert(id.clone());
                Ok(Batch::send(
                    json!({"type":"input.tool_result","tool_call_id":id,"content":text}),
                ))
            }
            _ => Err("unsupported FC context".into()),
        }
    }
    fn report_playout(&mut self, playout: Playout) -> Batch {
        let mut out = Batch::default();
        let Output::Fc { generation, unit } = playout.output else {
            return out;
        };
        if generation != self.generation || unit >= self.next || playout.state == Playback::Progress
        {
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
                self.ready = true;
                if !self.initial.is_empty() {
                    let text = std::mem::take(&mut self.initial);
                    out = self.append_context(Context::Background(text))?;
                }
                out.events.push(Event::ActivityHint(ActivityHint::Ready));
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
            }
            "response.spoken.delta" => {
                let unit = number(&v, "unit_index")?;
                if unit < self.muted_before {
                    return Ok(out);
                }
                if v["audio"].is_string() {
                    if number(&v, "sample_rate")? != 24000 {
                        return Err("unexpected FC audio rate".into());
                    }
                    self.speech.entry(unit).or_default().audio = AudioState::Queued;
                    out.events.push(Event::BakaAudio {
                        output: Output::Fc {
                            generation: self.generation,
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
                if reason == "turn_eos" && unit >= self.muted_before {
                    // FC can send the tail PCM after turn_eos, with no text in that unit.
                    self.speech.entry(unit).or_default().ends_turn = true;
                    self.settle(&mut out, None);
                }
                out.events
                    .push(Event::ActivityHint(ActivityHint::FcDecision {
                        unit,
                        listen: reason == "listen",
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
                if self.speech.contains_key(&unit) {
                    out.events
                        .push(Event::ActivityHint(ActivityHint::AwaitPlayout {
                            id: self.id(unit),
                            output: Output::Fc {
                                generation: self.generation,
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
                    {
                        let scoped = if self.generation == 0 {
                            id.clone()
                        } else {
                            format!("{}:{id}", self.generation)
                        };
                        if self.outstanding.insert(scoped.clone(), id).is_none() {
                            out.events.push(Event::Action(ActionRequest::ToolCall {
                                interrupt,
                                id: scoped,
                                name,
                                arguments,
                            }));
                        }
                    }
                }
            }
            "session.closed" if self.rolling => {
                *self = Self {
                    mode: self.mode,
                    static_head: std::mem::take(&mut self.static_head),
                    initial: std::mem::take(&mut self.initial),
                    generation: self.generation + 1,
                    interrupt: self.interrupt.clone(),
                    ..Default::default()
                };
                out.wait_for_eof = true;
                out.reconnect = Some(self.static_head.clone());
            }
            "session.closed" => out
                .events
                .push(Event::Closed(field(&v, "reason")?.to_owned())),
            "response.warning" => out
                .events
                .push(Event::ActivityHint(ActivityHint::Status(v.to_string()))),
            "error" => return Err(v.to_string()),
            _ => {}
        }
        Ok(out)
    }
}
