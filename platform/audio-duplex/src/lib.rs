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

mod playout;
pub use playout::*;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as native;
#[cfg(windows)]
mod wasapi;
#[cfg(windows)]
use wasapi as native;
#[cfg(not(any(windows, target_os = "macos")))]
mod native {
    use super::Microphone;
    const UNSUPPORTED: &str = "Duplex audio requires macOS or Windows";
    pub fn microphones() -> Result<Vec<Microphone>, String> {
        Err(UNSUPPORTED.into())
    }
    pub fn default_input(_: bool) -> Result<String, String> {
        Err(UNSUPPORTED.into())
    }
    pub struct Device;
    impl Device {
        pub fn open(_: &super::Routes) -> Result<Self, String> {
            Err(UNSUPPORTED.into())
        }
    }
    pub enum Wake {}
    impl Wake {
        pub fn new() -> Result<Self, String> {
            Err(UNSUPPORTED.into())
        }
        pub fn wait(&self) -> Result<(), String> {
            match *self {}
        }
        pub fn signal(&self) {
            match *self {}
        }
    }
}
pub use native::microphones;

use std::{
    ptr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicI16, AtomicPtr, AtomicU64, AtomicUsize, Ordering::*},
    },
    thread,
};

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Microphone {
    pub id: String,
    pub name: String,
}

const DEVICE_RATE: usize = 48_000;
const DEVICE_FRAME: u64 = (DEVICE_RATE / 50) as u64;
const DECIMATION: usize = DEVICE_RATE / SAMPLE_RATE;
pub const SAMPLE_RATE: usize = 16_000;
pub const FRAME_SAMPLES: usize = SAMPLE_RATE / 50;
pub type Frame = [i16; FRAME_SAMPLES];

