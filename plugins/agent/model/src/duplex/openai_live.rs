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

pub const URL: &str = "wss://api.openai.com/v1/live/sessions";

#[derive(Default)]
pub struct OpenAiLive {
    ready: bool,
    user_no: u64,
    spoken_no: u64,
    user: Vec<(u64, u64, String)>,
    spoken: Vec<(u64, u64, String)>,
}

fn finish(
    parts: &mut Vec<(u64, u64, String)>,
    id: String,
    speaker: CallSpeaker,
    through: u64,
    interrupted: bool,
    out: &mut Batch,
) {
    let start_ms = parts.first().map(|p| p.0);
    let end = parts.iter().take_while(|(_, ms, _)| *ms <= through).count();
    let text: String = parts.drain(..end).map(|(_, _, text)| text).collect();
    if interrupted {
        parts.clear()
    }
    if !text.trim().is_empty() {
        out.events
            .push(Event::Transcript(TranscriptEvent::Finalized {
                speaker,
                id,
                start_ms,
                text,
                interrupted,
            }));
    }
}

impl OpenAiLive {
    fn endpoint(&mut self, through: u64, out: &mut Batch) {
        let n = self.user.len();
        finish(
            &mut self.user,
            format!("user:{}", self.user_no),
            CallSpeaker::User,
            through,
            false,
            out,
        );
        if self.user.len() != n {
            self.user_no += 1;
        }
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
            silence_interval: None,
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
    fn close(&self) -> Value {
        json!({"type":"session.close"})
    }
    fn push_media(&mut self, m: Media) -> Result<Batch, String> {
        if !self.ready || m.jpeg.is_some() || m.audio.is_empty() || !m.audio.len().is_multiple_of(2)
        {
            return Err("expected Live PCM16".into());
        }
        Ok(Batch::send(
            json!({"type":"session.input_audio.append","audio":STANDARD.encode(m.audio)}),
        ))
    }
    fn append_context(&mut self, c: Context) -> Result<Batch, String> {
        if !self.ready {
            return Err("Live session not started".into());
        }
        let (kind, id, text) = match c {
            Context::Thinking { id, text } => ("session.thinking.append", id, text),
            Context::Commentary { id, text } => ("session.commentary.append", id, text),
            Context::Background(text) => {
                return Ok(Batch::send(
                    json!({"type":"session.instructions.append","content":text}),
                ));
            }
            Context::UserEndpoint { through_ms } => {
                let mut out = Batch::default();
                self.endpoint(through_ms, &mut out);
                return Ok(out);
            }
            Context::RollWindow(_) | Context::ToolResult { .. } => {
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
        finish(
            &mut self.spoken,
            id,
            CallSpeaker::Baka,
            p.through_ms,
            interrupted,
            &mut out,
        );
        self.spoken_no += 1;
        out
    }
    fn receive(&mut self, v: Value) -> Result<Batch, String> {
        let mut out = Batch::default();
        let kind = field(&v, "type")?;
        match kind {
            "session.started" => {
                self.ready = true;
                out.events.push(Event::ActivityHint(ActivityHint::Ready));
            }
            "session.delegation.created" if v["delegation"]["target"] == "client" => {
                let offset_ms = number(&v, "offset_ms")?;
                self.endpoint(offset_ms, &mut out);
                out.events.push(Event::Action(ActionRequest::Delegation {
                    id: field(&v["delegation"], "id")?.into(),
                    offset_ms,
                }));
            }
            "session.input_transcript.delta" | "session.output_transcript.delta" => {
                let (speaker, id, parts) = if kind == "session.input_transcript.delta" {
                    (
                        CallSpeaker::User,
                        format!("user:{}", self.user_no),
                        &mut self.user,
                    )
                } else {
                    (CallSpeaker::Baka, self.output(), &mut self.spoken)
                };
                let delta = field(&v, "delta")?;
                if delta.is_empty() {
                    return Ok(out);
                }
                parts.push((number(&v, "start_ms")?, number(&v, "end_ms")?, delta.into()));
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
                out.events.push(Event::Closed(field(&v, "reason")?.into()));
            }
            "error" => return Err(v["error"].to_string()),
            _ => {}
        }
        Ok(out)
    }
}
