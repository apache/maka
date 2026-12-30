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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    pub(super) fn sample_count(&self) -> usize {
        self.samples.len()
    }
    pub(super) fn samples_since(&self, offset: usize) -> &[i16] {
        self.samples.get(offset..).unwrap_or(&[])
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
    fn resamples_48khz_stereo_to_16khz_mono_and_builds_wav() {
        let mut pcm = Pcm::new(Sample::Pcm16, 2, 48_000);
        let mut buf = Vec::with_capacity(960 * 4);
        for _ in 0..960 {
            let s: i16 = 8192;
            buf.extend_from_slice(&s.to_le_bytes());
            buf.extend_from_slice(&s.to_le_bytes());
        }
        let level = pcm.packet(960, Some(&buf));
        assert!(level > 0.0 && level <= 1.0);
        assert_eq!(pcm.sample_count(), 320);
        assert_eq!(pcm.samples_since(100).len(), 220);

        let wav = pcm.wav().expect("wav output");
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 16_000);
        assert_eq!(u16::from_le_bytes(wav[22..24].try_into().unwrap()), 1);
        assert_eq!(wav.len(), 44 + 320 * 2);
        assert!(pcm.wav().is_none());
    }

    #[test]
    fn decodes_float32_s24_and_s32_samples() {
        let mut f32_pcm = Pcm::new(Sample::Float32, 1, 16_000);
        let bytes: Vec<u8> = [0.5f32, -0.5f32, f32::NAN]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect();
        f32_pcm.packet(3, Some(&bytes));
        assert_eq!(f32_pcm.samples_since(0), &[16384, -16384, 0]);

        let mut s24_pcm = Pcm::new(Sample::Pcm24, 1, 16_000);
        // +0.5 in signed 24-bit little-endian is 0x400000 -> [0x00, 0x00, 0x40]
        s24_pcm.packet(1, Some(&[0x00, 0x00, 0x40]));
        assert_eq!(s24_pcm.samples_since(0), &[16384]);

        let mut s32_pcm = Pcm::new(Sample::Pcm32, 1, 16_000);
        let s32_half = (i32::MAX / 2).to_le_bytes();
        s32_pcm.packet(1, Some(&s32_half));
        assert!((16383..=16384).contains(&s32_pcm.samples_since(0)[0]));
    }
}
