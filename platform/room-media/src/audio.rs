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

use crate::{MediaTrackId, PCM_SAMPLES};
use bytes::Bytes;
use std::collections::{HashMap, VecDeque};

#[derive(Default)]
pub(crate) struct Mixer(HashMap<MediaTrackId, VecDeque<Bytes>>);

fn samples(bytes: &[u8]) -> impl Iterator<Item = i16> + '_ {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&b| i16::from_le_bytes(b))
}

pub(crate) fn level(bytes: &[u8]) -> f32 {
    let energy = samples(bytes)
        .map(|v| (v as f32 / 32768.).powi(2))
        .sum::<f32>();
    (energy / PCM_SAMPLES as f32).sqrt()
}

impl Mixer {
    pub fn push(&mut self, id: MediaTrackId, frame: Bytes) {
        let queue = self.0.entry(id).or_default();
        if queue.len() == 3 {
            queue.pop_front();
        }
        queue.push_back(frame);
    }

    pub fn clear(&mut self, id: MediaTrackId) {
        self.0.remove(&id);
    }

    pub fn mix(&mut self) -> Option<[i16; PCM_SAMPLES]> {
        let mut mixed = [0i32; PCM_SAMPLES];
        let mut any = false;
        for bytes in self.0.values_mut().filter_map(VecDeque::pop_front) {
            any = true;
            for (sum, sample) in mixed.iter_mut().zip(samples(&bytes)) {
                *sum += i32::from(sample);
            }
        }
        any.then(|| mixed.map(|s| s.clamp(i16::MIN as i32, i16::MAX as i32) as i16))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixes_mics_clips_once_and_discards_late_audio() {
        let mut mixer = Mixer::default();
        let a = MediaTrackId::new();
        let b = MediaTrackId::new();
        let pcm = |v: i16| Bytes::from(v.to_le_bytes().repeat(320));
        assert_eq!(level(&pcm(-16384)), 0.5);
        for v in [1, 20000, 1000, -2000] {
            mixer.push(a, pcm(v));
        }
        mixer.push(b, pcm(20000));
        mixer.push(b, pcm(-3000));
        assert_eq!(mixer.mix().unwrap(), [32767; 320]);
        assert_eq!(mixer.mix().unwrap(), [-2000; 320]);
        mixer.clear(a);
        assert_eq!(mixer.mix(), None);
    }
}
