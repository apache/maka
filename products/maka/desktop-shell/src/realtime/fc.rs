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

use super::{Frame, Input, Media, SAMPLE_RATE, send};
use maka_model::duplex::FcTurnState;
use tokio::sync::mpsc::Sender;

const BLOCK: usize = SAMPLE_RATE / 100;
const UNIT_BYTES: usize = SAMPLE_RATE * 4;
const MIN_VOICE_RMS: f32 = 0.012;
// The serial FC backend needs room for a padded unit, endpoint, one
// further Listen decision and an immediate interruption.
const MAX_LEAD: u64 = 4;

#[derive(Default, PartialEq)]
enum Voice {
    #[default]
    Idle,
    Talking,
    Interrupting,
}

#[derive(Default)]
pub(super) struct Duplex {
    video: bool,
    unit: Vec<u8>,
    active: bool,
    noise: f32,
    hot: u8,
    quiet: u8,
    silent: u8,
    tail: u8,
    voice: Voice,
    next: u64,
    decided: u64,
    muted_before: u64,
    endpoint: Option<u64>,
    clock: u64,
    reply_possible_through: u64,
    answering: bool,
    pcm_through: u64,
}

impl Duplex {
    pub(super) fn new(video: bool) -> Self {
        Self {
            video,
            noise: 0.002,
            ..Self::default()
        }
    }

    pub(super) fn reset(&mut self) {
        self.unit.fill(0);
        self.active = false;
        self.hot = 0;
        self.voice = Voice::Idle;
        self.endpoint = None;
    }

    pub(super) fn reset_session(&mut self) {
        self.reset();
        self.next = 0;
        self.decided = 0;
        self.muted_before = 0;
        self.clock = 0;
        self.reply_possible_through = 0;
        self.answering = false;
        self.pcm_through = 0;
    }

    pub(super) fn decision(&mut self, unit: u64, state: FcTurnState) {
        if unit < self.decided {
            return;
        }
        self.decided = unit + 1;
        let state = if unit < self.muted_before {
            FcTurnState::Listening
        } else {
            state
        };
        self.answering = state == FcTurnState::Speaking;
        match state {
            FcTurnState::Speaking => {
                self.endpoint = None;
            }
            FcTurnState::TurnEnded => {
                self.endpoint = None;
                self.pcm_through = self.pcm_through.max(self.decided);
            }
            FcTurnState::Listening => {
                self.pcm_through = self.pcm_through.max(self.decided);
            }
        }
    }

    pub(super) fn muted(&self, unit: u64) -> bool {
        unit < self.muted_before || self.voice == Voice::Interrupting
    }

    pub(super) fn received(&mut self, unit: u64) {
        self.pcm_through = self.pcm_through.max(unit + 1);
    }

    fn can_advance(&self, units: u64) -> bool {
        !self.video && self.next + units <= self.clock + MAX_LEAD
    }

    fn emit(
        &mut self,
        audio: Vec<u8>,
        jpeg: Option<&[u8]>,
        input: &Sender<Input>,
    ) -> Result<(), String> {
        let force_listen = self.voice == Voice::Interrupting || self.next < self.muted_before;
        self.next += 1;
        if force_listen {
            self.muted_before = self.next;
        } else if self.active || self.answering || self.next > self.clock {
            self.reply_possible_through = self.next;
        }
        send(
            input,
            Input::Media(Media {
                audio,
                jpeg: jpeg.map(<[u8]>::to_vec),
                force_listen,
            }),
        )
    }

    pub(super) fn interrupt_talking(
        &mut self,
        input: &Sender<Input>,
        stop: impl FnOnce() -> Result<(), String>,
    ) -> Result<bool, String> {
        if self.voice != Voice::Talking {
            return Ok(false);
        }
        stop()?;
        self.voice = Voice::Interrupting;
        self.interrupt(input)?;
        Ok(true)
    }

