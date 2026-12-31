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

mod fc;
mod playback;
mod screen;

use maka_audio_duplex::{FRAME_SAMPLES, Frame, SAMPLE_RATE, Subscription};
use maka_computer_use::desktop::PhysicalStopMonitor;
use maka_model::duplex::{
    ActivityHint, Context, Event, Input, Media, Output, Playback, Playout, RealtimeCapabilities,
    Vision,
};
use maka_workbench::bindings::{CascadeMicFrame, DeviceSession, UserSpeech, cascade};
use playback::PlaybackQueue;
use screen::Screen;
use std::{
    collections::VecDeque,
    sync::{Arc, atomic::Ordering},
};
use tokio::sync::Notify;
use tokio::{runtime::Handle, sync::mpsc, task};

pub(crate) async fn run(mut config: DeviceSession) -> Result<(), String> {
    config.stop = config.stop.child_token();
    let _cancel = config.stop.clone().drop_guard();
    task::spawn_blocking(move || Handle::current().block_on(devices(config)))
        .await
        .map_err(|e| e.to_string())?
}

fn cleanup(result: Result<(), String>, release: Result<(), String>) -> Result<(), String> {
    match (result, release) {
        (Err(error), Err(other)) => Err(format!("{error}. Device cleanup failed: {other}")),
        (result, Ok(())) | (Ok(()), result) => result,
    }
}

