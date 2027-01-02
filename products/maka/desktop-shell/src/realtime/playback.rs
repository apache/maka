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

use super::{fc::Duplex, send};
use maka_audio_duplex::{OutputStreamId, Playout as Speaker, PlayoutCompletion};
use maka_model::duplex::{
    ActivityHint, Audio, Event, FcTurnState, Input, Output, Playback, Playout,
    RealtimeCapabilities, Vision,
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
    fn sealed(&self, caps: &RealtimeCapabilities) -> bool {
        if self.start == self.end {
            return false;
        }
        if self.transcript.is_some() {
            return true;
        }
        // Session-relative streams have no output stop event; framed unit streams may deliver an audio-only tail.
        if caps.session_relative_clock {
            self.last_audio.elapsed() >= Duration::from_millis(250)
        } else if caps.unit_samples.is_some() {
            self.last_audio.elapsed() >= Duration::from_secs(1)
        } else {
            false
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
            aligned_prefix: None,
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
    last_fc: Option<(u64, u64)>,
    held: Option<(Output, Vec<i16>)>,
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
            last_fc: None,
            held: None,
        })
    }

    fn speaker(rate: u32) -> Result<Speaker, String> {
        Speaker::start(OutputStreamId(0), rate, 0, rate as usize * 30)
    }

    fn stale(&self, output: &Output, fc: Option<&Duplex>) -> bool {
        if let Output::Fc { unit, .. } = output
            && fc.unwrap().muted(*unit)
        {
            return true;
        }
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
            from_ms: if self.caps.session_relative_clock {
                self.session_ms
            } else {
                0
            },
            last_audio: Instant::now(),
        });
        Ok(self.segments.len() - 1)
    }

    pub(super) fn queued_ms(&self) -> u64 {
        ((self.submitted - self.played) * 1000).div_ceil(u64::from(self.caps.output_hz))
    }

    pub(super) fn played_samples(&self) -> u64 {
        self.played
    }

    fn append(&mut self, i: usize, pcm: &[i16]) -> Result<(), String> {
        let segment = &mut self.segments[i];
        if segment.start == segment.end {
            segment.start = self.submitted;
        }
        self.speaker.push(pcm)?;
        self.submitted += pcm.len() as u64;
        segment.end = self.submitted;
        segment.last_audio = Instant::now();
        Ok(())
    }

    fn release_held(&mut self) -> Result<(), String> {
        if let Some((output, pcm)) = self.held.take() {
            let i = self.segment(output)?;
            self.append(i, &pcm)?;
        }
        Ok(())
    }

    pub(super) fn event(
        &mut self,
        event: Event,
        input: &Sender<Input>,
        speaking: bool,
        mut fc: Option<&mut Duplex>,
    ) -> Result<(), String> {
        match event {
            Event::ActivityHint(ActivityHint::FcDecision { unit, state }) => {
                fc.unwrap().decision(unit, state);
                if state != FcTurnState::Speaking {
                    self.release_held()?;
                }
            }
            Event::ActivityHint(ActivityHint::Ready) => {
                // New epoch session started: reset session-relative clock and per-epoch output fences.
                self.interrupt(input)?;
                self.session_ms = 0;
                self.closed = None;
                self.last_fc = None;
                self.held = None;
                if let Some(d) = fc.as_deref_mut() {
                    d.reset_session();
                }
            }
            Event::StopAudio => {
                self.interrupt(input)?;
            }
            Event::ActivityHint(ActivityHint::AwaitPlayout { id, output }) => {
                if !self.stale(&output, fc.as_deref()) {
                    let i = self.segment(output)?;
                    self.segments[i].transcript = Some(id);
                }
            }
            Event::BakaAudio { output, bytes } => {
                if self.stale(&output, fc.as_deref()) || bytes.is_empty() {
                    return Ok(());
                }
                if let Some(d) = fc.as_deref_mut()
                    && d.interrupt_talking(input, || self.interrupt(input).map(|_| ()))?
                {
                    return Ok(());
                }
                let i = self.segment(output)?;
                let segment = &self.segments[i];
                if speaking || (segment.start != segment.end && segment.end != self.submitted) {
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
                let mut samples = &pcm[..];
                if let Output::Fc { generation, unit } = segment.output {
                    fc.unwrap().received(unit);
                    let first = self
                        .last_fc
                        .is_none_or(|(g, u)| g != generation || (unit != u && unit != u + 1));
                    self.last_fc = Some((generation, unit));
                    let continuation = self.held.is_some();
                    self.release_held()?;
                    if self.caps.vision == Vision::RequiredJpegPerUnit {
                        if first {
                            self.speaker.push(&[0; 60 * 24])?;
                            self.submitted += 60 * 24;
                        }
                    } else if first || continuation {
                        match onset(&pcm, continuation) {
                            Onset::Hold(tail) => {
                                self.held = Some((self.segments[i].output.clone(), tail.to_vec()));
                                return Ok(());
                            }
                            Onset::Play(trimmed) => samples = trimmed,
                        }
                    }
                }
                self.append(i, samples)?;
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
        let caps = self.caps;
        for segment in self
            .segments
            .extract_if(.., |s| s.end <= played && s.sealed(&caps))
        {
            if caps.session_relative_clock || caps.unit_samples.is_some() {
                self.closed = Some(segment.output.clone());
            }
            send(
                input,
                segment.report(played, self.caps.output_hz, Playback::Complete),
            )?;
        }
        if let Some(last @ Output::Fc { .. }) = &self.closed {
            self.segments
                .retain(|s| s.start != s.end || &s.output > last);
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
        self.last_fc = None;
        self.held = None;
        let cut = self.speaker.clear();
        if cut.completion == PlayoutCompletion::DeviceFailed {
            return Err("Audio output device failed".into());
        }
        let played = cut.range.end_sample;
        for segment in self.segments.drain(..) {
            self.closed = Some(segment.output.clone());
            let state = if segment.end <= played && segment.sealed(&self.caps) {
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

enum Onset<'a> {
    Hold(&'a [i16]),
    Play(&'a [i16]),
}

fn onset(pcm: &[i16], continuation: bool) -> Onset<'_> {
    const WINDOW: usize = 240;
    const PREROLL: usize = 5 * WINDOW;
    let zeros = pcm.iter().take_while(|&&s| s == 0).count();
    let mut pad = zeros;
    if zeros >= WINDOW || continuation {
        if !continuation && pcm[zeros..].iter().all(|s| s.unsigned_abs() < 328) {
            return Onset::Hold(&pcm[pcm.len().saturating_sub(PREROLL)..]);
        }
        let mut previous = false;
        for (i, block) in pcm[zeros..].chunks_exact(WINDOW).enumerate() {
            let energy = block.iter().map(|&s| i64::from(s).pow(2)).sum::<i64>();
            let loud = energy as f64 > WINDOW as f64 * (32768.0_f64 * 0.01).powi(2);
            if loud && previous {
                pad += ((i - 1) * WINDOW).saturating_sub(PREROLL);
                break;
            }
            previous = loud;
        }
    }
    Onset::Play(&pcm[pad.min(pcm.len().saturating_sub(340 * 24))..])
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
            aligned_prefix: None,
        })
    };
    drop(rx);
    assert!(send_report(&tx, report(), Some(&stop)).is_err());
    stop.cancel();
    send_report(&tx, report(), Some(&stop)).unwrap();
    assert!(send_report(&tx, report(), None).is_err());
}

#[test]
fn fc_onset_preserves_soft_consonants_and_a_short_synthesis_margin() {
    let pcm = [vec![0; 4800], vec![8; 7200], vec![1000; 12000]].concat();
    let Onset::Play(tail) = onset(&pcm, false) else {
        panic!()
    };
    assert_eq!(tail, &pcm[10800..]);
    let short = [vec![0; 4800], vec![1024; 4800]].concat();
    let Onset::Play(tail) = onset(&short, false) else {
        panic!()
    };
    assert_eq!(tail, &short[1440..]);
    let weak = [vec![0; 2400], vec![80; 1200]].concat();
    let Onset::Hold(prefix) = onset(&weak, false) else {
        panic!()
    };
    assert_eq!(prefix, &[80; 1200]);
    let next = vec![800; 9600];
    let Onset::Play(tail) = onset(&next, true) else {
        panic!()
    };
    assert_eq!(tail, next);
}
