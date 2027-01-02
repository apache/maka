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

struct Transcript {
    speaker: CallSpeaker,
    text: String,
    stopped: bool,
    output: Output,
}

#[derive(Default)]
pub struct GeminiLive {
    interrupt: tokio::sync::watch::Sender<u64>,
    ready: bool,
    draining: bool,
    disconnect_sent: bool,
    interaction: Option<String>,
    calls: BTreeMap<String, String>,
    transcripts: BTreeMap<String, Transcript>,
    stream: String,
}

impl RealtimeModelAdapter for GeminiLive {
    fn capabilities(&self) -> RealtimeCapabilities {
        RealtimeCapabilities {
            input_hz: 16000,
            output_hz: 24000,
            encoding: Audio::Pcm16,
            unit_samples: None,
            vision: Vision::OptionalJpeg,
            context: ContextSupport::ToolResultOnly,
            user_endpoint: false,
            emits_user_transcript: RealtimeProtocol::GeminiLive.emits_user_transcript(),
            user_text: false,
            silence_interval: Some(Duration::from_millis(100)),
            window: WindowSpec {
                policy: WindowPolicy::ServerManaged,
                max_session_age: None,
            },
            session_relative_clock: false,
        }
    }

    fn open(&mut self, setup: Setup) -> Result<Value, String> {
        *self = Self {
            interrupt: setup.interrupt.clone(),
            ..Self::default()
        };
        let tools = setup
            .tools
            .iter()
            .map(|t| {
                json!({
                    "type":"function","name":t.name,"description":t.description,"parameters":t.input_schema
                })
            })
            .collect::<Vec<_>>();
        let mut create = json!({"event_type":"interaction.create","model":setup.model,"store":false,"system_instruction":setup.system,"tools":tools});
        let context = setup.context();
        if !context.is_empty() {
            create["input"] = json!(context);
            create["input_mode"] = json!("silent");
        }
        Ok(create)
    }

    fn ready(&self) -> bool {
        self.ready
    }

    fn close(&self) -> Option<Value> {
        (!self.disconnect_sent).then(|| json!({"event_type":"interaction.complete"}))
    }

    fn reattach(&mut self) -> Result<Option<Value>, String> {
        let Some(id) = self.interaction.as_ref() else {
            return Ok(None);
        };
        self.ready = false;
        self.draining = false;
        self.disconnect_sent = false;
        self.stream.clear();
        self.transcripts.clear();
        Ok(Some(json!({"event_type":"interaction.connect","id":id})))
    }

    fn begin_drain(&mut self) -> Result<Batch, String> {
        let mut out = Batch::default();
        self.ready = false;
        self.draining = true;
        self.stream.clear();
        self.transcripts.clear();
        if self.interaction.is_some() && !self.disconnect_sent {
            // Wait for server EOF after interaction.disconnect (bounded by supervisor drain timeout).
            self.disconnect_sent = true;
            out.send
                .push(json!({"event_type":"interaction.disconnect"}));
        } else if self.interaction.is_none() {
            out.signals.push(LifecycleSignal::Drained);
        }
        Ok(out)
    }

    fn push_media(&mut self, m: Media) -> Result<Batch, String> {
        if !self.ready || self.draining || m.audio.is_empty() || !m.audio.len().is_multiple_of(2) {
            return Err("expected Gemini PCM16".into());
        }
        let mut out =
            Batch::send(json!({"event_type":"input.audio.append","data":STANDARD.encode(m.audio)}));
        if let Some(jpeg) = m.jpeg {
            out.send.push(json!({"event_type":"input.video.append","mime_type":"image/jpeg","data":STANDARD.encode(jpeg)}));
        }
        Ok(out)
    }

    fn append_context(&mut self, c: Context) -> Result<Batch, String> {
        if !self.ready {
            return Err("Gemini session not connected".into());
        }
        let Context::ToolResult {
            id, text, is_error, ..
        } = c
        else {
            if matches!(c, Context::UserText(_)) {
                return Err("Gemini Live does not support typed user text".into());
            }
            return Err("Gemini Duplex accepts only function results".into());
        };
        let name = self
            .calls
            .remove(&id)
            .ok_or("unknown Gemini function call")?;
        Ok(Batch::send(
            json!({"event_type":"function_result","name":name,"call_id":id,"is_error":is_error,"result":{"text":text}}),
        ))
    }

    fn report_playout(&mut self, p: Playout) -> Batch {
        let mut batch = Batch::default();
        if p.state == Playback::Progress {
            return batch;
        }
        if p.state == Playback::Interrupted {
            if p.output != self.output() {
                return batch;
            }
            self.transcripts
                .retain(|_, t| t.speaker == CallSpeaker::User || t.output != p.output);
            batch.events.push(Event::StopAudio);
            return batch;
        }
        if let Some(id) = p.transcript_id
            && let Some(t) = self.transcripts.get(&id)
            && t.speaker == CallSpeaker::Baka
            && t.stopped
            && t.output == p.output
        {
            let t = self.transcripts.remove(&id).unwrap();
            if !t.text.is_empty() && p.from_ms == 0 && p.through_ms > 0 {
                batch
                    .events
                    .push(Event::Transcript(TranscriptEvent::Finalized {
                        id,
                        speaker: t.speaker,
                        start_ms: None,
                        text: t.text,
                        interrupted: false,
                    }));
            }
        }
        batch
    }

