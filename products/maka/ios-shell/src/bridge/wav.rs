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

pub(super) const RATE: usize = 16_000;
pub(super) const SECONDS: usize = 120;

pub(super) struct Pcm {
    bytes: Vec<u8>,
    rate: usize,
    phase: usize,
    sum: f32,
    count: usize,
}

impl Pcm {
    pub(super) fn new(rate: usize) -> Self {
        let mut bytes = Vec::with_capacity(44 + RATE * SECONDS * 2);
        bytes.extend_from_slice(b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0");
        bytes.extend_from_slice(&(RATE as u32).to_le_bytes());
        bytes.extend_from_slice(&(RATE as u32 * 2).to_le_bytes());
        bytes.extend_from_slice(b"\x02\0\x10\0data\0\0\0\0");
        Self {
            bytes,
            rate,
            phase: 0,
            sum: 0.,
            count: 0,
        }
    }

    pub(super) fn push(&mut self, samples: &[f32]) -> bool {
        for &sample in samples {
            self.sum += sample;
            self.count += 1;
            self.phase += RATE;
            if self.phase >= self.rate {
                self.phase -= self.rate;
                if self.bytes.len() == 44 + RATE * SECONDS * 2 {
                    return false;
                }
                let value = (self.sum / self.count as f32 * 32768.) as i16;
                self.bytes.extend_from_slice(&value.to_le_bytes());
                self.sum = 0.;
                self.count = 0;
            }
        }
        true
    }

    pub(super) fn take(&mut self) -> Result<Vec<u8>, &'static str> {
        let size = self.bytes.len() as u32;
        if size == 44 {
            return Err("no-speech");
        }
        self.bytes[4..8].copy_from_slice(&(size - 8).to_le_bytes());
        self.bytes[40..44].copy_from_slice(&(size - 44).to_le_bytes());
        Ok(std::mem::take(&mut self.bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn microphone_rates_fit_one_host_request_and_stop_at_two_minutes() {
        for rate in [16_000, 44_100, 48_000] {
            let mut pcm = Pcm::new(rate);
            assert_eq!(pcm.take(), Err("no-speech"));
            for _ in 0..120 {
                for samples in vec![0.5; rate].chunks(1024) {
                    assert!(pcm.push(samples));
                }
            }
            assert!(!pcm.push(&[0.; 3]));
            let wav = pcm.take().unwrap();
            assert_eq!(wav.len(), 3_840_044);
            assert_eq!(&wav[..4], b"RIFF");
            assert_eq!(&wav[8..12], b"WAVE");
            assert_eq!(&wav[20..24], &[1, 0, 1, 0]);
            assert_eq!(&wav[24..28], &16_000u32.to_le_bytes());
            assert_eq!(&wav[34..36], &16u16.to_le_bytes());
            assert_eq!(&wav[40..44], &3_840_000u32.to_le_bytes());
            assert_eq!(&wav[44..46], &16_384i16.to_le_bytes());
        }
    }
}