async fn devices(mut config: DeviceSession) -> Result<(), String> {
    if config.stop.is_cancelled() {
        return Ok(());
    }
    let escape = Arc::new(Notify::new());
    let mut monitor = None;
    let mut screen = None;
    let result = async {
        let mut playback = if config.test {
            None
        } else {
            match PhysicalStopMonitor::escapes(escape.clone()) {
                Ok(listener) => monitor = Some(listener),
                Err(error) => eprintln!("Esc unavailable during voice call: {error:#}"),
            }
            if config.screen && config.caps.vision != Vision::None {
                screen = Some(Screen::start()?);
            } else if config.caps.vision == Vision::RequiredJpegPerUnit {
                return Err("This model requires screen sharing".into());
            }
            // WASAPI selects the communications microphone and AEC reference with an active output.
            Some(PlaybackQueue::start(config.caps)?)
        };
        if config.stop.is_cancelled() {
            return Ok(());
        }
        let (tx, mut frames) = mpsc::channel(50);
        let closed = config.stop.clone();
        let mic = Subscription::start(
            None,
            move |at, frame| {
                tx.try_send((at, *frame))
                    .map_err(|e| format!("Microphone delivery failed: {e}"))
            },
            move |_| closed.cancel(),
        )?;
        let mut audio = Capture::default();
        let mut fc = config.caps.unit_samples.map(|_| {
            fc::Duplex::new(config.caps.vision == Vision::RequiredJpegPerUnit)
        });
        let mut sidecar = config.user_speech.take().map(SidecarCapture::new);
        let mut cascade = config.cascade.take();
        let mut cascade_barge_in_open = cascade.is_some();
        let mut cascade_tracker = CascadePlayoutTracker::default();
        let mut deferred_event: Option<Event> = None;
        let mut played_sample_remainder: u64 = 0;
        let mut unmute = None;
        let result = async {
            loop {
                if let Some(event) = deferred_event.take() {
                    let stale = cascade.as_ref().is_some_and(|c| {
                        let floor = c.suppressed_through_turn.load(Ordering::Acquire);
                        if cascade_event_is_stale(&event, floor) {
                            c.backpressure
                                .release(cascade_event_audio_ms(&event, config.caps.output_hz));
                            true
                        } else {
                            false
                        }
                    });
                    if stale {
                        cascade_tracker.emit_unplayed_if_never_submitted(&event, &config.input)?;
                    } else {
                        if cascade.is_some() {
                            cascade_tracker.record_submitted(&event);
                        }
                        audio.on_event(&event, config.caps);
                        let output = playback.as_mut().unwrap();
                        output.event(event, &config.input, audio.speaking(), fc.as_mut())?;
                    }
                    continue;
                }
                tokio::select! {
                    biased;
                    _ = config.stop.cancelled() => return Ok(()),
                    _ = escape.notified(), if monitor.is_some() => {
                        // Invalidate the active Cascade turn synchronously on the device thread
                        // before interrupting playback so stale PCM cannot re-enter in between.
                        let cascade_esc_floor = cascade.as_ref().map(|c| {
                            let active = c.highest_seen_turn.load(Ordering::Acquire);
                            let floor = c
                                .suppressed_through_turn
                                .fetch_max(active, Ordering::AcqRel)
                                .max(active);
                            c.backpressure.reset();
                            played_sample_remainder = 0;
                            floor
                        });
                        config.interrupt.send_modify(|seq| *seq += 1);
                        playback.as_mut().unwrap().interrupt(&config.input)?;
                        config.meter.send_replace((audio.level, false));
                        if let Some(floor) = cascade_esc_floor {
                            deferred_event = drain_stale_cascade_events(
                                &mut config.events,
                                floor,
                                &mut cascade_tracker,
                                &config.input,
                            )?;
                        }
                        if let Some(fc) = &mut fc {
                            fc.interrupt(&config.input)?;
                        } else if cascade.is_none() {
                            audio.force_listen = true;
                        }
                    }
                    barge_in = async {
                        match cascade.as_mut() {
                            Some(c) => c.barge_in.recv().await,
                            None => std::future::pending().await,
                        }
                    }, if cascade_barge_in_open && playback.is_some() => {
                        match barge_in {
                            Some(barge_floor) => {
                                let c = cascade.as_ref().unwrap();
                                let floor = c
                                    .suppressed_through_turn
                                    .load(Ordering::Acquire)
                                    .max(barge_floor);
                                playback.as_mut().unwrap().interrupt(&config.input)?;
                                c.backpressure.reset();
                                played_sample_remainder = 0;
                                deferred_event = drain_stale_cascade_events(
                                    &mut config.events,
                                    floor,
                                    &mut cascade_tracker,
                                    &config.input,
                                )?;
                                config.meter.send_replace((audio.level, false));
                            }
                            None => {
                                cascade_barge_in_open = false;
                            }
                        }
                    }
                    event = config.events.recv(), if !config.test => {
                        let event = event.ok_or("Realtime device event channel closed")?;
                        if let Some(c) = &cascade {
                            let floor = c.suppressed_through_turn.load(Ordering::Acquire);
                            if cascade_event_is_stale(&event, floor) {
                                c.backpressure
                                    .release(cascade_event_audio_ms(&event, config.caps.output_hz));
                                cascade_tracker
                                    .emit_unplayed_if_never_submitted(&event, &config.input)?;
                                continue;
                            }
                            if matches!(event, Event::StopAudio) {
                                c.backpressure.reset();
                                played_sample_remainder = 0;
                            }
                            cascade_tracker.record_submitted(&event);
                        }
                        audio.on_event(&event, config.caps);
                        let output = playback.as_mut().unwrap();
                        output.event(event, &config.input, audio.speaking(), fc.as_mut())?;
                    }
                    frame = frames.recv() => {
                        let Some((at, mut frame)) = frame else {
                            return Ok(());
                        };
                        let was_speaking = audio.speaking();
                        let muted = {
                            let state = config.muted.borrow_and_update();
                            if state.has_changed() {
                                unmute = Some(mic.position());
                                if let Some(sidecar) = &mut sidecar {
                                    sidecar.flush_on_mute();
                                }
                                audio.reset();
                                if let Some(fc) = &mut fc { fc.reset(); }
                            }
                            *state || unmute.is_some_and(|start| at < start)
                        };
                        if muted {
                            frame.fill(0);
                        }
                        audio.measure(&frame, fc.is_none() && cascade.is_none());
                        let Some(output) = &mut playback else {
                            config.meter.send_replace((audio.level, false));
                            continue;
                        };
                        if fc.is_none() && cascade.is_none() && !was_speaking && audio.speaking() {
                            audio.force_listen |= output.interrupt(&config.input)?;
                        }
                        let played_before = output.played_samples();
                        let playing = output.advance(&config.input)?;
                        if let Some(c) = &cascade {
                            let delta_samples = output.played_samples().saturating_sub(played_before);
                            if delta_samples > 0 {
                                let total = played_sample_remainder.saturating_add(delta_samples);
                                let hz = u64::from(config.caps.output_hz.max(1));
                                let delta_ms = total * 1000 / hz;
                                played_sample_remainder = total - (delta_ms * hz / 1000);
                                c.backpressure.release(delta_ms);
                            }
                        }
                        config.meter.send_replace((audio.level, playing));
                        if let Some(video) = &mut screen {
                            video.update()?;
                        }
                        if let Some(cascade) = &cascade {
                            let _ = cascade.mic_frames.try_send(CascadeMicFrame {
                                offset_ms: audio.through_ms,
                                samples: frame,
                                muted,
                                playing,
                            });
                        } else if let Some(fc) = &mut fc {
                            let jpeg = screen.as_ref().and_then(|s| s.jpeg.as_deref());
                            fc.push_with_observer(
                                &frame,
                                jpeg,
                                output.queued_ms(),
                                &config.input,
                                || output.interrupt(&config.input).map(|_| ()),
                                |block, speaking, playback_active| {
                                    if let Some(sidecar) = &mut sidecar {
                                        sidecar.push(block, speaking, playback_active);
                                    }
                                },
                            )?;
                        } else {
                            audio.push(&frame, config.caps, screen.as_mut(), was_speaking, &config.input)?;
                            if let Some(sidecar) = &mut sidecar {
                                sidecar.push(&frame, audio.speaking(), playing);
                            }
                        }
                    }
                }
            }
        }.await;
        let mut result = result;
        if let Some(mut output) = playback.take() {
            result = cleanup(result, output.stop(&config.input, Some(&config.stop)));
        }
        config.meter.send_replace((0.0, false));
        cleanup(result, mic.stop())
    }.await;
    let mut result = result;
    if let Some(monitor) = monitor {
        result = cleanup(
            result,
            monitor.close().map(|_| ()).map_err(|e| format!("{e:#}")),
        );
    }
    if let Some(screen) = screen {
        result = cleanup(result, screen.stop().await);
    }
    result
}

