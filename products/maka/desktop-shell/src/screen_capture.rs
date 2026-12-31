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

use maka_room_media::MediaFrame;
use std::{
    num::NonZeroU32,
    sync::{Arc, Mutex, TryLockError},
    time::{Duration, Instant},
};

#[cfg(target_os = "macos")]
#[path = "screen_capture/macos.rs"]
mod platform;
#[cfg(target_os = "macos")]
pub use platform::screenshot_request;
#[cfg(windows)]
#[path = "screen_capture/windows.rs"]
mod platform;

#[cfg(any(windows, test))]
mod pending {
    use std::sync::{Condvar, Mutex};
    use std::time::Instant;

    enum Slot<T> {
        Empty,
        Ready(T),
        Closed,
    }

    pub(super) struct Pending<T> {
        slot: Mutex<Slot<T>>,
        wake: Condvar,
    }

    impl<T> Pending<T> {
        pub(super) fn new() -> Self {
            Self {
                slot: Mutex::new(Slot::Empty),
                wake: Condvar::new(),
            }
        }

        pub(super) fn replace(&self, frame: T) {
            let mut slot = self.slot.lock().unwrap();
            if matches!(*slot, Slot::Closed) {
                return;
            }
            let old = std::mem::replace(&mut *slot, Slot::Ready(frame));
            drop(slot);
            if matches!(old, Slot::Empty) {
                self.wake.notify_one();
            }
        }

        pub(super) fn next(&self, due: Instant) -> Option<T> {
            let mut slot = self.slot.lock().unwrap();
            loop {
                match *slot {
                    Slot::Closed => return None,
                    Slot::Empty => slot = self.wake.wait(slot).unwrap(),
                    Slot::Ready(_) => {
                        let delay = due.saturating_duration_since(Instant::now());
                        if delay.is_zero() {
                            let Slot::Ready(frame) = std::mem::replace(&mut *slot, Slot::Empty)
                            else {
                                unreachable!()
                            };
                            return Some(frame);
                        }
                        slot = self.wake.wait_timeout(slot, delay).unwrap().0;
                    }
                }
            }
        }

        pub(super) fn close(&self) {
            let old = std::mem::replace(&mut *self.slot.lock().unwrap(), Slot::Closed);
            self.wake.notify_one();
            drop(old);
        }
    }
}

const INTERVAL: Duration = Duration::from_millis(500);

pub struct ScreenConfig {
    pub max_edge: NonZeroU32,
    pub exclude_windows: Vec<usize>,
}

impl Default for ScreenConfig {
    fn default() -> Self {
        Self {
            max_edge: NonZeroU32::new(1280).unwrap(),
            exclude_windows: Vec::new(),
        }
    }
}

pub struct ScreenCapture {
    stream: Option<platform::Stream>,
    latest: Latest,
}

impl ScreenCapture {
    pub fn start(config: ScreenConfig) -> Result<Self, String> {
        let latest = Latest::default();
        let stream = platform::Stream::start(config, latest.clone())?;
        Ok(Self {
            stream: Some(stream),
            latest,
        })
    }

    pub fn take_latest(&self) -> Result<Option<MediaFrame>, String> {
        self.latest.take()
    }

    pub fn stop(mut self) -> Result<(), String> {
        self.stream.take().unwrap().stop()
    }
}

impl Drop for ScreenCapture {
    fn drop(&mut self) {
        if let Some(stream) = self.stream.take()
            && let Err(error) = stream.stop()
        {
            eprintln!("Screen capture shutdown failed: {error}");
        }
    }
}

#[derive(Clone, Default)]
struct Latest(Arc<Mutex<Option<Result<MediaFrame, String>>>>);

impl Latest {
    fn publish(&self, next: Result<MediaFrame, String>) {
        let mut slot = self.0.lock().unwrap();
        if !matches!(*slot, Some(Err(_))) {
            *slot = Some(next);
        }
    }

    fn take(&self) -> Result<Option<MediaFrame>, String> {
        match self.0.try_lock() {
            Ok(mut slot) => match &*slot {
                Some(Err(error)) => Err(error.clone()),
                _ => slot.take().transpose(),
            },
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Poisoned(error)) => panic!("{error}"),
        }
    }
}

fn dimensions(width: usize, height: usize, edge: NonZeroU32) -> (usize, usize) {
    let longest = width.max(height);
    let scale = |x: usize| (x * longest.min(edge.get() as usize)).div_ceil(longest);
    (scale(width), scale(height))
}

// SAFETY: the caller holds a read lock on a single BGRA plane for the lifetime
// of the returned slice. The OS supplies the row pitch and allocation.
unsafe fn mapped_pixels(
    _guard: &impl Sized,
    base: *const u8,
    stride: usize,
    (width, height): (usize, usize),
) -> Result<&[u8], String> {
    if base.is_null() || width == 0 || height == 0 || width > stride / 4 {
        return Err(format!(
            "Invalid BGRA mapping: {width}x{height}, stride {stride}, null={}",
            base.is_null()
        ));
    }
    let len = stride
        .checked_mul(height - 1)
        .and_then(|n| n.checked_add(width * 4))
        .filter(|&n| n <= isize::MAX as usize)
        .ok_or("BGRA mapping exceeds address space")?;
    // SAFETY: validated layout and extent under the caller's mapping guard.
    Ok(unsafe { std::slice::from_raw_parts(base, len) })
}

#[derive(Default)]
struct Changes {
    previous: Vec<[u8; 3]>,
    last: Option<(Instant, (f64, f64))>,
}

