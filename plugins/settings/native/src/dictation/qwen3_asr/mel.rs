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

//! Pure-Rust 128-bin log-Mel spectrogram extractor for Qwen3-ASR (16 kHz, n_fft=400, hop=160).
//!
//! Reuses `local_asr::fft_400_real_power` and Slaney Mel conversions so no extra FFT crate is
//! required.

use crate::dictation::local_asr::{fft_400_real_power, hz_to_mel_slaney, mel_to_hz_slaney};
use crate::dictation::streaming::VoiceError;

pub(crate) const QWEN3_SAMPLE_RATE: u32 = 16_000;
pub(crate) const QWEN3_N_FFT: usize = 400;
pub(crate) const QWEN3_HOP_LENGTH: usize = 160;
const QWEN3_N_FREQ_BINS: usize = QWEN3_N_FFT / 2 + 1;

fn symmetric_hann_window(n: usize) -> [f32; QWEN3_N_FFT] {
    let mut w = [0.0f32; QWEN3_N_FFT];
    let denom = (n.saturating_sub(1)) as f32;
    for (i, slot) in w.iter_mut().enumerate().take(n) {
        let x = 2.0 * std::f32::consts::PI * (i as f32) / denom;
        *slot = 0.5 * (1.0 - x.cos());
    }
    w
}

fn reflection_pad(signal: &[f32], pad: usize) -> Vec<f32> {
    let n = signal.len();
    if n == 0 {
        return vec![0.0; 2 * pad];
    }
    let mut padded = Vec::with_capacity(n + 2 * pad);
    for i in (1..=pad).rev() {
        let idx = if n > 1 { i.min(n - 1) } else { 0 };
        padded.push(signal[idx]);
    }
    padded.extend_from_slice(signal);
    for i in 1..=pad {
        let idx = if n > 1 { n - 1 - i.min(n - 1) } else { 0 };
        padded.push(signal[idx]);
    }
    padded
}

fn create_mel_filterbank(num_mels: usize, sample_rate: u32) -> Vec<f32> {
    let sr = sample_rate as f64;
    let mel_min = hz_to_mel_slaney(0.0);
    let mel_max = hz_to_mel_slaney(sr / 2.0);

    let filter_freqs: Vec<f64> = (0..num_mels + 2)
        .map(|i| {
            let mel = mel_min + (mel_max - mel_min) * (i as f64) / ((num_mels + 1) as f64);
            mel_to_hz_slaney(mel)
        })
        .collect();

    let all_freqs: Vec<f64> = (0..QWEN3_N_FREQ_BINS)
        .map(|j| (j as f64) * sr / (QWEN3_N_FFT as f64))
        .collect();

    let f_diff: Vec<f64> = filter_freqs.windows(2).map(|w| w[1] - w[0]).collect();

    let mut filters = vec![0.0f32; num_mels * QWEN3_N_FREQ_BINS];
    for j in 0..QWEN3_N_FREQ_BINS {
        for i in 0..num_mels {
            let down = (all_freqs[j] - filter_freqs[i]) / f_diff[i];
            let up = (filter_freqs[i + 2] - all_freqs[j]) / f_diff[i + 1];
            filters[i * QWEN3_N_FREQ_BINS + j] = down.min(up).max(0.0) as f32;
        }
    }

    for i in 0..num_mels {
        let enorm = 2.0 / (filter_freqs[i + 2] - filter_freqs[i]);
        for j in 0..QWEN3_N_FREQ_BINS {
            filters[i * QWEN3_N_FREQ_BINS + j] *= enorm as f32;
        }
    }
    filters
}

#[derive(Clone, Debug)]
pub struct Qwen3MelExtractor {
    num_mel_bins: usize,
    window: [f32; QWEN3_N_FFT],
    mel_filters: Vec<f32>,
}

impl Qwen3MelExtractor {
    pub fn new(num_mel_bins: usize) -> Self {
        Self {
            num_mel_bins,
            window: symmetric_hann_window(QWEN3_N_FFT),
            mel_filters: create_mel_filterbank(num_mel_bins, QWEN3_SAMPLE_RATE),
        }
    }

    /// Extract Qwen3-ASR log-Mel spectrogram as `[num_mel_bins * num_frames]` row-major f32.
    pub fn extract(&self, samples: &[f32]) -> Result<(Vec<f32>, usize, usize), VoiceError> {
        if samples.is_empty() {
            return Err(VoiceError::EmptyAudio);
        }

        let padded_len = samples.len().div_ceil(QWEN3_HOP_LENGTH).max(1) * QWEN3_HOP_LENGTH;
        let mut padded_samples = Vec::with_capacity(padded_len);
        padded_samples.extend_from_slice(samples);
        padded_samples.resize(padded_len, 0.0);

        let padded_signal = reflection_pad(&padded_samples, QWEN3_N_FFT / 2);
        let n_frames_with_last = if padded_signal.len() >= QWEN3_N_FFT {
            (padded_signal.len() - QWEN3_N_FFT) / QWEN3_HOP_LENGTH + 1
        } else {
            0
        };
        let n_frames = n_frames_with_last.saturating_sub(1);
        if n_frames == 0 {
            return Err(VoiceError::EmptyAudio);
        }

        let mut power = vec![0.0f32; QWEN3_N_FREQ_BINS * n_frames];
        let mut windowed = [0.0f32; QWEN3_N_FFT];
        let mut frame_power = [0.0f32; QWEN3_N_FREQ_BINS];

        for frame_idx in 0..n_frames {
            let start = frame_idx * QWEN3_HOP_LENGTH;
            for j in 0..QWEN3_N_FFT {
                windowed[j] = padded_signal[start + j] * self.window[j];
            }
            fft_400_real_power(&windowed, &mut frame_power);
            for f in 0..QWEN3_N_FREQ_BINS {
                power[f * n_frames + frame_idx] = frame_power[f];
            }
        }

        let mut mel_spec = vec![0.0f32; self.num_mel_bins * n_frames];
        for m in 0..self.num_mel_bins {
            let filter_row = &self.mel_filters[m * QWEN3_N_FREQ_BINS..(m + 1) * QWEN3_N_FREQ_BINS];
            let out_row = &mut mel_spec[m * n_frames..(m + 1) * n_frames];
            for (f, &w) in filter_row.iter().enumerate() {
                if w == 0.0 {
                    continue;
                }
                let power_row = &power[f * n_frames..(f + 1) * n_frames];
                for (t, &p) in power_row.iter().enumerate() {
                    out_row[t] += w * p;
                }
            }
        }

        let log10_factor = 1.0f32 / 10.0f32.ln();
        let mut max_val = f32::NEG_INFINITY;
        for v in &mut mel_spec {
            *v = v.max(1e-10f32).ln() * log10_factor;
            if *v > max_val {
                max_val = *v;
            }
        }

        let min_val = max_val - 8.0;
        for v in &mut mel_spec {
            *v = (v.max(min_val) + 4.0) / 4.0;
        }

        Ok((mel_spec, self.num_mel_bins, n_frames))
    }
}