struct Ring {
    head: AtomicU64,
    tail: AtomicU64,
    data: Box<[AtomicI16]>,
}
impl Ring {
    fn new(len: usize) -> Self {
        Self {
            head: AtomicU64::new(0),
            tail: AtomicU64::new(0),
            data: (0..len).map(|_| AtomicI16::new(0)).collect(),
        }
    }
    fn at(&self, index: u64) -> &AtomicI16 {
        &self.data[index as usize % self.data.len()]
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct CapturePosition(u64);

struct Input {
    captured: AtomicU64,
    ring: Ring,
    wake: native::Wake,
    stopped: AtomicBool,
    failed: AtomicBool,
}
impl Input {
    fn new() -> Result<Self, String> {
        Ok(Self {
            captured: AtomicU64::new(0),
            ring: Ring::new(DEVICE_RATE),
            wake: native::Wake::new()?,
            stopped: AtomicBool::new(false),
            failed: AtomicBool::new(false),
        })
    }

    fn fail(&self) {
        self.failed.store(true, Release);
        self.wake.signal();
    }

    #[cfg(any(target_os = "macos", windows))]
    fn capture(&self, samples: &[f32]) {
        if self.stopped.load(Acquire) {
            return;
        }
        let mut tail = self.ring.tail.load(Relaxed);
        if tail + samples.len() as u64 - self.ring.head.load(Acquire) > self.ring.data.len() as u64
        {
            self.fail();
            return;
        }
        self.captured.store(tail + samples.len() as u64, Release);
        let before = tail;
        for &value in samples {
            self.ring
                .at(tail)
                .store((value * 32768.).round() as i16, Relaxed);
            tail += 1;
        }
        self.ring.tail.store(tail, Release);
        if tail / DEVICE_FRAME != before / DEVICE_FRAME {
            self.wake.signal();
        }
    }

    fn run(
        &self,
        mut emit: impl FnMut(CapturePosition, &Frame) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut head = 0;
        loop {
            self.wake.wait()?;
            if self.failed.load(Acquire) {
                return Err("Microphone failed or subscriber overran its buffer".into());
            }
            let stopped = self.stopped.load(Acquire);
            let tail = self.ring.tail.load(Acquire);
            while tail - head >= DEVICE_FRAME {
                let mut frame = [0; FRAME_SAMPLES];
                for value in &mut frame {
                    let mut sum = 0;
                    for _ in 0..DECIMATION {
                        sum += self.ring.at(head).load(Relaxed) as i32;
                        head += 1;
                    }
                    *value = (sum / DECIMATION as i32) as i16;
                }
                self.ring.head.store(head, Release);
                emit(CapturePosition(head - DEVICE_FRAME), &frame)?;
            }
            if stopped {
                return Ok(());
            }
        }
    }
}

pub struct Subscription {
    input: Arc<Input>,
    worker: Option<thread::JoinHandle<Result<(), String>>>,
}
impl Subscription {
    pub fn start(
        id: Option<&str>,
        emit: impl FnMut(CapturePosition, &Frame) -> Result<(), String> + Send + 'static,
        closed: impl FnOnce(&Result<(), String>) + Send + 'static,
    ) -> Result<Self, String> {
        #[cfg(target_os = "macos")]
        macos::authorize()?;
        let input = Arc::new(Input::new()?);
        change_routes(|routes| {
            let id = match id.filter(|s| !s.is_empty()) {
                Some(uid) => uid.to_owned(),
                None => native::default_input(!routes.outputs.is_empty())?,
            };
            if routes
                .microphone
                .as_ref()
                .is_some_and(|active| active != &id)
            {
                return Err("Another microphone is active".into());
            }
            routes.microphone = Some(id);
            routes.inputs.push(input.clone());
            Ok(())
        })?;
        let reader = input.clone();
        let worker = thread::spawn(move || {
            let result = reader.run(emit);
            let detached = change_routes(|routes| {
                routes.inputs.retain(|i| !Arc::ptr_eq(i, &reader));
                if routes.inputs.is_empty() {
                    routes.microphone = None;
                }
                Ok(())
            });
            let result = result.and(detached);
            closed(&result);
            result
        });
        Ok(Self {
            input,
            worker: Some(worker),
        })
    }

    pub fn position(&self) -> CapturePosition {
        CapturePosition(self.input.captured.load(Acquire))
    }

    pub fn failed(&self) -> bool {
        self.input.failed.load(Acquire)
            || self
                .worker
                .as_ref()
                .is_some_and(thread::JoinHandle::is_finished)
    }

    pub fn stop(mut self) -> Result<(), String> {
        let worker = self.worker.take().unwrap();
        drop(self);
        worker.join().map_err(|_| "Audio subscriber panicked")?
    }
}
impl Drop for Subscription {
    fn drop(&mut self) {
        self.input.stopped.store(true, Release);
        self.input.wake.signal();
    }
}

#[derive(Default, Clone)]
struct Routes {
    microphone: Option<String>,
    inputs: Vec<Arc<Input>>,
    outputs: Vec<Arc<Speaker>>,
}

static DEVICE: Mutex<Option<native::Device>> = Mutex::new(None);
static ROUTES: AtomicPtr<Routes> = AtomicPtr::new(ptr::null_mut());
static READERS: AtomicUsize = AtomicUsize::new(0);

fn with_routes<T>(f: impl FnOnce(&Routes) -> T) -> T {
    READERS.fetch_add(1, SeqCst);
    // SAFETY: writers retire the immutable snapshot only after all pre-swap readers leave.
    let result = match unsafe { ROUTES.load(SeqCst).as_ref() } {
        Some(routes) => f(routes),
        None => f(&Routes::default()),
    };
    READERS.fetch_sub(1, SeqCst);
    result
}

fn publish(routes: Routes) {
    let old = ROUTES.swap(Box::into_raw(Box::new(routes)), SeqCst);
    if !old.is_null() {
        while READERS.load(SeqCst) != 0 {
            thread::yield_now();
        }
        // SAFETY: only the control thread reclaims snapshots, after the last callback.
        unsafe {
            drop(Box::from_raw(old));
        }
    }
}

// WASAPI can fail after reporting Start but before its first routes become visible.
#[cfg(any(windows, all(test, target_os = "macos")))]
fn publish_worker(next: Routes, failed: &AtomicBool) -> bool {
    publish(next);
    if failed.load(Acquire) {
        device_failed();
        return false;
    }
    true
}

fn change_routes(edit: impl FnOnce(&mut Routes) -> Result<(), String>) -> Result<(), String> {
    let mut device = DEVICE.lock().unwrap();
    // SAFETY: DEVICE serializes all replacements. No callback mutates the snapshot.
    let empty = Routes::default();
    let old = unsafe { ROUTES.load(SeqCst).as_ref() }.unwrap_or(&empty);
    let mut next = old.clone();
    edit(&mut next)?;
    let adding = next.inputs.len() > old.inputs.len() || next.outputs.len() > old.outputs.len();
    #[cfg(windows)]
    if device
        .as_ref()
        .is_some_and(|worker| worker.failed.load(Acquire))
    {
        device.take();
    }
    if (next.inputs.is_empty() && next.outputs.is_empty()) || (device.is_none() && !adding) {
        device.take();
    } else if device.is_none()
        || old.microphone != next.microphone
        || (cfg!(windows) && old.outputs.is_empty() != next.outputs.is_empty())
    {
        let had_device = device.take().is_some();
        match native::Device::open(&next) {
            Ok(started) => *device = Some(started),
            Err(error) => {
                if !adding {
                    publish(next);
                    device_failed();
                } else if had_device {
                    // A rejected addition must leave the existing sessions running.
                    *device = Some(native::Device::open(old).map_err(|cause| {
                        device_failed();
                        format!("{error}. Could not restore audio: {cause}")
                    })?);
                }
                return Err(error);
            }
        }
    }
    #[cfg(windows)]
    if let Some(worker) = device.as_ref() {
        if !publish_worker(next, &worker.failed) {
            device.take();
        }
        return Ok(());
    }
    publish(next);
    Ok(())
}

fn device_failed() {
    with_routes(|routes| {
        for input in &routes.inputs {
            input.fail();
        }
        for speaker in &routes.outputs {
            speaker.fail();
        }
    })
}
#[cfg(any(target_os = "macos", windows))]
fn capture(samples: &[f32]) {
    with_routes(|routes| {
        for input in &routes.inputs {
            input.capture(samples);
        }
    })
}
#[cfg(any(target_os = "macos", windows))]
fn render<E>(
    samples: &mut [f32],
    delay: usize,
    release: impl FnOnce() -> Result<(), E>,
) -> Result<(), E> {
    let at = std::time::Instant::now();
    samples.fill(0.);
    with_routes(|routes| {
        for speaker in &routes.outputs {
            speaker.mix(samples);
        }
        for sample in samples {
            *sample = sample.clamp(-1., 1.);
        }
        release()?;
        for speaker in &routes.outputs {
            speaker.submit(at, delay);
        }
        Ok(())
    })
}

#[cfg(all(test, any(target_os = "macos", windows)))]
#[test]
fn unmute_excludes_buffered_frames_and_the_partial_frame_crossing_the_watermark() {
    let input = Arc::new(Input::new().unwrap());
    let subscription = Subscription {
        input: input.clone(),
        worker: None,
    };
    input.capture(&[0.5; 1440]);
    let unmute = subscription.position();
    input.capture(&[-0.25; 1440]);
    drop(subscription);
    let mut audible = Vec::new();
    input
        .run(|at, pcm| {
            if at >= unmute {
                audible.push(*pcm);
            }
            Ok(())
        })
        .unwrap();
    assert_eq!(audible, vec![[-8192; 320]]);
}

#[cfg(all(test, any(target_os = "macos", windows)))]
#[test]
fn first_buffer_failure_before_publication_wakes_the_new_subscriber() {
    let _control = DEVICE.lock().unwrap();
    let input = Arc::new(Input::new().unwrap());
    let next = Routes {
        inputs: vec![input.clone()],
        ..Routes::default()
    };
    let failed = AtomicBool::new(false);
    failed.store(true, Release);
    device_failed();
    let reusable = publish_worker(next, &failed);
    publish(Routes::default());
    assert!(!reusable);
    assert!(input.failed.load(Acquire));
    assert!(input.run(|_, _| panic!("unexpected PCM")).is_err());
}
