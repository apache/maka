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

use maka_audio_duplex::SAMPLE_RATE;
#[cfg(any(target_os = "macos", windows))]
use maka_audio_duplex::{Frame, Subscription};
#[cfg(any(target_os = "macos", windows))]
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU32, Ordering},
};
use std::{
    fs::File,
    io::{self, Seek, Write},
};

#[cfg(any(target_os = "macos", windows))]
static DICTATING: AtomicBool = AtomicBool::new(false);

#[cfg(any(target_os = "macos", windows))]
struct Lease;
#[cfg(any(target_os = "macos", windows))]
impl Drop for Lease {
    fn drop(&mut self) {
        DICTATING.store(false, Ordering::Release);
    }
}

#[cfg(any(target_os = "macos", windows))]
pub(super) struct Recording {
    input: Subscription,
    file: File,
    level: Arc<AtomicU32>,
    // Windows must close both file handles before the last TempDir and the mic lease drop.
    _directory: Arc<tempfile::TempDir>,
    _lease: Arc<Lease>,
}
#[cfg(any(target_os = "macos", windows))]
impl Recording {
    pub(super) fn start(
        device: &str,
        directory: Arc<tempfile::TempDir>,
        mut emit: impl FnMut(&Frame) + Send + 'static,
    ) -> Result<Self, String> {
        if DICTATING.swap(true, Ordering::AcqRel) {
            return Err("dictation.error.already_active".into());
        }
        let lease = Arc::new(Lease);
        let path = directory.path().join("speech.wav");
        let mut file = File::create(path).map_err(|e| e.to_string())?;
        file.write_all(&[0; 44]).map_err(|e| e.to_string())?;
        let mut writer = file.try_clone().map_err(|e| e.to_string())?;
        let level = Arc::new(AtomicU32::new(0));
        let meter = level.clone();
        let worker_lease = (directory.clone(), lease.clone());
        let input = Subscription::start(
            Some(device),
            move |_, frame| {
                let mut power = 0.;
                let mut bytes = [0u8; size_of::<Frame>()];
                for (sample, buf) in frame.iter().zip(bytes.as_chunks_mut::<2>().0) {
                    *buf = sample.to_le_bytes();
                    power += (f32::from(*sample) / 32768.).powi(2);
                }
                let db = 10. * (power / frame.len() as f32).log10();
                let value = ((db + 55.) / 55.).clamp(0., 1.);
                meter.store(value.to_bits(), Ordering::Relaxed);
                emit(frame);
                writer.write_all(&bytes).map_err(|e| e.to_string())
            },
            move |_| drop(worker_lease),
        )?;
        Ok(Self {
            input,
            file,
            level,
            _directory: directory,
            _lease: lease,
        })
    }

    pub(super) fn level(&self) -> Result<f64, String> {
        if self.input.failed() {
            return Err("dictation.error.microphone_start_failed".into());
        }
        Ok(f32::from_bits(self.level.load(Ordering::Relaxed)).into())
    }
    pub(super) fn finish(mut self) -> Result<bool, String> {
        self.input.stop()?;
        finalize(&mut self.file).map_err(|e| e.to_string())
    }
}

fn finalize(file: &mut File) -> io::Result<bool> {
    let length = file.metadata()?.len();
    if length == 44 {
        return Ok(false);
    }
    let riff_size = u32::try_from(length - 8)
        .map_err(|_| io::Error::other("Recording exceeds the RIFF size field"))?;
    file.rewind()?;
    let rate = SAMPLE_RATE as u32;
    file.write_all(b"RIFF")?;
    file.write_all(&riff_size.to_le_bytes())?;
    file.write_all(b"WAVEfmt \x10\0\0\0\x01\0\x01\0")?;
    file.write_all(&rate.to_le_bytes())?;
    file.write_all(&(rate * 2).to_le_bytes())?;
    file.write_all(b"\x02\0\x10\0data")?;
    file.write_all(&(riff_size - 36).to_le_bytes())?;
    Ok(true)
}

#[cfg(test)]
#[test]
fn wav_past_two_minutes_round_trips_through_the_local_decoder() {
    use maka_settings_native::dictation::local_asr::decode_wav_to_16khz_mono_pcm16;
    use std::io::Read;
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(&[0; 44]).unwrap();
    assert!(!finalize(&mut file).unwrap());
    file.seek(io::SeekFrom::Start(44 + 120 * 16_000 * 2))
        .unwrap();
    file.write_all(&(-12_345i16).to_le_bytes()).unwrap();
    assert!(finalize(&mut file).unwrap());
    file.rewind().unwrap();
    let mut wav = Vec::new();
    file.read_to_end(&mut wav).unwrap();
    let samples = decode_wav_to_16khz_mono_pcm16(&wav).unwrap();
    assert_eq!(samples.len(), 1_920_001);
    assert_eq!(samples.last(), Some(&-12_345));
}
