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

mod playback;
mod screen;

use maka_audio_duplex::{FRAME_SAMPLES, Frame, SAMPLE_RATE, Subscription};
use maka_computer_use::desktop::PhysicalStopMonitor;
use maka_model::duplex::{
    Audio, Context, ContextSupport, Input, Media, RealtimeCapabilities, Vision,
};
use maka_workbench::bindings::DeviceSession;
use playback::PlaybackQueue;
use screen::Screen;
use std::sync::Arc;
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
        let mut unmute = None;
        let result = async {
            loop {
                tokio::select! {
                    biased;
                    _ = config.stop.cancelled() => return Ok(()),
                    _ = escape.notified(), if monitor.is_some() => {
                        config.interrupt.send_modify(|seq| *seq += 1);
                        playback.as_mut().unwrap().interrupt(&config.input)?;
                        config.meter.send_replace((audio.level, false));
                        audio.force_listen = true;
                    }
                    event = config.events.recv(), if !config.test => {
                        let event = event.ok_or("Realtime device event channel closed")?;
                        let output = playback.as_mut().unwrap();
                        output.event(event, &config.input, audio.speaking())?;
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
                                audio.reset();
                            }
                            *state || unmute.is_some_and(|start| at < start)
                        };
                        if muted {
                            frame.fill(0);
                        }
                        audio.measure(&frame);
                        let Some(output) = &mut playback else {
                            config.meter.send_replace((audio.level, false));
                            continue;
                        };
                        if !was_speaking && audio.speaking() {
                            audio.force_listen |= output.interrupt(&config.input)?;
                        }
                        let playing = output.advance(&config.input)?;
                        config.meter.send_replace((audio.level, playing));
                        if let Some(video) = &mut screen {
                            video.update()?;
                        }
                        audio.push(&frame, config.caps, screen.as_mut(), was_speaking, &config.input)?;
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

#[derive(Default)]
struct Capture {
    through_ms: u64,
    level: f32,
    attack: u8,
    hold: u8,
    unit: Vec<u8>,
    force_listen: bool,
}

impl Capture {
    fn reset(&mut self) {
        self.unit.fill(0);
        self.attack = 0;
        self.hold = 0;
        self.level = 0.0;
    }

    fn measure(&mut self, frame: &Frame) {
        self.through_ms += (FRAME_SAMPLES * 1000 / SAMPLE_RATE) as u64;
        let energy = frame.iter().map(|&x| f32::from(x).powi(2)).sum::<f32>();
        let rms = (energy / FRAME_SAMPLES as f32).sqrt() / 32768.0;
        let peak = ((rms.log10() * 20.0 + 78.0) / 66.0).clamp(0.0, 1.0);
        self.level += (peak - self.level) * if peak > self.level { 0.55 } else { 0.14 };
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
        if let Some(media) = self.encode(frame, caps, screen)? {
            send(input, Input::Media(media))?;
        }
        if caps.context == ContextSupport::Delegation && was_speaking && !self.speaking() {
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
    ) -> Result<Option<Media>, String> {
        let rate = caps.input_hz as usize;
        let samples = caps.unit_samples.unwrap_or(rate / 50);
        let width = match caps.encoding {
            Audio::Pcm16 => 2,
            Audio::Float32 => 4,
        };
        if self.unit.is_empty() {
            self.unit.reserve_exact(samples * width);
        }
        for i in 0..rate / 50 {
            let position = i * SAMPLE_RATE;
            let index = position / rate;
            let a = i32::from(frame[index]);
            let b = i32::from(frame[(index + 1).min(FRAME_SAMPLES - 1)]);
            let value = (a + (b - a) * (position % rate) as i32 / rate as i32) as i16;
            match caps.encoding {
                Audio::Pcm16 => self.unit.extend_from_slice(&value.to_le_bytes()),
                Audio::Float32 => self
                    .unit
                    .extend_from_slice(&(f32::from(value) / 32768.0).to_le_bytes()),
            }
        }
        if self.unit.len() < samples * width {
            return Ok(None);
        }
        let jpeg = match caps.vision {
            Vision::RequiredJpegPerUnit => Some(
                screen
                    .and_then(|s| s.jpeg.clone())
                    .ok_or("Screen capture did not supply the first FC frame")?,
            ),
            Vision::OptionalJpeg => screen.and_then(|s| s.jpeg.take()),
            Vision::None => None,
        };
        Ok(Some(Media {
            audio: std::mem::take(&mut self.unit),
            jpeg,
            force_listen: std::mem::take(&mut self.force_listen),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_model::duplex::{
        RealtimeModelAdapter,
        minicpm_omni_fc::{InputMode, MiniCpmOmniFc},
        openai_live::OpenAiLive,
    };

    #[test]
    fn muting_mid_unit_keeps_the_clock_and_withholds_unsubmitted_speech() {
        let caps = MiniCpmOmniFc::new(InputMode::Audio).capabilities();
        let mut capture = Capture::default();
        for _ in 0..23 {
            assert!(
                capture
                    .encode(&[8000; FRAME_SAMPLES], caps, None)
                    .unwrap()
                    .is_none()
            );
        }
        capture.reset();
        for _ in 23..49 {
            assert!(
                capture
                    .encode(&[0; FRAME_SAMPLES], caps, None)
                    .unwrap()
                    .is_none()
            );
        }
        let media = capture
            .encode(&[0; FRAME_SAMPLES], caps, None)
            .unwrap()
            .unwrap();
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
                capture.measure(&frame);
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
        let media = Capture::default()
            .encode(&frame, caps, None)
            .unwrap()
            .unwrap();
        assert_eq!(media.audio.len(), 480 * 2);
        assert_eq!(media.audio[..2], i16::MIN.to_le_bytes());
        assert_eq!(media.audio[958..], i16::MAX.to_le_bytes());
    }
}
