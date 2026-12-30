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

use super::send;
use maka_audio_duplex::{OutputStreamId, Playout as Speaker, PlayoutCompletion};
use maka_model::duplex::{
    ActivityHint, Audio, ContextSupport, Event, Input, Output, Playback, Playout,
    RealtimeCapabilities,
};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::Sender;

struct Segment {
    output: Output,
    transcript: Option<String>,
    start: u64,
    end: u64,
    from_ms: u64,
    last_audio: Instant,
}

impl Segment {
    fn sealed(&self, context: ContextSupport) -> bool {
        if self.start == self.end {
            return false;
        }
        if self.transcript.is_some() {
            return true;
        }
        // FC can deliver an audio-only tail after commit with no AwaitPlayout.
        // OpenAI Live has no output stop event.
        match context {
            ContextSupport::StandaloneEvent => self.last_audio.elapsed() >= Duration::from_secs(1),
            ContextSupport::Delegation => self.last_audio.elapsed() >= Duration::from_millis(250),
            ContextSupport::ToolResultOnly => false,
        }
    }

    fn report(self, played: u64, rate: u32, state: Playback) -> Input {
        let samples = played.min(self.end).saturating_sub(self.start);
        Input::Playout(Playout {
            output: self.output,
            transcript_id: self.transcript,
            from_ms: self.from_ms,
            through_ms: self.from_ms + samples * 1000 / u64::from(rate),
            state,
        })
    }
}

pub(super) struct PlaybackQueue {
    caps: RealtimeCapabilities,
    speaker: Speaker,
    segments: Vec<Segment>,
    submitted: u64,
    played: u64,
    session_ms: u64,
    closed: Option<Output>,
}

impl PlaybackQueue {
    pub(super) fn start(caps: RealtimeCapabilities) -> Result<Self, String> {
        Ok(Self {
            caps,
            speaker: Self::speaker(caps.output_hz)?,
            segments: Vec::new(),
            submitted: 0,
            played: 0,
            session_ms: 0,
            closed: None,
        })
    }

    fn speaker(rate: u32) -> Result<Speaker, String> {
        Speaker::start(OutputStreamId(0), rate, 0, rate as usize * 30)
    }

    fn stale(&self, output: &Output) -> bool {
        match (&self.closed, output) {
            (Some(last @ Output::Fc { .. }), Output::Fc { .. }) => {
                output <= last && !self.segments.iter().any(|s| &s.output == output)
            }
            _ => self.closed.as_ref() == Some(output),
        }
    }

    fn segment(&mut self, output: Output) -> Result<usize, String> {
        if let Some(i) = self.segments.iter().position(|s| s.output == output) {
            return Ok(i);
        }
        if self.segments.len() >= 64 {
            return Err("Too many pending audio outputs".into());
        }
        self.segments.push(Segment {
            output,
            transcript: None,
            start: self.submitted,
            end: self.submitted,
            from_ms: if self.caps.context == ContextSupport::Delegation {
                self.session_ms
            } else {
                0
            },
            last_audio: Instant::now(),
        });
        Ok(self.segments.len() - 1)
    }

    pub(super) fn event(
        &mut self,
        event: Event,
        input: &Sender<Input>,
        speaking: bool,
    ) -> Result<(), String> {
        match event {
            Event::StopAudio => {
                self.interrupt(input)?;
            }
            Event::ActivityHint(ActivityHint::AwaitPlayout { id, output }) => {
                if !self.stale(&output) {
                    let i = self.segment(output)?;
                    self.segments[i].transcript = Some(id);
                }
            }
            Event::BakaAudio { output, bytes } => {
                if self.stale(&output) || bytes.is_empty() {
                    return Ok(());
                }
                let i = self.segment(output)?;
                let segment = &mut self.segments[i];
                if segment.start == segment.end {
                    segment.start = self.submitted;
                    segment.end = self.submitted;
                }
                if speaking || segment.end != self.submitted {
                    self.interrupt(input)?;
                    return Ok(());
                }
                let pcm: Vec<i16> = match self.caps.encoding {
                    Audio::Pcm16 => bytes
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|&b| i16::from_le_bytes(b))
                        .collect(),
                    Audio::Float32 => bytes
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|&b| (f32::from_le_bytes(b) * 32768.0).round() as i16)
                        .collect(),
                };
                self.speaker.push(&pcm)?;
                self.submitted += pcm.len() as u64;
                segment.end = self.submitted;
                segment.last_audio = Instant::now();
            }
            _ => return Err("Unexpected realtime device event".into()),
        }
        Ok(())
    }

    pub(super) fn advance(&mut self, input: &Sender<Input>) -> Result<bool, String> {
        self.session_ms += 20;
        if self.speaker.completion().is_some() {
            return Err("Audio output device failed".into());
        }
        let played = self.speaker.played_samples();
        let audible = played > self.played;
        self.played = played;
        for segment in self
            .segments
            .extract_if(.., |s| s.end <= played && s.sealed(self.caps.context))
        {
            if self.caps.context != ContextSupport::ToolResultOnly {
                self.closed = Some(segment.output.clone());
            }
            send(
                input,
                segment.report(played, self.caps.output_hz, Playback::Complete),
            )?;
        }
        Ok(audible)
    }

    pub(super) fn interrupt(&mut self, input: &Sender<Input>) -> Result<bool, String> {
        if self.segments.is_empty() {
            return Ok(false);
        }
        self.stop(input, None)?;
        self.speaker = Self::speaker(self.caps.output_hz)?;
        self.submitted = 0;
        self.played = 0;
        Ok(true)
    }

    pub(super) fn stop(
        &mut self,
        input: &Sender<Input>,
        shutdown: Option<&tokio_util::sync::CancellationToken>,
    ) -> Result<(), String> {
        let cut = self.speaker.clear();
        if cut.completion == PlayoutCompletion::DeviceFailed {
            return Err("Audio output device failed".into());
        }
        let played = cut.range.end_sample;
        for segment in self.segments.drain(..) {
            self.closed = Some(segment.output.clone());
            let state = if segment.end <= played && segment.sealed(self.caps.context) {
                Playback::Complete
            } else {
                Playback::Interrupted
            };
            let report = segment.report(played, self.caps.output_hz, state);
            send_report(input, report, shutdown)?;
        }
        Ok(())
    }
}

fn send_report(
    input: &Sender<Input>,
    report: Input,
    shutdown: Option<&tokio_util::sync::CancellationToken>,
) -> Result<(), String> {
    match input.try_send(report) {
        Ok(()) => Ok(()),
        Err(tokio::sync::mpsc::error::TrySendError::Closed(_))
            if shutdown.is_some_and(|token| token.is_cancelled()) =>
        {
            Ok(())
        }
        Err(error) => Err(format!("Realtime device input failed: {error}")),
    }
}

#[test]
fn only_discard_tail_reports_when_both_session_and_input_are_closed() {
    let (tx, rx) = tokio::sync::mpsc::channel(1);
    let stop = tokio_util::sync::CancellationToken::new();
    let report = || {
        Input::Playout(Playout {
            output: Output::Stream("speech".into()),
            transcript_id: None,
            from_ms: 0,
            through_ms: 50,
            state: Playback::Interrupted,
        })
    };
    drop(rx);
    assert!(send_report(&tx, report(), Some(&stop)).is_err());
    stop.cancel();
    send_report(&tx, report(), Some(&stop)).unwrap();
    assert!(send_report(&tx, report(), None).is_err());
}