fn send(input: &mpsc::Sender<Input>, value: Input) -> Result<(), String> {
    input
        .try_send(value)
        .map_err(|e| format!("Realtime device input failed: {e}"))
}

fn cascade_event_is_stale(event: &Event, suppressed_through_turn: u64) -> bool {
    let output = match event {
        Event::BakaAudio { output, .. }
        | Event::ActivityHint(ActivityHint::AwaitPlayout { output, .. }) => output,
        _ => return false,
    };
    cascade::parse_stream_turn(output).is_some_and(|turn| turn <= suppressed_through_turn)
}

fn cascade_event_audio_ms(event: &Event, output_hz: u32) -> u64 {
    let Event::BakaAudio { bytes, .. } = event else {
        return 0;
    };
    let samples = (bytes.len() / 2) as u64;
    (samples * 1000).div_ceil(u64::from(output_hz.max(1)))
}

#[derive(Default)]
struct CascadePlayoutTracker {
    submitted: VecDeque<Output>,
    unplayed_emitted: VecDeque<Output>,
}

impl CascadePlayoutTracker {
    const CAPACITY: usize = 64;

    fn record_submitted(&mut self, event: &Event) {
        let Event::BakaAudio { output, .. } = event else {
            return;
        };
        if !self.submitted.contains(output) {
            if self.submitted.len() >= Self::CAPACITY {
                self.submitted.pop_front();
            }
            self.submitted.push_back(output.clone());
        }
    }

    fn emit_unplayed_if_never_submitted(
        &mut self,
        event: &Event,
        input: &mpsc::Sender<Input>,
    ) -> Result<(), String> {
        let (output, transcript_id) = match event {
            Event::BakaAudio { output, .. } => (output, None),
            Event::ActivityHint(ActivityHint::AwaitPlayout { id, output }) => {
                (output, Some(id.clone()))
            }
            _ => return Ok(()),
        };
        if self.submitted.contains(output) || self.unplayed_emitted.contains(output) {
            return Ok(());
        }
        if self.unplayed_emitted.len() >= Self::CAPACITY {
            self.unplayed_emitted.pop_front();
        }
        self.unplayed_emitted.push_back(output.clone());
        send(
            input,
            Input::Playout(Playout {
                output: output.clone(),
                transcript_id,
                from_ms: 0,
                through_ms: 0,
                state: Playback::Interrupted,
                aligned_prefix: Some(String::new()),
            }),
        )
    }
}

fn drain_stale_cascade_events(
    events: &mut mpsc::Receiver<Event>,
    suppressed_through_turn: u64,
    tracker: &mut CascadePlayoutTracker,
    input: &mpsc::Sender<Input>,
) -> Result<Option<Event>, String> {
    while let Ok(ev) = events.try_recv() {
        if !cascade_event_is_stale(&ev, suppressed_through_turn) {
            return Ok(Some(ev));
        }
        tracker.emit_unplayed_if_never_submitted(&ev, input)?;
    }
    Ok(None)
}