    pub(super) fn interrupt(&mut self, input: &Sender<Input>) -> Result<(), String> {
        self.muted_before = self.next + 1;
        self.answering = false;
        self.endpoint = None;
        self.reply_possible_through = 0;
        self.pcm_through = self.next;
        if self.can_advance(1) {
            self.emit(vec![0; UNIT_BYTES], None, input)?;
        }
        Ok(())
    }

    fn detect(&mut self, block: &[i16], playing: bool) -> bool {
        let rms = (block.iter().map(|&x| f32::from(x).powi(2)).sum::<f32>() / BLOCK as f32).sqrt()
            / 32768.;
        if self.voice == Voice::Idle || rms < MIN_VOICE_RMS {
            self.noise = (self.noise + 0.035 * (rms.min(2. * self.noise) - self.noise)).max(0.001);
        }
        let quiet = (1.5 * self.noise).max(0.003);
        self.active |= rms > quiet;
        self.hot = if rms > (3. * self.noise).max(MIN_VOICE_RMS) {
            self.hot.saturating_add(1)
        } else {
            0
        };
        self.tail = if playing {
            15
        } else {
            self.tail.saturating_sub(1)
        };
        let barge_in_guarded =
            self.tail > 0 || self.answering || self.decided < self.reply_possible_through;
        if self.voice == Voice::Idle && self.hot >= if barge_in_guarded { 5 } else { 3 } {
            self.voice = Voice::Talking;
            self.endpoint = None;
            self.quiet = 0;
            self.silent = 0;
            return true;
        }
        if self.voice != Voice::Idle {
            self.quiet = if rms < quiet { self.quiet + 1 } else { 0 };
            self.silent = if rms < 0.00001 { self.silent + 1 } else { 0 };
        }
        false
    }

    #[cfg(test)]
    pub(super) fn push(
        &mut self,
        frame: &Frame,
        jpeg: Option<&[u8]>,
        queued_ms: u64,
        input: &Sender<Input>,
        stop: impl FnMut() -> Result<(), String>,
    ) -> Result<(), String> {
        self.push_with_observer(frame, jpeg, queued_ms, input, stop, |_, _, _| {})
    }