    fn receive(&mut self, v: Value) -> Result<Batch, String> {
        let mut out = Batch::default();
        let kind = field(&v, "event_type")?;
        match kind {
            "interaction.created" | "interaction.connected" => {
                if kind == "interaction.created" {
                    self.interaction = Some(field(&v, "interaction_id")?.into());
                }
                self.draining = false;
                self.disconnect_sent = false;
                self.ready = true;
                out.events.push(Event::ActivityHint(ActivityHint::Ready));
            }
            "interaction.requires_reconnection" => {
                self.ready = false;
                self.stream.clear();
                self.transcripts.clear();
                out.events.push(Event::StopAudio);
                out.signals.push(LifecycleSignal::Draining {
                    recovery: RecoveryMode::Reattach,
                });
            }
            "output.audio.start" | "output.audio.append" => {
                if let Some(stream) = v["stream_id"].as_str() {
                    self.stream = stream.into();
                }
                if kind == "output.audio.append" {
                    out.events.push(Event::BakaAudio {
                        output: self.output(),
                        bytes: audio(&v, "data", 2)?,
                    });
                }
            }
            "output.interrupted" => {
                self.transcripts
                    .retain(|_, t| t.speaker == CallSpeaker::User);
                out.events.push(Event::StopAudio);
            }
            "output.transcript.start" => {
                if let Some(stream) = v["stream_id"].as_str() {
                    self.stream = stream.into();
                }
                let speaker = match field(&v, "source")? {
                    "user" => CallSpeaker::User,
                    "model" => CallSpeaker::Baka,
                    _ => return Err("invalid transcript source".into()),
                };
                self.transcripts.insert(
                    self.id(&v)?,
                    Transcript {
                        speaker,
                        output: self.output(),
                        text: String::new(),
                        stopped: false,
                    },
                );
            }
            "output.transcript.delta" => {
                let id = self.id(&v)?;
                let Some(t) = self.transcripts.get_mut(&id) else {
                    return Ok(out);
                };
                if t.stopped {
                    return Ok(out);
                }
                let delta = field(&v, "text")?;
                let text = if v["transcription_type"] == "interim" {
                    format!("{}{delta}", t.text)
                } else {
                    t.text.push_str(delta);
                    t.text.clone()
                };
                out.events.push(Event::Transcript(TranscriptEvent::Updated {
                    id,
                    speaker: t.speaker,
                    text,
                }));
            }
            "output.transcript.stop" => {
                let id = self.id(&v)?;
                let Some(t) = self.transcripts.get_mut(&id) else {
                    return Ok(out);
                };
                if t.speaker == CallSpeaker::Baka && !t.text.is_empty() {
                    t.stopped = true;
                    out.events
                        .push(Event::ActivityHint(ActivityHint::AwaitPlayout {
                            id,
                            output: t.output.clone(),
                        }));
                } else {
                    let t = self.transcripts.remove(&id).unwrap();
                    if t.speaker == CallSpeaker::User && !t.text.is_empty() {
                        out.events
                            .push(Event::Transcript(TranscriptEvent::Finalized {
                                id,
                                speaker: t.speaker,
                                text: t.text,
                                interrupted: false,
                                start_ms: None,
                            }));
                    }
                }
            }
            "function_call" => {
                let id = field(&v, "call_id")?.to_owned();
                let name = field(&v, "name")?.to_owned();
                if !v["arguments"].is_object() {
                    return Err("missing Gemini arguments".into());
                }
                if !self.calls.contains_key(&id) {
                    self.calls.insert(id.clone(), name.clone());
                    out.events.push(Event::Action(ActionRequest::ToolCall {
                        interrupt: *self.interrupt.borrow(),
                        id,
                        name,
                        arguments: v["arguments"].clone(),
                    }));
                }
            }
            "interaction.status_update" => out.events.push(Event::ActivityHint(
                ActivityHint::Status(field(&v, "status")?.into()),
            )),
            "interaction.completed" | "interaction.cancelled" => {
                out.events.push(Event::Closed(kind.into()))
            }
            "error" => return Err(v["error"].to_string()),
            _ => {}
        }
        Ok(out)
    }
}

impl GeminiLive {
    fn output(&self) -> Output {
        Output::Stream(format!("gemini:{}", self.stream))
    }

    fn id(&self, v: &Value) -> Result<String, String> {
        Ok(field(v, "transcript_id")?.into())
    }
}
