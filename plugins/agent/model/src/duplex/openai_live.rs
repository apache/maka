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
pub struct OpenAiLive {
    ready: bool,
    draining: bool,
    user_no: u64,
    user_through_ms: u64,
    delegation: Option<(u64, String)>,
    spoken_no: u64,
    user: Vec<(u64, u64, String)>,
    spoken: Vec<(u64, u64, String)>,
}

fn take_prefix(parts: &mut Vec<(u64, u64, String)>, through: u64) -> Option<(u64, String)> {
    let start = parts.first()?.0;
    let end = parts.iter().take_while(|(_, ms, _)| *ms <= through).count();
    let text: String = parts.drain(..end).map(|(_, _, text)| text).collect();
    (!text.trim().is_empty()).then_some((start, text))
}

impl OpenAiLive {
    fn endpoint(&mut self, through: u64, out: &mut Batch) {
        let Some((start, text)) = take_prefix(&mut self.user, through) else {
            return;
        };
        // A VAD endpoint seals the available caption, but the same turn's tail can arrive later.
        if start < self.user_through_ms
            && let Some((_, prefix)) = &mut self.delegation
        {
            prefix.push_str(&text);
        } else {
            self.delegation = Some((start, text.clone()));
        }
        out.events
            .push(Event::Transcript(TranscriptEvent::Finalized {
                speaker: CallSpeaker::User,
                id: format!("user:{}", self.user_no),
                start_ms: Some(start),
                text,
                interrupted: false,
            }));
        self.user_no += 1;
    }

    fn output(&self) -> String {
        format!("baka:{}", self.spoken_no)
    }
}

impl RealtimeModelAdapter for OpenAiLive {
    fn capabilities(&self) -> RealtimeCapabilities {
        RealtimeCapabilities {
            input_hz: 24000,
            output_hz: 24000,
            encoding: Audio::Pcm16,
            unit_samples: None,
            vision: Vision::None,
            context: ContextSupport::Delegation,
            user_endpoint: true,
            emits_user_transcript: RealtimeProtocol::OpenaiLive.emits_user_transcript(),
            user_text: false,
            silence_interval: None,
            window: WindowSpec {
                policy: WindowPolicy::ServerManaged,
                max_session_age: Some(Duration::from_secs(30 * 60)),
            },
            session_relative_clock: true,
        }
    }

    fn open(&mut self, setup: Setup) -> Result<Value, String> {
        *self = Self::default();
        let mut session = json!({"model":setup.model,"instructions":setup.system,"audio":{"format":{"type":"audio/pcm","rate":24000}},"delegation":{"type":"client"}});
        let context = setup.context();
        if !context.is_empty() {
            session["input"] = json!([{"type":"message","role":"user","content":[{"type":"input_text","text":context}]}]);
        }
        Ok(json!({"type":"session.start","session":session}))
    }

    fn ready(&self) -> bool {
        self.ready
    }

    fn close(&self) -> Option<Value> {
        (!self.draining).then(|| json!({"type":"session.close"}))
    }

    fn begin_drain(&mut self) -> Result<Batch, String> {
        let mut out = Batch::default();
        let frame = self.close();
        self.draining = true;
        self.ready = false;
        self.endpoint(u64::MAX, &mut out);
        if let Some(frame) = frame {
            out.send.push(frame);
        }
        Ok(out)
    }

    fn push_media(&mut self, m: Media) -> Result<Batch, String> {
        if !self.ready
            || self.draining
            || m.jpeg.is_some()
            || m.audio.is_empty()
            || !m.audio.len().is_multiple_of(2)
        {
            return Err("expected Live PCM16".into());
        }
        Ok(Batch::send(
            json!({"type":"session.input_audio.append","audio":STANDARD.encode(m.audio)}),
        ))
    }