    pub(super) fn push_with_observer(
        &mut self,
        frame: &Frame,
        jpeg: Option<&[u8]>,
        mut queued_ms: u64,
        input: &Sender<Input>,
        mut stop: impl FnMut() -> Result<(), String>,
        mut on_block: impl FnMut(&[i16], bool, bool),
    ) -> Result<(), String> {
        for block in frame.chunks_exact(BLOCK) {
            let started = self.detect(block, queued_ms > 0);
            if (queued_ms > 0
                || self.answering
                || (started && self.decided < self.reply_possible_through))
                && self.interrupt_talking(input, &mut stop)?
            {
                queued_ms = 0;
            }
            if self.unit.is_empty() {
                self.unit.reserve_exact(UNIT_BYTES);
            }
            for &s in block {
                self.unit
                    .extend_from_slice(&(f32::from(s) / 32768.).to_le_bytes());
            }
            if self.unit.len() == UNIT_BYTES {
                self.clock += 1;
                if self.next < self.clock
                    || self.active
                    || self.endpoint.is_some_and(|id| id >= self.next)
                {
                    let jpeg = if self.video {
                        Some(jpeg.ok_or("Screen capture did not supply the first FC frame")?)
                    } else {
                        None
                    };
                    let unit = std::mem::take(&mut self.unit);
                    self.emit(unit, jpeg, input)?;
                } else {
                    self.unit.clear();
                }
                self.active = false;
            }
            let playback_active =
                queued_ms > 0 || self.tail > 0 || self.voice == Voice::Interrupting;
            if self.voice != Voice::Idle {
                let ended = self.quiet >= 28 || self.silent >= 7;
                if ended {
                    self.voice = Voice::Idle;
                }
                on_block(block, self.voice != Voice::Idle, playback_active);
                if !ended {
                    continue;
                }
                if !self.can_advance(1 + u64::from(self.active)) {
                    if !self.video {
                        self.endpoint = Some(self.next.max(self.muted_before));
                    }
                    continue;
                }
                if self.active {
                    let offset = self.unit.len();
                    let mut padded = std::mem::take(&mut self.unit);
                    padded.resize(UNIT_BYTES, 0);
                    self.emit(padded, None, input)?;
                    self.unit = Vec::with_capacity(UNIT_BYTES);
                    self.unit.resize(offset, 0);
                    self.active = false;
                }
                self.endpoint = Some(self.next);
                self.emit(vec![0; UNIT_BYTES], None, input)?;
            } else {
                on_block(block, false, playback_active);
                if self.can_advance(1) && self.decided == self.next && !self.active && self.hot == 0
                {
                    let waiting = self.decided.saturating_sub(self.pcm_through);
                    if self.endpoint.take().is_some_and(|id| id + 1 == self.next)
                        || (self.answering && queued_ms + waiting * 500 < 570)
                    {
                        self.emit(vec![0; UNIT_BYTES], None, input)?;
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc;

    fn feed(d: &mut Duplex, tx: &Sender<Input>, count: usize, sample: i16, queued: u64) -> usize {
        let mut stops = 0;
        for _ in 0..count {
            d.push(&[sample; 320], Some(&[1, 2]), queued, tx, || {
                stops += 1;
                Ok(())
            })
            .unwrap();
        }
        stops
    }

    fn take(rx: &mut mpsc::Receiver<Input>) -> Media {
        let Input::Media(m) = rx.try_recv().unwrap() else {
            panic!()
        };
        m
    }

    #[test]
    fn endpoint_listen_advances_once_and_repays_all_three_units() {
        let (tx, mut rx) = mpsc::channel(8);
        let mut d = Duplex::new(false);
        feed(&mut d, &tx, 8, 4096, 0);
        feed(&mut d, &tx, 14, 32, 0);
        let flush = take(&mut rx);
        assert_eq!(flush.audio[..2560 * 4], 0.125f32.to_le_bytes().repeat(2560));
        assert!(flush.audio[7040 * 4..].iter().all(|&b| b == 0));
        assert_eq!(take(&mut rx).audio, vec![0; 64000]);
        d.decision(0, FcTurnState::Listening);
        feed(&mut d, &tx, 13, 0, 0);
        assert!(rx.is_empty());
        d.decision(1, FcTurnState::Listening);
        feed(&mut d, &tx, 1, 0, 0);
        assert!(!take(&mut rx).force_listen);
        d.decision(2, FcTurnState::Listening);
        feed(&mut d, &tx, 163, 0, 0);
        assert!(rx.is_empty());
        feed(&mut d, &tx, 1, 0, 0);
        assert_eq!(take(&mut rx).audio, vec![0; 64000]);
    }

    #[test]
    fn resume_before_first_packet_cuts_and_preserves_each_sample_once() {
        let (tx, mut rx) = mpsc::channel(8);
        let mut d = Duplex::new(false);
        feed(&mut d, &tx, 8, 4096, 0);
        feed(&mut d, &tx, 4, 0, 0);
        assert_eq!(feed(&mut d, &tx, 38, 8192, 0), 1);
        let units: Vec<_> = (0..4).map(|_| take(&mut rx)).collect();
        assert_eq!(
            units.iter().map(|m| m.force_listen).collect::<Vec<_>>(),
            [false, false, true, true]
        );
        assert!(units[2].audio.iter().all(|&x| x == 0));
        let speech: Vec<_> = units
            .iter()
            .flat_map(|u| u.audio.chunks_exact(4))
            .map(|s| f32::from_le_bytes(s.try_into().unwrap()))
            .filter(|&x| x != 0.)
            .collect();
        assert_eq!(speech, [vec![0.125; 2560], vec![0.25; 12160]].concat());
        feed(&mut d, &tx, 4, 0, 0);
        assert!(d.muted(1) && d.muted(3));
        assert!(!d.muted(4));
        assert!(!take(&mut rx).force_listen);
    }

    #[test]
    fn lead_spends_only_quiet_clock_units_and_waits_for_synthesis() {
        let (tx, mut rx) = mpsc::channel(8);
        let mut d = Duplex::new(false);
        feed(&mut d, &tx, 50, 0, 0);
        take(&mut rx);
        d.decision(0, FcTurnState::Speaking);
        feed(&mut d, &tx, 1, 0, 80);
        assert!(rx.is_empty());
        feed(&mut d, &tx, 1, 0, 60);
        assert_eq!(take(&mut rx).audio, vec![0; 64000]);
        d.decision(1, FcTurnState::Speaking);
        feed(&mut d, &tx, 48, 0, 0);
        assert!(rx.is_empty());
        d.received(1);
        feed(&mut d, &tx, 1, 0, 600);
        assert!(rx.is_empty());
        feed(&mut d, &tx, 1, 0, 500);
        assert_eq!(take(&mut rx).audio, vec![0; 64000]);
        feed(&mut d, &tx, 47, 0, 0);
        feed(&mut d, &tx, 1, 256, 0);
        assert_eq!(
            take(&mut rx).audio[62720..],
            (1.0f32 / 128.).to_le_bytes().repeat(320)
        );
    }

    #[test]
    fn adaptive_floor_and_speaker_tail_reject_noise_and_short_transients() {
        let (tx, _rx) = mpsc::channel(8);
        let mut d = Duplex::new(false);
        feed(&mut d, &tx, 49, 300, 0);
        assert_eq!(feed(&mut d, &tx, 5, 500, 500), 0);
        assert_eq!(feed(&mut d, &tx, 2, 0, 500), 0);
        assert_eq!(feed(&mut d, &tx, 2, 3000, 0), 0);
        assert_eq!(feed(&mut d, &tx, 1, 3000, 0), 1);
    }

    #[test]
    fn video_latches_short_interrupt_until_the_next_real_picture() {
        let (tx, mut rx) = mpsc::channel(8);
        let mut d = Duplex::new(true);
        feed(&mut d, &tx, 50, 0, 0);
        take(&mut rx);
        d.decision(0, FcTurnState::Speaking);
        feed(&mut d, &tx, 5, 0, 0);
        assert_eq!(feed(&mut d, &tx, 5, 4096, 0), 1);
        feed(&mut d, &tx, 39, 0, 0);
        assert!(rx.is_empty());
        d.push(&[0; 320], Some(&[3, 4]), 0, &tx, || panic!())
            .unwrap();
        let m = take(&mut rx);
        assert_eq!(m.jpeg, Some(vec![3, 4]));
        assert!(m.force_listen);
        assert_eq!(
            m.audio,
            [
                vec![0; 6400],
                0.125f32.to_le_bytes().repeat(1600),
                vec![0; 51200]
            ]
            .concat()
        );
        assert!(d.muted(0) && d.muted(1));
        feed(&mut d, &tx, 50, 0, 0);
        assert!(!take(&mut rx).force_listen);
        assert!(rx.is_empty());
    }

    #[test]
    fn raised_floor_after_overlap_releases_listen_without_cutting_continuous_speech() {
        for video in [false, true] {
            let (tx, mut rx) = mpsc::channel(8);
            let mut d = Duplex::new(video);
            feed(&mut d, &tx, 50, 32, 0);
            take(&mut rx);
            d.decision(0, FcTurnState::Speaking);
            assert_eq!(feed(&mut d, &tx, 10, 4096, 500), 1);
            feed(&mut d, &tx, 90, 1024, 0);
            let mut unit = 1;
            while !rx.is_empty() {
                assert!(take(&mut rx).force_listen);
                unit += 1;
            }
            feed(&mut d, &tx, 100, 160, 0);
            let m = take(&mut rx);
            assert!(!m.force_listen && !d.muted(unit));
        }
    }

    #[test]
    fn idle_heartbeat_in_flight_is_not_an_answer() {
        for video in [false, true] {
            let (tx, mut rx) = mpsc::channel(4);
            let mut d = Duplex::new(video);
            feed(&mut d, &tx, 50, 32, 0);
            take(&mut rx);
            assert_eq!(feed(&mut d, &tx, 15, 4096, 0), 0);
            assert!(rx.is_empty());
            d.decision(0, FcTurnState::Listening);
            feed(&mut d, &tx, 35, 4096, 0);
            let m = take(&mut rx);
            assert!(!m.force_listen);
            assert_eq!(m.audio, 0.125f32.to_le_bytes().repeat(16000));
        }
    }

    #[test]
    fn short_phrases_keep_the_input_clock_bounded_without_losing_speech() {
        for immediate in [false, true] {
            let (tx, mut rx) = mpsc::channel(8);
            let mut d = Duplex::new(false);
            let mut sent = 0;
            let mut speech = Vec::new();
            for phrase in 1..=20 {
                feed(&mut d, &tx, 10, 4096 + phrase, 0);
                feed(&mut d, &tx, 15, 32, 0);
                while !rx.is_empty() {
                    let m = take(&mut rx);
                    if immediate {
                        d.decision(sent, FcTurnState::Listening);
                    }
                    sent += 1;
                    speech.extend(
                        m.audio
                            .chunks_exact(4)
                            .map(|b| (f32::from_le_bytes(b.try_into().unwrap()) * 32768.) as i16)
                            .filter(|&s| s > 32),
                    );
                }
                assert!(
                    sent <= phrase as u64 / 2 + 4,
                    "sent {sent} units after {phrase} phrases"
                );
            }
            let expected: Vec<_> = (1..=20)
                .flat_map(|i| std::iter::repeat_n(4096 + i, 3200))
                .collect();
            assert_eq!(speech, expected);
        }
    }

    #[test]
    fn saturated_short_phrases_release_the_reply_on_the_first_free_tick() {
        let (tx, mut rx) = mpsc::channel(8);
        let mut d = Duplex::new(false);
        for phrase in 1..=6 {
            feed(&mut d, &tx, 10, 4096 + phrase, 0);
            feed(&mut d, &tx, 15, 32, 0);
            assert!(rx.len() <= phrase as usize / 2 + 4);
        }
        assert_eq!(rx.len(), 7);
        let units: Vec<_> = (0..7).map(|_| take(&mut rx)).collect();
        assert!(units[6].force_listen);
        let speech = units
            .iter()
            .flat_map(|m| m.audio.chunks_exact(4))
            .map(|s| (f32::from_le_bytes(s.try_into().unwrap()) * 32768.) as i16)
            .filter(|&s| s > 32);
        assert!(speech.eq((1..=6).flat_map(|i| std::iter::repeat_n(4096 + i, 3200))));

        feed(&mut d, &tx, 49, 0, 0);
        assert!(rx.is_empty());
        feed(&mut d, &tx, 1, 0, 0);
        assert_eq!(rx.len(), 1);
        let release = take(&mut rx);
        assert!(!release.force_listen);
        assert_eq!(release.audio, vec![0; 64000]);
    }

    #[test]
    fn unsolicited_pcm_while_talking_is_cut_before_the_next_mic_frame() {
        let (tx, mut rx) = mpsc::channel(4);
        let mut d = Duplex::new(false);
        feed(&mut d, &tx, 55, 4096, 0);
        assert!(!take(&mut rx).force_listen);
        assert!(
            d.interrupt_talking(&tx, || {
                assert!(rx.is_empty());
                Ok(())
            })
            .unwrap()
        );
        assert!(take(&mut rx).force_listen);
        assert!(d.muted(0) && d.muted(1));
        assert_eq!(feed(&mut d, &tx, 1, 4096, 0), 0);
        assert!(rx.is_empty());
    }

    #[test]
    fn an_answer_during_continuous_speech_cuts_once() {
        for video in [false, true] {
            let (tx, mut rx) = mpsc::channel(4);
            let mut d = Duplex::new(video);
            feed(&mut d, &tx, 50, 4096, 0);
            assert!(!take(&mut rx).force_listen);
            d.decision(0, FcTurnState::Speaking);
            assert_eq!(feed(&mut d, &tx, 50, 4096, 0), 1);
            if !video {
                let force = take(&mut rx);
                assert!(force.force_listen && force.audio.iter().all(|&b| b == 0));
            }
            let m = take(&mut rx);
            assert!(m.force_listen);
            assert_eq!(m.audio, 0.125f32.to_le_bytes().repeat(16000));
            assert!(rx.is_empty());
        }
    }

    #[test]
    fn turn_eos_clears_answering_without_breaking_active_tail_barge_in() {
        let (tx, mut rx) = mpsc::channel(8);
        let mut d = Duplex::new(false);
        feed(&mut d, &tx, 50, 0, 0);
        take(&mut rx);
        d.decision(0, FcTurnState::Speaking);
        d.received(0);
        feed(&mut d, &tx, 50, 0, 0);
        take(&mut rx);
        d.decision(1, FcTurnState::TurnEnded);
        d.received(1);
        feed(&mut d, &tx, 10, 0, 0);
        assert_eq!(feed(&mut d, &tx, 2, 4096, 0), 0);
        assert_eq!(feed(&mut d, &tx, 40, 4096, 0), 0);
        while let Ok(Input::Media(m)) = rx.try_recv() {
            assert!(!m.force_listen);
        }

        let (tx2, mut rx2) = mpsc::channel(8);
        let mut d2 = Duplex::new(false);
        feed(&mut d2, &tx2, 50, 0, 0);
        take(&mut rx2);
        d2.decision(0, FcTurnState::TurnEnded);
        d2.received(0);
        assert_eq!(feed(&mut d2, &tx2, 2, 4096, 400), 0);
        assert_eq!(feed(&mut d2, &tx2, 1, 4096, 400), 1);
        assert!(take(&mut rx2).force_listen);
    }

    #[test]
    fn mid_turn_underrun_keeps_50ms_guard_against_30ms_transients() {
        let (tx, mut rx) = mpsc::channel(8);
        let mut d = Duplex::new(false);
        feed(&mut d, &tx, 50, 0, 0);
        take(&mut rx);
        d.decision(0, FcTurnState::Speaking);
        feed(&mut d, &tx, 10, 0, 600);
        feed(&mut d, &tx, 10, 0, 0);
        while rx.try_recv().is_ok() {}
        assert_eq!(feed(&mut d, &tx, 2, 4096, 0), 0);
        assert_eq!(feed(&mut d, &tx, 2, 0, 0), 0);
        assert_eq!(feed(&mut d, &tx, 3, 4096, 0), 1);
        assert!(take(&mut rx).force_listen);
    }

    #[test]
    fn turn_eos_before_late_pcm_clears_endpoint_without_advancing_extra_silence_unit() {
        let (tx, mut rx) = mpsc::channel(8);
        let mut d = Duplex::new(false);
        feed(&mut d, &tx, 8, 4096, 0);
        feed(&mut d, &tx, 14, 32, 0);
        take(&mut rx);
        take(&mut rx);
        d.decision(0, FcTurnState::Listening);
        // Server emits SpokenEnd(turn_eos) before async TTS PCM arrives; a quiet mic frame in
        // between must not advance an extra u2 silence unit or open a false-barge-in window.
        d.decision(1, FcTurnState::TurnEnded);
        assert_eq!(feed(&mut d, &tx, 1, 0, 0), 0);
        assert!(
            rx.is_empty(),
            "turn_eos before late PCM must not emit an extra lead silence unit"
        );
        d.received(1);
        assert_eq!(feed(&mut d, &tx, 10, 0, 0), 0);
        assert!(rx.is_empty());
        assert_eq!(feed(&mut d, &tx, 3, 4096, 0), 0);
    }
}
