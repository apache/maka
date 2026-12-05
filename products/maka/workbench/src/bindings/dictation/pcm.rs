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

const RATE: u32 = 16_000;
const LIMIT: usize = 120 * RATE as usize;

#[derive(Clone, Copy)]
pub(super) enum Sample {
    Float32,
    Pcm16,
    Pcm24,
    Pcm32,
}

impl Sample {
    pub(super) fn width(self) -> usize {
        match self {
            Self::Pcm16 => 2,
            Self::Pcm24 => 3,
            _ => 4,
        }
    }
    fn decode(self, b: &[u8]) -> f64 {
        match self {
            Self::Float32 => {
                let v = f32::from_le_bytes(b.try_into().unwrap());
                if v.is_finite() { f64::from(v) } else { 0.0 }
            }
            Self::Pcm16 => i16::from_le_bytes(b.try_into().unwrap()) as f64 / 32768.0,
            Self::Pcm24 => i32::from_le_bytes([0, b[0], b[1], b[2]]) as f64 / 2147483648.0,
            Self::Pcm32 => i32::from_le_bytes(b.try_into().unwrap()) as f64 / 2147483648.0,
        }
    }
}

pub(super) struct Pcm {
    sample: Sample,
    channels: usize,
    rate: u32,
    phase: u32,
    area: f64,
    samples: Vec<i16>,
    level: f64,
}

impl Pcm {
    pub(super) fn new(sample: Sample, channels: usize, rate: u32) -> Self {
        Self {
            sample,
            channels,
            rate,
            phase: 0,
            area: 0.0,
            samples: Vec::new(),
            level: 0.0,
        }
    }
    pub(super) fn full(&self) -> bool {
        self.samples.len() == LIMIT
    }
    pub(super) fn packet(&mut self, frames: usize, bytes: Option<&[u8]>) -> f64 {
        let width = self.sample.width();
        let stride = width * self.channels;
        let mut power = 0.0;
        for i in 0..frames {
            if self.full() {
                break;
            }
            let mono = bytes.map_or(0.0, |b| {
                b[i * stride..(i + 1) * stride]
                    .chunks_exact(width)
                    .map(|c| self.sample.decode(c))
                    .sum::<f64>()
                    / self.channels as f64
            });
            power += mono * mono;
            // Integrate each input frame over output sample intervals. Integer phase
            // carries partial frames across packets without accumulating clock drift.
            let mut ticks = RATE;
            while ticks > 0 && !self.full() {
                let used = ticks.min(self.rate - self.phase);
                self.area += mono * f64::from(used);
                ticks -= used;
                self.phase += used;
                if self.phase == self.rate {
                    self.samples
                        .push((self.area / f64::from(self.rate) * 32768.0).round() as i16);
                    self.phase = 0;
                    self.area = 0.0;
                }
            }
        }
        if frames > 0 {
            let db = 10.0 * (power / frames as f64).log10();
            let target = ((db + 55.0) / 55.0).clamp(0.0, 1.0);
            let decay = (-(frames as f64) / (0.035 * f64::from(self.rate))).exp();
            self.level = self.level * decay + target * (1.0 - decay);
        }
        self.level
    }
    pub(super) fn wav(&mut self) -> Option<Vec<u8>> {
        if self.samples.is_empty() {
            return None;
        }
        let size = self.samples.len() as u32 * 2;
        let mut wav = Vec::with_capacity(44 + size as usize);
        wav.extend(b"RIFF");
        wav.extend((36 + size).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(RATE.to_le_bytes());
        wav.extend((RATE * 2).to_le_bytes());
        wav.extend(2u16.to_le_bytes());
        wav.extend(16u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend(size.to_le_bytes());
        for s in self.samples.drain(..) {
            wav.extend(s.to_le_bytes());
        }
        Some(wav)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stereo_mix_and_fractional_clock_survive_packet_boundaries() {
        for (rate, sample, frame) in [
            (
                44100,
                Sample::Pcm16,
                [0i16, 16384]
                    .into_iter()
                    .flat_map(i16::to_le_bytes)
                    .collect::<Vec<_>>(),
            ),
            (
                48000,
                Sample::Float32,
                [0f32, 0.5].into_iter().flat_map(f32::to_le_bytes).collect(),
            ),
        ] {
            let mut pcm = Pcm::new(sample, 2, rate);
            let input = frame.repeat(rate as usize);
            for packet in input.chunks(127 * frame.len()) {
                pcm.packet(packet.len() / frame.len(), Some(packet));
            }
            assert!((pcm.level - (55.0 + 20.0 * 0.25f64.log10()) / 55.0).abs() < 0.001);
            let wav = pcm.wav().unwrap();
            assert_eq!(&wav[0..4], b"RIFF");
            assert_eq!(&wav[8..16], b"WAVEfmt ");
            assert_eq!(&wav[20..24], &[1, 0, 1, 0]);
            assert_eq!(&wav[24..28], &RATE.to_le_bytes());
            assert_eq!(&wav[36..40], b"data");
            assert_eq!(&wav[40..44], &32000u32.to_le_bytes());
            assert_eq!(wav.len(), 32044);
            assert_eq!(&wav[4..8], &32036u32.to_le_bytes());
            assert!(
                wav[44..]
                    .chunks_exact(2)
                    .all(|s| s == 8192i16.to_le_bytes())
            );
        }
    }
    #[test]
    fn decimation_averages_input_frames_rather_than_picking_a_channel_or_frame() {
        let mut pcm = Pcm::new(Sample::Pcm16, 1, 48_000);
        for sample in [0i16, 0, 3000, -9000, 0, 0] {
            pcm.packet(1, Some(&sample.to_le_bytes()));
        }
        assert_eq!(pcm.samples, [1000, -3000]);
    }
    #[test]
    fn signed_wide_pcm_is_left_aligned() {
        assert_eq!(Sample::Pcm24.decode(&[0, 0, 0x80]), -1.0);
        assert_eq!(Sample::Pcm32.decode(&[0, 0, 0, 0x40]), 0.5);
    }
    #[test]
    fn silent_packets_are_bounded_and_empty_capture_has_no_header() {
        assert!(Pcm::new(Sample::Pcm16, 1, RATE).wav().is_none());
        let mut p = Pcm::new(Sample::Float32, 1, RATE);
        assert_eq!(p.packet(LIMIT + 100, None), 0.0);
        assert!(p.full());
        assert_eq!(p.wav().unwrap().len(), 44 + LIMIT * 2);
    }
}