#[derive(Default)]
struct Capture {
    through_ms: u64,
    level: f32,
    attack: u8,
    hold: u8,
    force_listen: bool,
}

impl Capture {
    fn reset(&mut self) {
        self.attack = 0;
        self.hold = 0;
        self.level = 0.0;
    }

    fn on_event(&mut self, event: &Event, caps: RealtimeCapabilities) {
        if caps.session_relative_clock && matches!(event, Event::ActivityHint(ActivityHint::Ready))
        {
            self.reset();
            self.through_ms = 0;
        }
    }

    fn measure(&mut self, frame: &Frame, detect: bool) {
        self.through_ms += (FRAME_SAMPLES * 1000 / SAMPLE_RATE) as u64;
        let energy = frame.iter().map(|&x| f32::from(x).powi(2)).sum::<f32>();
        let rms = (energy / FRAME_SAMPLES as f32).sqrt() / 32768.0;
        let peak = ((rms.log10() * 20.0 + 78.0) / 66.0).clamp(0.0, 1.0);
        self.level += (peak - self.level) * if peak > self.level { 0.55 } else { 0.14 };
        if !detect {
            return;
        }
        if rms >= 0.018 {
            self.attack = self.attack.saturating_add(1);
        } else {
            self.attack = 0;
        }
        self.hold = if self.attack >= 2 {
            8
        } else {
            self.hold.saturating_sub(1)
        };
    }

    fn speaking(&self) -> bool {
        self.hold > 0
    }

    fn push(
        &mut self,
        frame: &Frame,
        caps: RealtimeCapabilities,
        screen: Option<&mut Screen>,
        was_speaking: bool,
        input: &mpsc::Sender<Input>,
    ) -> Result<(), String> {
        send(input, Input::Media(self.encode(frame, caps, screen)))?;
        if caps.user_endpoint && was_speaking && !self.speaking() {
            send(
                input,
                Input::Context(Context::UserEndpoint {
                    through_ms: self.through_ms,
                }),
            )?;
        }
        Ok(())
    }

    fn encode(
        &mut self,
        frame: &Frame,
        caps: RealtimeCapabilities,
        screen: Option<&mut Screen>,
    ) -> Media {
        let rate = caps.input_hz as usize;
        let mut audio = Vec::with_capacity(rate / 50 * 2);
        for i in 0..rate / 50 {
            let position = i * SAMPLE_RATE;
            let index = position / rate;
            let a = i32::from(frame[index]);
            let b = i32::from(frame[(index + 1).min(FRAME_SAMPLES - 1)]);
            let value = (a + (b - a) * (position % rate) as i32 / rate as i32) as i16;
            audio.extend_from_slice(&value.to_le_bytes());
        }
        Media {
            audio,
            jpeg: screen.and_then(|s| s.jpeg.take()),
            force_listen: std::mem::take(&mut self.force_listen),
        }
    }
}

const SIDECAR_PRE_ROLL_SAMPLES: usize = SAMPLE_RATE / 5;
const SIDECAR_MAX_UTTERANCE_SAMPLES: usize = SAMPLE_RATE * 30;

struct SidecarCapture {
    tx: mpsc::Sender<UserSpeech>,
    pre_roll: VecDeque<i16>,
    utterance: Vec<i16>,
    active_turn: Option<u64>,
    next_turn_id: u64,
}

impl SidecarCapture {
    fn new(tx: mpsc::Sender<UserSpeech>) -> Self {
        Self {
            tx,
            pre_roll: VecDeque::with_capacity(SIDECAR_PRE_ROLL_SAMPLES),
            utterance: Vec::new(),
            active_turn: None,
            next_turn_id: 1,
        }
    }

