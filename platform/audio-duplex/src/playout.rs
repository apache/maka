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

use super::{DEVICE_RATE, Ring, change_routes};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering::*},
};
use std::time::Instant;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct OutputStreamId(pub u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PlayedAudioRange {
    pub output_id: OutputStreamId,
    pub start_sample: u64,
    pub end_sample: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlayoutCompletion {
    Drained,
    Interrupted,
    DeviceFailed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PlayoutResult {
    pub range: PlayedAudioRange,
    pub completion: PlayoutCompletion,
}

const CUT: u64 = 1 << 63;
const FAILED: u64 = 1 << 62;
const TERMINAL: u64 = CUT | FAILED;

// Each slot covers one submitted buffer, in 48 kHz device frames. The writer
// never touches the most recent N-1 slots until it publishes a new sequence.
const SLOTS: usize = 64;
#[derive(Default)]
struct Span {
    start: AtomicU64,
    end: AtomicU64,
    deadline: AtomicU64,
}

pub(crate) struct Speaker {
    pcm: Ring,
    origin: Instant,
    claimed: AtomicU64,
    published: AtomicU64,
    spans: [Span; SLOTS],
    cursor: AtomicU64,
}

impl Speaker {
    fn new(capacity: usize) -> Self {
        Self {
            pcm: Ring::new(capacity),
            origin: Instant::now(),
            claimed: AtomicU64::new(0),
            published: AtomicU64::new(0),
            spans: std::array::from_fn(|_| Span::default()),
            cursor: AtomicU64::new(0),
        }
    }

    fn now(&self) -> u64 {
        (self.origin.elapsed().as_nanos() * DEVICE_RATE as u128 / 1_000_000_000) as u64
    }

    fn span(&self, index: u64) -> &Span {
        &self.spans[index as usize % SLOTS]
    }

    fn advance(&self, now: u64) -> u64 {
        loop {
            let state = self.claimed.load(SeqCst);
            let at = if state & TERMINAL != 0 {
                state & !TERMINAL
            } else {
                now
            };
            let seq = self.published.load(SeqCst);
            let mut played = 0;
            for index in (seq.saturating_sub(SLOTS as u64 - 1)..seq).rev() {
                let span = self.span(index);
                let end = span.end.load(SeqCst);
                let remaining = span.deadline.load(SeqCst).saturating_sub(at);
                let start = span.start.load(SeqCst);
                played = end.saturating_sub(remaining).max(start);
                if played > start {
                    break;
                }
            }
            // A suspended observer may have been lapped by the device, or interrupted.
            if seq == self.published.load(SeqCst) && state == self.claimed.load(SeqCst) {
                let previous = self.cursor.fetch_max(played, AcqRel);
                if previous & TERMINAL != 0 {
                    return previous;
                }
                if state & TERMINAL != 0 {
                    return self.cursor.fetch_or(state & TERMINAL, AcqRel) | (state & TERMINAL);
                }
                return previous.max(played);
            }
        }
    }

    fn snapshot(&self) -> u64 {
        let state = self.cursor.load(Acquire);
        if state & TERMINAL != 0 {
            return state;
        }
        self.advance(self.now())
    }

    fn terminate(&self, reason: u64) {
        let _ = self.claimed.try_update(SeqCst, SeqCst, |value| {
            (value & TERMINAL == 0).then(|| self.now() | reason)
        });
    }

    pub(crate) fn fail(&self) {
        self.terminate(FAILED);
    }
    fn stop(&self) {
        self.terminate(CUT);
    }

    #[cfg(any(target_os = "macos", windows, test))]
    pub(crate) fn mix(&self, dst: &mut [f32]) {
        let head = self.pcm.head.load(Relaxed);
        let count = dst.len().min((self.pcm.tail.load(Acquire) - head) as usize);
        // A cut and the sole renderer compete for the same buffer. Once claimed
        // it belongs to the device. The producer cannot reuse it until submit.
        if count == 0
            || self
                .claimed
                .compare_exchange(head, head + count as u64, SeqCst, SeqCst)
                .is_err()
        {
            return;
        }
        for (i, sample) in dst[..count].iter_mut().enumerate() {
            *sample += self.pcm.at(head + i as u64).load(Relaxed) as f32 / 32768.;
        }
    }

    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn submit(&self, at: Instant, delay: usize) {
        let now = (at.duration_since(self.origin).as_nanos() * DEVICE_RATE as u128 / 1_000_000_000)
            as u64;
        self.submit_at(now, now + delay as u64);
    }

    #[cfg(any(target_os = "macos", windows, test))]
    fn submit_at(&self, now: u64, mut first: u64) {
        let head = self.pcm.head.load(Relaxed);
        let end = self.claimed.load(SeqCst);
        if end == head || end & TERMINAL != 0 {
            return;
        }
        let seq = self.published.load(Relaxed);
        if seq != 0 {
            let deadline = self.span(seq - 1).deadline.load(Relaxed);
            if deadline <= now {
                self.cursor.fetch_max(head, Release);
            }
            first = first.max(deadline);
        }
        if self.span(seq + 1).deadline.load(Relaxed) > now {
            self.fail();
            return;
        }
        let slot = self.span(seq);
        slot.start.store(head, SeqCst);
        slot.end.store(end, SeqCst);
        slot.deadline.store(first + (end - head), SeqCst);
        self.published.store(seq + 1, SeqCst);
        self.pcm.head.store(end, Release);
    }

    #[cfg(test)]
    fn render_at(&self, dst: &mut [f32], now: u64, first: u64) {
        self.mix(dst);
        self.submit_at(now, first);
    }
}

pub struct Playout {
    speaker: Arc<Speaker>,
    id: OutputStreamId,
    start: u64,
    ratio: u64,
    sealed: bool,
}

impl Playout {
    pub fn start(
        id: OutputStreamId,
        sample_rate: u32,
        start_sample: u64,
        capacity_samples: usize,
    ) -> Result<Self, String> {
        let stream = Self::buffered(id, sample_rate, start_sample, capacity_samples)?;
        change_routes(|routes| {
            routes.outputs.push(stream.speaker.clone());
            Ok(())
        })?;
        Ok(stream)
    }

    fn buffered(
        id: OutputStreamId,
        sample_rate: u32,
        start_sample: u64,
        capacity_samples: usize,
    ) -> Result<Self, String> {
        if !matches!(sample_rate, 16_000 | 24_000 | 48_000) || capacity_samples == 0 {
            return Err("Expected 16, 24 or 48 kHz PCM and nonempty playout capacity".into());
        }
        let ratio = DEVICE_RATE / sample_rate as usize;
        let speaker = Arc::new(Speaker::new(capacity_samples * ratio));
        Ok(Self {
            speaker,
            id,
            start: start_sample,
            ratio: ratio as u64,
            sealed: false,
        })
    }

    pub fn push(&mut self, pcm: &[i16]) -> Result<(), String> {
        if self.sealed || self.speaker.claimed.load(Acquire) & TERMINAL != 0 {
            return Err("Playout ended".into());
        }
        let ring = &self.speaker.pcm;
        let count = pcm.len() as u64 * self.ratio;
        let mut tail = ring.tail.load(Relaxed);
        if tail + count - ring.head.load(Acquire) > ring.data.len() as u64 {
            return Err("Playout queue full".into());
        }
        for (i, &sample) in pcm.iter().enumerate() {
            let next = pcm.get(i + 1).copied().unwrap_or(sample);
            for part in 0..self.ratio as i32 {
                let value =
                    sample as i32 + (next as i32 - sample as i32) * part / self.ratio as i32;
                ring.at(tail).store(value as i16, Relaxed);
                tail += 1;
            }
        }
        ring.tail.store(tail, Release);
        Ok(())
    }

    pub fn played_samples(&self) -> u64 {
        (self.speaker.snapshot() & !TERMINAL) / self.ratio
    }

    pub fn queued_samples(&self) -> usize {
        if self.speaker.claimed.load(Acquire) & TERMINAL != 0 {
            return 0;
        }
        let ring = &self.speaker.pcm;
        (ring.tail.load(Acquire) - ring.head.load(Acquire)).div_ceil(self.ratio) as usize
    }

    pub fn played_range(&self) -> PlayedAudioRange {
        self.range(self.speaker.snapshot())
    }

    fn range(&self, state: u64) -> PlayedAudioRange {
        PlayedAudioRange {
            output_id: self.id,
            start_sample: self.start,
            end_sample: self.start + (state & !TERMINAL) / self.ratio,
        }
    }

    pub fn finish(&mut self) {
        if self.speaker.claimed.load(Acquire) & TERMINAL == 0 {
            self.sealed = true;
        }
    }

    pub fn completion(&self) -> Option<PlayoutResult> {
        let state = self.speaker.snapshot();
        let completion = if self.sealed && state & !TERMINAL == self.speaker.pcm.tail.load(Acquire)
        {
            PlayoutCompletion::Drained
        } else if state & FAILED != 0 {
            PlayoutCompletion::DeviceFailed
        } else if state & CUT != 0 {
            PlayoutCompletion::Interrupted
        } else {
            return None;
        };
        Some(PlayoutResult {
            range: self.range(state),
            completion,
        })
    }

    pub fn stop_playout(&self, id: OutputStreamId) -> Option<PlayoutResult> {
        (self.id == id).then(|| self.clear())
    }

    pub fn clear(&self) -> PlayoutResult {
        self.speaker.stop();
        self.completion().unwrap()
    }
}

impl Drop for Playout {
    fn drop(&mut self) {
        self.speaker.stop();
        if let Err(error) = change_routes(|routes| {
            routes.outputs.retain(|s| !Arc::ptr_eq(s, &self.speaker));
            Ok(())
        }) {
            log::error!("{error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cut_during_output_latency_preserves_only_the_audible_source_prefix() {
        let id = OutputStreamId(17);
        let mut output = Playout::buffered(id, 24_000, 700, 8).unwrap();
        output.push(&[16384; 8]).unwrap();
        let mut buffer = [0.; 10];
        let first = 1_000_000;
        output.speaker.render_at(&mut buffer, 0, first);
        assert_eq!(buffer, [0.5; 10]);
        assert_eq!(output.played_samples(), 0);
        assert_eq!(output.stop_playout(OutputStreamId(18)), None);
        output.speaker.advance(first + 7);
        let result = output.stop_playout(id).unwrap();
        assert_eq!(
            result,
            PlayoutResult {
                range: PlayedAudioRange {
                    output_id: id,
                    start_sample: 700,
                    end_sample: 703
                },
                completion: PlayoutCompletion::Interrupted
            }
        );
        assert_eq!(output.queued_samples(), 0);
        let mut replacement = [-0.25; 10];
        output
            .speaker
            .render_at(&mut replacement, first + 20, first + 21);
        assert_eq!(replacement, [-0.25; 10]);
        output.speaker.fail();
        assert_eq!(output.clear(), result);
        assert!(output.push(&[10]).is_err());
    }

    #[test]
    fn underrun_and_ring_wrap_do_not_count_silence_or_drain_early() {
        let id = OutputStreamId(8);
        let mut output = Playout::buffered(id, 16_000, 30, 3).unwrap();
        output.push(&[8192; 2]).unwrap();
        assert!(output.push(&[5, 6]).is_err());
        let mut buffer = [0.; 8];
        output.speaker.render_at(&mut buffer, 0, 1_000_000);
        assert_eq!(buffer, [0.25, 0.25, 0.25, 0.25, 0.25, 0.25, 0., 0.]);
        output.push(&[-16384; 2]).unwrap();
        output.finish();
        buffer.fill(0.);
        output.speaker.render_at(&mut buffer, 1_000_010, 1_000_014);
        assert_eq!(buffer, [-0.5, -0.5, -0.5, -0.5, -0.5, -0.5, 0., 0.]);
        assert_eq!(output.played_samples(), 2);
        output.speaker.advance(1_000_019);
        assert_eq!(output.completion(), None);
        output.speaker.advance(1_000_020);
        assert_eq!(
            output.completion(),
            Some(PlayoutResult {
                range: PlayedAudioRange {
                    output_id: id,
                    start_sample: 30,
                    end_sample: 34
                },
                completion: PlayoutCompletion::Drained
            })
        );
    }

    #[test]
    fn cut_between_mix_and_submit_cannot_publish_unreleased_samples() {
        let mut output = Playout::buffered(OutputStreamId(1), 48_000, 45, 4).unwrap();
        output.push(&[16384; 4]).unwrap();
        let mut dst = [0.; 4];
        output.speaker.mix(&mut dst);
        assert_eq!(dst, [0.5; 4]);
        let cut = output.clear();
        assert_eq!(cut.range.end_sample, 45);
        output.speaker.submit_at(0, 0);
        assert_eq!(output.completion(), Some(cut));
        let mut dst = [0.1; 4];
        output.speaker.mix(&mut dst);
        assert_eq!(dst, [0.1; 4]);
    }

    #[test]
    fn many_callbacks_with_gaps_preserve_the_source_position() {
        let mut output = Playout::buffered(OutputStreamId(1), 24_000, 70, 4).unwrap();
        for i in 0..200 {
            output.push(&[8192; 4]).unwrap();
            let at = 1_000_000 + i * 480;
            output.speaker.render_at(&mut [0.; 480], at, at + 510);
        }
        output.speaker.advance(1_000_000 + 199 * 480 + 515);
        assert_eq!(output.clear().range.end_sample, 868);
    }

    #[test]
    fn device_failure_freezes_the_consumed_prefix() {
        let mut output = Playout::buffered(OutputStreamId(42), 48_000, 10, 4).unwrap();
        output.push(&[1, 2, 3, 4]).unwrap();
        output.speaker.render_at(&mut [0.; 3], 0, 1_000_000);
        output.speaker.advance(1_000_002);
        output.speaker.fail();
        assert_eq!(
            output.completion().unwrap().completion,
            PlayoutCompletion::DeviceFailed
        );
        assert_eq!(output.clear().range.end_sample, 12);
    }
}