impl Changes {
    fn frame(
        &mut self,
        bgra: &[u8],
        stride: usize,
        size: (usize, usize),
        output: (usize, usize),
        cursor: (f64, f64),
        now: Instant,
    ) -> Option<MediaFrame> {
        let (width, height) = output;
        let pixel = |x: usize, y: usize| {
            let offset = (y * size.1 / height) * stride + (x * size.0 / width) * 4;
            let p = &bgra[offset..offset + 4];
            [p[2], p[1], p[0]]
        };
        let sample: Vec<_> = (0..height)
            .step_by(8)
            .flat_map(|y| (0..width).step_by(8).map(move |x| pixel(x, y)))
            .collect();
        if let Some((last, position)) = self.last
            && cursor == position
            && now.duration_since(last) < Duration::from_secs(15)
            && self.previous.len() == sample.len()
        {
            let noise = sample.len() / 1000;
            let changed = sample
                .iter()
                .zip(&self.previous)
                .filter(|(a, b)| (0..3).any(|c| a[c].abs_diff(b[c]) > 12))
                .take(noise + 1)
                .count();
            if changed <= noise {
                return None;
            }
        }
        self.previous = sample;
        self.last = Some((now, cursor));
        let mut rgba = Vec::with_capacity(width * height * 4);
        for y in 0..height {
            for x in 0..width {
                let [r, g, b] = pixel(x, y);
                rgba.extend_from_slice(&[r, g, b, 255]);
            }
        }
        Some(MediaFrame::Rgba {
            width: width as u32,
            height: height as u32,
            rgba: rgba.into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_frames_are_suppressed_relative_to_last_publication() {
        let mut changes = Changes::default();
        let t = Instant::now();
        let frame = |red| MediaFrame::Rgba {
            width: 1,
            height: 1,
            rgba: vec![red, 2, 1, 255].into(),
        };
        let mut send = |red, seconds| {
            changes.frame(
                &[1, 2, red, 255],
                4,
                (1, 1),
                (1, 1),
                (0., 0.),
                t + Duration::from_secs(seconds),
            )
        };
        assert_eq!(send(10, 0), Some(frame(10)));
        assert_eq!(send(10, 1), None);
        assert_eq!(send(17, 2), None);
        assert_eq!(send(24, 3), Some(frame(24)));
        assert_eq!(send(24, 17), None);
        assert_eq!(send(24, 18), Some(frame(24)));
    }

    #[test]
    fn cursor_motion_publishes_below_the_visual_noise_threshold() {
        let mut changes = Changes::default();
        let mut pixels = vec![0; 1280 * 720 * 4];
        let t = Instant::now();
        let mut send = |pixels: &[u8], cursor, seconds| {
            changes.frame(
                pixels,
                1280 * 4,
                (1280, 720),
                (1280, 720),
                cursor,
                t + Duration::from_secs(seconds),
            )
        };
        assert!(send(&pixels, (0., 0.), 0).is_some());
        pixels[8 * 4] = 255;
        assert!(send(&pixels, (0., 0.), 1).is_none());
        assert!(send(&pixels, (8., 0.), 2).is_some());
        assert!(send(&pixels, (8., 0.), 3).is_none());
    }

    #[test]
    fn last_change_inside_a_rate_limit_window_survives_silence() {
        let frames = Arc::new(pending::Pending::new());
        frames.replace(1);
        assert_eq!(frames.next(Instant::now()), Some(1));
        let due = Instant::now() + INTERVAL;
        frames.replace(2);
        let reader = frames.clone();
        let worker = std::thread::spawn(move || reader.next(due));
        frames.replace(3);
        assert_eq!(worker.join().unwrap(), Some(3));
        assert!(Instant::now() >= due);
        frames.replace(4);
        frames.close();
        assert_eq!(frames.next(Instant::now()), None);
    }

    #[test]
    fn invalid_native_mappings_fail_before_readback() {
        let row = [0u8; 8];
        // SAFETY: a null base and invalid extents are rejected without a dereference.
        unsafe {
            assert!(mapped_pixels(&row, std::ptr::null(), 8, (2, 1)).is_err());
            assert!(mapped_pixels(&row, row.as_ptr(), 8, (0, 1)).is_err());
            assert!(mapped_pixels(&row, row.as_ptr(), 8, (2, 0)).is_err());
            assert!(mapped_pixels(&row, row.as_ptr(), 7, (2, 1)).is_err());
            assert!(mapped_pixels(&row, row.as_ptr(), usize::MAX, (2, 2)).is_err());
            assert_eq!(mapped_pixels(&row, row.as_ptr(), 8, (2, 1)).unwrap(), row);
        }
    }

    #[test]
    fn slow_consumer_gets_only_latest_frame_and_terminal_failure() {
        let slot = Latest::default();
        let mut changes = Changes::default();
        let output = dimensions(4, 4, NonZeroU32::new(2).unwrap());
        for red in [0, 80, 170] {
            let mut padded = [0; 96];
            padded[2] = red;
            padded[8] = 42;
            padded[50] = 38;
            padded[57] = 65;
            slot.publish(Ok(changes
                .frame(&padded, 24, (4, 4), output, (0., 0.), Instant::now())
                .unwrap()));
        }
        assert_eq!(
            slot.take().unwrap(),
            Some(MediaFrame::Rgba {
                width: 2,
                height: 2,
                rgba: vec![170, 0, 0, 255, 0, 0, 42, 255, 38, 0, 0, 255, 0, 65, 0, 255].into()
            })
        );
        assert_eq!(slot.take().unwrap(), None);
        slot.publish(Err("capture lost".into()));
        assert_eq!(slot.take(), Err("capture lost".into()));
        slot.publish(Ok(MediaFrame::Rgba {
            width: 1,
            height: 1,
            rgba: vec![0, 0, 0, 255].into(),
        }));
        assert_eq!(slot.take(), Err("capture lost".into()));
    }
}