    fn push(&mut self, samples: &[i16], speaking: bool, playback_active: bool) {
        if speaking {
            if self.active_turn.is_none() {
                let turn_id = self.next_turn_id;
                self.next_turn_id = self.next_turn_id.saturating_add(1);
                self.active_turn = Some(turn_id);
                self.utterance.clear();
                if playback_active {
                    // Never splice speaker playback echo pre-roll into an interrupting turn.
                    self.pre_roll.clear();
                    self.utterance.reserve(samples.len());
                } else {
                    self.utterance.reserve(self.pre_roll.len() + samples.len());
                    self.utterance.extend(self.pre_roll.iter().copied());
                    self.pre_roll.clear();
                }
                let _ = self.tx.try_send(UserSpeech::Started { turn_id });
            }
            let remaining = SIDECAR_MAX_UTTERANCE_SAMPLES.saturating_sub(self.utterance.len());
            if remaining > 0 {
                let take = remaining.min(samples.len());
                self.utterance.extend_from_slice(&samples[..take]);
            }
        } else {
            if self.active_turn.is_some() {
                self.finish_turn();
            }
            if playback_active {
                self.pre_roll.clear();
            } else {
                self.push_pre_roll(samples);
            }
        }
    }

    fn flush_on_mute(&mut self) {
        if self.active_turn.is_some() {
            self.finish_turn();
        }
        self.pre_roll.clear();
    }

    fn finish_turn(&mut self) {
        let Some(turn_id) = self.active_turn.take() else {
            return;
        };
        let samples = std::mem::take(&mut self.utterance);
        let wav = if samples.is_empty() {
            Vec::new()
        } else {
            encode_wav_16khz_mono(&samples)
        };
        let _ = self.tx.try_send(UserSpeech::Audio { turn_id, wav });
    }

    fn push_pre_roll(&mut self, samples: &[i16]) {
        for &s in samples {
            if self.pre_roll.len() == SIDECAR_PRE_ROLL_SAMPLES {
                self.pre_roll.pop_front();
            }
            self.pre_roll.push_back(s);
        }
    }
}