    fn append_context(&mut self, c: Context) -> Result<Batch, String> {
        if !self.ready || self.draining {
            return Err("Live session not started".into());
        }
        let (kind, id, text) = match c {
            Context::Thinking { id, text } => ("session.thinking.append", id, text),
            Context::Commentary { id, text } => ("session.commentary.append", id, text),
            Context::Background(text) if !self.draining => {
                return Ok(Batch::send(
                    json!({"type":"session.instructions.append","content":text}),
                ));
            }
            Context::UserText(_) => {
                return Err("OpenAI Live does not support typed user text".into());
            }
            Context::UserEndpoint { through_ms } if !self.draining => {
                let mut out = Batch::default();
                if through_ms > self.user_through_ms {
                    if self.user_through_ms != 0 {
                        self.endpoint(self.user_through_ms, &mut out);
                    }
                    self.delegation = None;
                }
                self.endpoint(through_ms, &mut out);
                self.user_through_ms = through_ms;
                return Ok(out);
            }
            Context::ToolResult { .. } | Context::Background(_) | Context::UserEndpoint { .. } => {
                return Err("client delegation expects commentary".into());
            }
        };
        Ok(Batch::send(
            json!({"type":kind,"delegation_id":id,"content":text}),
        ))
    }

    fn report_playout(&mut self, p: Playout) -> Batch {
        let mut out = Batch::default();
        let id = self.output();
        if p.output != Output::Stream(id.clone()) || p.state == Playback::Progress {
            return out;
        }
        let interrupted = p.state == Playback::Interrupted;
        if interrupted {
            out.events.push(Event::StopAudio);
        }
        self.spoken.retain(|(start, _, _)| *start >= p.from_ms);
        if let Some((start, text)) = take_prefix(&mut self.spoken, p.through_ms) {
            out.events
                .push(Event::Transcript(TranscriptEvent::Finalized {
                    speaker: CallSpeaker::Baka,
                    id,
                    start_ms: Some(start),
                    text,
                    interrupted,
                }));
        }
        if interrupted {
            self.spoken.clear();
        }
        self.spoken_no += 1;
        out
    }

    fn receive(&mut self, v: Value) -> Result<Batch, String> {
        let mut out = Batch::default();
        let kind = field(&v, "type")?;
        match kind {
            "session.started" => {
                if !self.draining {
                    self.ready = true;
                    out.events.push(Event::ActivityHint(ActivityHint::Ready));
                }
            }
            "session.delegation.created" if v["delegation"]["target"] == "client" => {
                let offset_ms = number(&v, "offset_ms")?;
                self.endpoint(offset_ms, &mut out);
                out.events.push(Event::Action(ActionRequest::Delegation {
                    id: field(&v["delegation"], "id")?.into(),
                    offset_ms,
                    message: self
                        .delegation
                        .take_if(|(start, _)| *start <= offset_ms)
                        .map(|(_, text)| text),
                }));
            }
            "session.input_transcript.delta" | "session.output_transcript.delta" => {
                let delta = field(&v, "delta")?;
                if delta.is_empty() {
                    return Ok(out);
                }
                let start = number(&v, "start_ms")?;
                let end = number(&v, "end_ms")?;
                let (speaker, id, parts) = if kind == "session.input_transcript.delta" {
                    // The desktop VAD boundary can arrive before the server's last caption.
                    if self.user_through_ms != 0 && end > self.user_through_ms {
                        self.endpoint(self.user_through_ms, &mut out);
                        self.user_through_ms = 0;
                    }
                    (
                        CallSpeaker::User,
                        format!("user:{}", self.user_no),
                        &mut self.user,
                    )
                } else {
                    (CallSpeaker::Baka, self.output(), &mut self.spoken)
                };
                parts.push((start, end, delta.into()));
                let text = parts.iter().map(|(_, _, s)| s.as_str()).collect();
                out.events.push(Event::Transcript(TranscriptEvent::Updated {
                    id,
                    speaker,
                    text,
                }));
            }
            "session.output_audio.delta" => out.events.push(Event::BakaAudio {
                output: Output::Stream(self.output()),
                bytes: audio(&v, "delta", 2)?,
            }),
            "session.closed" => {
                self.endpoint(u64::MAX, &mut out);
                self.ready = false;
                if self.draining {
                    out.signals.push(LifecycleSignal::Drained);
                } else {
                    let reason = field(&v, "reason")?;
                    match reason {
                        "expired" | "connection_lost" => {
                            out.events.push(Event::StopAudio);
                            out.signals.push(LifecycleSignal::Recoverable {
                                recovery: RecoveryMode::Rebuild,
                                reason: reason.into(),
                                wire_limit_tokens: None,
                                wait_for_eof: false,
                            });
                        }
                        _ => {
                            out.events.push(Event::Closed(reason.into()));
                        }
                    }
                }
            }
            "error" => return Err(v["error"].to_string()),
            _ => {}
        }
        Ok(out)
    }
}