fn encode_wav_16khz_mono(samples: &[i16]) -> Vec<u8> {
    let data_bytes = (samples.len() * 2) as u32;
    let riff_size = data_bytes.saturating_add(36);
    let rate = SAMPLE_RATE as u32;
    let mut wav = Vec::with_capacity(44 + samples.len() * 2);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_size.to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    wav.extend_from_slice(&rate.to_le_bytes());
    wav.extend_from_slice(&(rate * 2).to_le_bytes());
    wav.extend_from_slice(b"\x02\0\x10\0data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());
    for &sample in samples {
        wav.extend_from_slice(&sample.to_le_bytes());
    }
    wav
}

#[cfg(test)]
mod tests {
    #[test]
    fn cascade_barge_in_drains_buffered_stale_pcm_and_preserves_newer_turn() {
        let (tx, mut rx) = mpsc::channel(8);
        let (input_tx, mut input_rx) = mpsc::channel(8);
        let mut tracker = CascadePlayoutTracker::default();
        // Mark 1:0 as already submitted to PlaybackQueue (so PlaybackQueue::interrupt owns its
        // receipt), while 1:1 has never reached PlaybackQueue yet.
        tracker.record_submitted(&Event::BakaAudio {
            bytes: vec![0, 0],
            output: Output::Stream("1:0".into()),
        });
        // Simulate trailing stale chunks of 1:0 and unsubmitted 1:1 queued in config.events before
        // barge-in, followed by a newer Turn 2 clause 2:0.
        tx.try_send(Event::BakaAudio {
            bytes: vec![1, 2, 3, 4],
            output: Output::Stream("1:0".into()),
        })
        .unwrap();
        tx.try_send(Event::BakaAudio {
            bytes: vec![5, 6, 7, 8],
            output: Output::Stream("1:1".into()),
        })
        .unwrap();
        tx.try_send(Event::ActivityHint(ActivityHint::AwaitPlayout {
            id: "b:1:1".into(),
            output: Output::Stream("1:1".into()),
        }))
        .unwrap();
        tx.try_send(Event::BakaAudio {
            bytes: vec![9, 10, 11, 12],
            output: Output::Stream("2:0".into()),
        })
        .unwrap();

        let kept = drain_stale_cascade_events(&mut rx, 1, &mut tracker, &input_tx).unwrap();
        assert!(matches!(
            kept,
            Some(Event::BakaAudio {
                output: Output::Stream(ref tag),
                ..
            }) if tag == "2:0"
        ));
        // Only never-submitted 1:1 gets a single deterministic 0 ms unplayed Interrupted receipt;
        // already-submitted 1:0 gets no duplicate, and 1:1's AwaitPlayout does not double-emit.
        let receipt = input_rx
            .try_recv()
            .expect("expected unplayed receipt for 1:1");
        assert!(matches!(
            receipt,
            Input::Playout(Playout {
                output: Output::Stream(ref tag),
                from_ms: 0,
                through_ms: 0,
                state: Playback::Interrupted,
                aligned_prefix: Some(ref prefix),
                ..
            }) if tag == "1:1" && prefix.is_empty()
        ));
        assert!(
            input_rx.try_recv().is_err(),
            "must not emit duplicate unplayed receipt for 1:0 or 1:1"
        );
        assert!(cascade_event_is_stale(
            &Event::BakaAudio {
                bytes: vec![1, 2],
                output: Output::Stream("1:2".into()),
            },
            1
        ));
        assert!(!cascade_event_is_stale(
            &Event::BakaAudio {
                bytes: vec![1, 2],
                output: Output::Stream("2:0".into()),
            },
            1
        ));
    }

    use super::*;
    use maka_model::duplex::{RealtimeModelAdapter, openai_live::OpenAiLive};

    #[test]
    fn muting_mid_unit_keeps_the_clock_and_withholds_unsubmitted_speech() {
        let mut capture = fc::Duplex::new(false);
        let (tx, mut rx) = mpsc::channel(2);
        for _ in 0..23 {
            capture
                .push(&[8000; FRAME_SAMPLES], None, 0, &tx, || panic!())
                .unwrap();
        }
        capture.reset();
        for _ in 23..49 {
            capture
                .push(&[0; FRAME_SAMPLES], None, 0, &tx, || panic!())
                .unwrap();
        }
        assert!(rx.is_empty());
        capture
            .push(&[0; FRAME_SAMPLES], None, 0, &tx, || panic!())
            .unwrap();
        let Ok(Input::Media(media)) = rx.try_recv() else {
            panic!()
        };
        assert_eq!(media.audio, vec![0; 64_000]);
        assert!(media.jpeg.is_none());
    }

    #[test]
    fn openai_vad_seals_each_turn_on_the_continuous_input_clock() {
        use maka_model::duplex::{CallSpeaker, Event, Setup, TranscriptEvent};
        use serde_json::json;
        let mut adapter = OpenAiLive::default();
        adapter
            .open(Setup {
                interrupt: Default::default(),
                model: "live".into(),
                system: String::new(),
                tools: vec![],
                bootstrap: Default::default(),
            })
            .unwrap();
        adapter.receive(json!({"type":"session.started"})).unwrap();
        let (tx, mut rx) = mpsc::channel(2);
        let mut capture = Capture::default();
        let mut samples = 0;
        let mut turns = Vec::new();
        for (index, text) in ["first", "second"].into_iter().enumerate() {
            let offset = index * 400;
            for step in 0..20 {
                let frame = [if (2..8).contains(&step) { 5000 } else { 0 }; FRAME_SAMPLES];
                let before = capture.speaking();
                if index == 1 && step == 9 {
                    capture.reset();
                }
                capture.measure(&frame, true);
                capture
                    .push(&frame, adapter.capabilities(), None, before, &tx)
                    .unwrap();
                let Input::Media(media) = rx.try_recv().unwrap() else {
                    panic!("missing audio")
                };
                samples += media.audio.len() / 2;
                adapter.push_media(media).unwrap();
                if step == 8 {
                    adapter.receive(json!({"type":"session.input_transcript.delta","delta":text,"start_ms":offset+40,"end_ms":offset+160})).unwrap();
                }
                if let Ok(Input::Context(c @ Context::UserEndpoint { through_ms })) = rx.try_recv()
                {
                    assert_eq!(through_ms as usize, samples / 24);
                    assert_eq!(step, if index == 0 { 15 } else { 9 });
                    turns.extend(adapter.append_context(c).unwrap().events);
                }
            }
            assert_eq!(turns.len(), index + 1);
            assert!(
                matches!(&turns[index],Event::Transcript(TranscriptEvent::Finalized{speaker:CallSpeaker::User,id,text:sealed,..}) if sealed==text && id==&format!("user:{index}"))
            );
        }
    }

    #[test]
    fn live_pcm_preserves_polarity_and_duration_at_24_khz() {
        let caps = OpenAiLive::default().capabilities();
        let mut frame = [i16::MIN; FRAME_SAMPLES];
        frame[FRAME_SAMPLES / 2..].fill(i16::MAX);
        let media = Capture::default().encode(&frame, caps, None);
        assert_eq!(media.audio.len(), 480 * 2);
        assert_eq!(media.audio[..2], i16::MIN.to_le_bytes());
        assert_eq!(media.audio[958..], i16::MAX.to_le_bytes());
    }

    #[test]
    fn sidecar_capture_reuses_fc_vad_boundaries_preroll_and_valid_wav() {
        let mut fc = fc::Duplex::new(false);
        let (media_tx, mut media_rx) = mpsc::channel(16);
        let (speech_tx, mut speech_rx) = mpsc::channel(8);
        let mut sidecar = SidecarCapture::new(speech_tx);

        // Quiet idle ambient frames populate pre-roll without triggering speech.
        for _ in 0..5 {
            fc.push_with_observer(
                &[12; FRAME_SAMPLES],
                None,
                0,
                &media_tx,
                || Ok(()),
                |block, speaking, playback| sidecar.push(block, speaking, playback),
            )
            .unwrap();
        }
        assert!(speech_rx.try_recv().is_err());

        // User speaks loudly -> FC VAD enters Talking -> Started emitted immediately.
        for _ in 0..8 {
            fc.push_with_observer(
                &[4096; FRAME_SAMPLES],
                None,
                0,
                &media_tx,
                || Ok(()),
                |block, speaking, playback| sidecar.push(block, speaking, playback),
            )
            .unwrap();
        }
        assert_eq!(
            speech_rx.try_recv().unwrap(),
            UserSpeech::Started { turn_id: 1 }
        );
        assert!(speech_rx.try_recv().is_err());

        // Silence cuts the utterance -> Audio emitted with valid 16kHz mono PCM16 WAV.
        for _ in 0..16 {
            fc.push_with_observer(
                &[0; FRAME_SAMPLES],
                None,
                0,
                &media_tx,
                || Ok(()),
                |block, speaking, playback| sidecar.push(block, speaking, playback),
            )
            .unwrap();
        }
        let audio = speech_rx.try_recv().expect("speech audio");
        let UserSpeech::Audio {
            turn_id: audio_turn,
            wav,
        } = audio
        else {
            panic!("expected UserSpeech::Audio, got {audio:?}");
        };
        assert_eq!(audio_turn, 1);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[36..40], b"data");
        let data_len = u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize;
        assert_eq!(wav.len(), 44 + data_len);
        // Includes idle pre-roll sample (12) + voiced frames + silence tail before cut.
        let first_sample = i16::from_le_bytes([wav[44], wav[45]]);
        assert_eq!(first_sample, 12);
        assert!(data_len > FRAME_SAMPLES * 8 * 2);

        // Drain media queue to keep channel healthy; speaking again increments turn_id.
        while media_rx.try_recv().is_ok() {}
        for _ in 0..6 {
            fc.push_with_observer(
                &[4096; FRAME_SAMPLES],
                None,
                0,
                &media_tx,
                || Ok(()),
                |block, speaking, playback| sidecar.push(block, speaking, playback),
            )
            .unwrap();
        }
        assert_eq!(
            speech_rx.try_recv().unwrap(),
            UserSpeech::Started { turn_id: 2 }
        );
        // Mute flushes active turn cleanly.
        sidecar.flush_on_mute();
        assert!(matches!(
            speech_rx.try_recv().unwrap(),
            UserSpeech::Audio { turn_id: 2, wav } if wav.starts_with(b"RIFF")
        ));
    }

    #[test]
    fn sidecar_capture_rejects_short_playback_echo_pulses_and_omits_playback_preroll() {
        let mut fc = fc::Duplex::new(false);
        let (media_tx, mut media_rx) = mpsc::channel(32);
        let (speech_tx, mut speech_rx) = mpsc::channel(8);
        let mut sidecar = SidecarCapture::new(speech_tx);

        // Feed quiet playback frames (marker sample 120) while Baka is speaking (queued_ms > 0).
        for _ in 0..6 {
            fc.push_with_observer(
                &[120; FRAME_SAMPLES],
                None,
                500,
                &media_tx,
                || Ok(()),
                |block, speaking, playback| sidecar.push(block, speaking, playback),
            )
            .unwrap();
        }
        assert!(sidecar.pre_roll.is_empty());

        // A 40ms (4 blocks = 2 frames) echo pulse above MIN_VOICE_RMS (1000 / 32768 = 0.0305 > 0.012)
        // must be rejected during playback because tail > 0 requires 5 consecutive hot blocks (50ms).
        for _ in 0..2 {
            fc.push_with_observer(
                &[1000; FRAME_SAMPLES],
                None,
                500,
                &media_tx,
                || Ok(()),
                |block, speaking, playback| sidecar.push(block, speaking, playback),
            )
            .unwrap();
        }
        assert!(sidecar.active_turn.is_none());
        assert!(speech_rx.try_recv().is_err());

        // Brief playback gap resets hot counter, then sustained user barge-in (60ms+ above threshold)
        // interrupts playback cleanly and emits Started without splicing playback pre-roll (120).
        fc.push_with_observer(
            &[120; FRAME_SAMPLES],
            None,
            500,
            &media_tx,
            || Ok(()),
            |block, speaking, playback| sidecar.push(block, speaking, playback),
        )
        .unwrap();
        let mut interrupted = 0usize;
        for _ in 0..5 {
            fc.push_with_observer(
                &[4096; FRAME_SAMPLES],
                None,
                500,
                &media_tx,
                || {
                    interrupted += 1;
                    Ok(())
                },
                |block, speaking, playback| sidecar.push(block, speaking, playback),
            )
            .unwrap();
        }
        assert!(interrupted >= 1);
        assert_eq!(
            speech_rx.try_recv().unwrap(),
            UserSpeech::Started { turn_id: 1 }
        );

        while media_rx.try_recv().is_ok() {}
        for _ in 0..16 {
            fc.push_with_observer(
                &[0; FRAME_SAMPLES],
                None,
                0,
                &media_tx,
                || Ok(()),
                |block, speaking, playback| sidecar.push(block, speaking, playback),
            )
            .unwrap();
        }
        let UserSpeech::Audio { turn_id: 1, wav } = speech_rx.try_recv().unwrap() else {
            panic!("expected barge-in UserSpeech::Audio");
        };
        let first_sample = i16::from_le_bytes([wav[44], wav[45]]);
        assert_eq!(
            first_sample, 4096,
            "interrupting turn must not include playback echo pre-roll"
        );

        // Full channel never panics or errors.
        let (full_tx, _full_rx) = mpsc::channel(1);
        let mut full_sidecar = SidecarCapture::new(full_tx);
        for _ in 0..3 {
            full_sidecar.push(&[4096; FRAME_SAMPLES], true, false);
            full_sidecar.push(&[0; FRAME_SAMPLES], false, false);
        }
    }

    #[test]
    fn session_relative_capture_resets_clock_on_new_epoch_ready_but_not_on_mute() {
        let live_caps = OpenAiLive::default().capabilities();
        assert!(live_caps.session_relative_clock);
        let rt_caps = maka_model::duplex::openai_realtime::OpenAiRealtime::default().capabilities();
        assert!(!rt_caps.session_relative_clock);

        let mut capture = Capture::default();
        let speech = [8000; FRAME_SAMPLES];
        let silence = [0; FRAME_SAMPLES];
        // Advance clock by 5 frames (100ms).
        for _ in 0..5 {
            capture.measure(&speech, true);
        }
        assert_eq!(capture.through_ms, 100);

        // Ordinary mute reset within the same epoch preserves the continuous session clock.
        capture.reset();
        assert_eq!(capture.through_ms, 100);

        // Non-session-relative protocols ignore Ready clock resets.
        capture.on_event(&Event::ActivityHint(ActivityHint::Ready), rt_caps);
        assert_eq!(capture.through_ms, 100);

        // New epoch Ready on a session_relative_clock protocol resets through_ms to 0.
        capture.on_event(&Event::ActivityHint(ActivityHint::Ready), live_caps);
        assert_eq!(capture.through_ms, 0);
        assert!(!capture.speaking());

        // Subsequent turn endpoint in the new epoch is measured from 0ms.
        let (tx, mut rx) = mpsc::channel(32);
        for _ in 0..2 {
            let was = capture.speaking();
            capture.measure(&speech, true);
            capture.push(&speech, live_caps, None, was, &tx).unwrap();
        }
        let mut endpoint_ms = None;
        for _ in 0..10 {
            let was = capture.speaking();
            capture.measure(&silence, true);
            capture.push(&silence, live_caps, None, was, &tx).unwrap();
            while let Ok(item) = rx.try_recv() {
                if let Input::Context(Context::UserEndpoint { through_ms }) = item {
                    endpoint_ms = Some(through_ms);
                }
            }
        }
        assert_eq!(endpoint_ms, Some(200));
    }
}
