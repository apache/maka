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

use crate::{MediaFrame, MediaKind};
use bytes::Bytes;
use maka_audio_duplex::{CapturePosition, Subscription};
#[cfg(target_os = "macos")]
use std::time::Instant;

#[derive(Clone, Copy)]
pub enum Position {
    Audio(CapturePosition),
    #[cfg(target_os = "macos")]
    Video(Instant),
}

impl Position {
    pub fn accepts(self, at: Self) -> bool {
        match (self, at) {
            (Self::Audio(start), Self::Audio(frame)) => frame >= start,
            #[cfg(target_os = "macos")]
            (Self::Video(start), Self::Video(frame)) => frame >= start,
            #[cfg(target_os = "macos")]
            _ => false,
        }
    }
}
pub use maka_audio_duplex::microphones;

pub enum Capture {
    Audio(Subscription),
    #[cfg(target_os = "macos")]
    Video(macos::Video),
}

impl Capture {
    pub fn start(
        kind: MediaKind,
        device_id: Option<&str>,
        emit: impl Fn(Position, MediaFrame) + Send + Sync + 'static,
        failed: impl FnOnce() + Send + 'static,
    ) -> Result<Self, String> {
        match kind {
            MediaKind::Audio => Subscription::start(
                device_id,
                move |at, frame| {
                    let mut bytes = [0; crate::PCM_SAMPLES * 2];
                    for (dst, value) in bytes.as_chunks_mut::<2>().0.iter_mut().zip(frame) {
                        *dst = value.to_le_bytes();
                    }
                    emit(
                        Position::Audio(at),
                        MediaFrame::Pcm(Bytes::copy_from_slice(&bytes)),
                    );
                    Ok(())
                },
                move |result| {
                    if result.is_err() {
                        failed();
                    }
                },
            )
            .map(Self::Audio),
            #[cfg(target_os = "macos")]
            MediaKind::Video => macos::Video::start(device_id, move |frame| {
                emit(Position::Video(Instant::now()), frame)
            })
            .map(Self::Video),
            #[cfg(not(target_os = "macos"))]
            MediaKind::Video => Err("Room video capture requires macOS".into()),
        }
    }

    pub fn position(&self) -> Position {
        match self {
            Self::Audio(input) => Position::Audio(input.position()),
            #[cfg(target_os = "macos")]
            Self::Video(_) => Position::Video(Instant::now()),
        }
    }

    pub fn stop(self) {
        match self {
            Self::Audio(input) => {
                if let Err(error) = input.stop() {
                    log::error!("{error}");
                }
            }
            #[cfg(target_os = "macos")]
            Self::Video(video) => drop(video),
        }
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::{
        ffi::{CStr, CString, c_char, c_void},
        ptr::{self, NonNull},
    };

    use bytes::Bytes;

    use crate::MediaFrame;

    unsafe extern "C" {
        fn maka_room_capture_start(
            id: *const c_char,
            context: *mut c_void,
            emit: extern "C" fn(*mut c_void, *const u8, usize, u32, u32),
            release: extern "C" fn(*mut c_void),
            error: *mut *mut c_char,
        ) -> *mut c_void;
        fn maka_room_capture_stop(handle: *mut c_void);
        fn free(ptr: *mut c_void);
    }

    pub(super) fn start(
        make: impl FnOnce(*mut *mut c_char) -> *mut c_void,
    ) -> Result<NonNull<c_void>, String> {
        let mut error = ptr::null_mut();
        NonNull::new(make(&mut error)).ok_or_else(|| {
            if error.is_null() {
                return "Failed to initialize media device".to_owned();
            }
            // SAFETY: Non-null error pointers come from Objective-C strdup and are owned by us.
            unsafe {
                let message = CStr::from_ptr(error).to_str().unwrap().to_owned();
                free(error.cast());
                message
            }
        })
    }

    pub struct Video(NonNull<c_void>);

    // SAFETY: AVFoundation delivers callbacks on its own queue. Only the owner can stop the session.
    unsafe impl Send for Video {}

    impl Video {
        pub fn start<F>(device_id: Option<&str>, emit: F) -> Result<Self, String>
        where
            F: Fn(MediaFrame) + Send + Sync + 'static,
        {
            extern "C" fn frame<F: Fn(MediaFrame)>(
                context: *mut c_void,
                data: *const u8,
                len: usize,
                width: u32,
                height: u32,
            ) {
                // SAFETY: Objective-C holds the boxed closure and immutable frame bytes through this call.
                let (emit, bytes) = unsafe {
                    (
                        &*context.cast::<F>(),
                        Bytes::copy_from_slice(std::slice::from_raw_parts(data, len)),
                    )
                };
                emit(MediaFrame::Rgba {
                    width,
                    height,
                    rgba: bytes,
                });
            }
            extern "C" fn release<F>(context: *mut c_void) {
                // SAFETY: The Objective-C delegate releases the box once, after its final callback.
                unsafe { drop(Box::from_raw(context.cast::<F>())) }
            }

            let id = device_id
                .map(CString::new)
                .transpose()
                .map_err(|e| e.to_string())?;
            // SAFETY: Objective-C borrows id during start and owns the box even when startup fails.
            start(|error| unsafe {
                maka_room_capture_start(
                    id.as_ref().map_or(ptr::null(), |id| id.as_ptr()),
                    Box::into_raw(Box::new(emit)).cast(),
                    frame::<F>,
                    release::<F>,
                    error,
                )
            })
            .map(Self)
        }
    }

    impl Drop for Video {
        fn drop(&mut self) {
            // SAFETY: Consumes the sole retained handle returned by capture_start.
            unsafe { maka_room_capture_stop(self.0.as_ptr()) }
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use super::*;
    use crate::{MediaKind, PCM_SAMPLES};

    struct DropCounter(Arc<AtomicUsize>);

    impl Drop for DropCounter {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn microphones_returns_valid_utf8_entries() {
        let mics = microphones().expect("microphone enumeration should succeed on macOS");
        for mic in mics {
            assert!(!mic.id.is_empty(), "device id should be non-empty");
            assert!(!mic.name.is_empty(), "device name should be non-empty");
        }
    }

    #[test]
    fn capture_start_without_usage_description_errors_and_releases_closure_once() {
        for (kind, key) in [
            (MediaKind::Audio, "NSMicrophoneUsageDescription"),
            (MediaKind::Video, "NSCameraUsageDescription"),
        ] {
            let drops = Arc::new(AtomicUsize::new(0));
            let guard = DropCounter(Arc::clone(&drops));
            let result = Capture::start(
                kind,
                None,
                move |_, _frame| {
                    let _ = &guard;
                },
                || panic!("capture never started"),
            );
            let err = result
                .err()
                .expect("test binary without Info.plist usage key must fail capture start");
            assert_eq!(err, format!("Maka.app requires {key} to start capture"));
            assert_eq!(
                drops.load(Ordering::SeqCst),
                1,
                "closure context must be released exactly once on startup failure"
            );
        }
    }

    #[test]
    fn capture_start_rejects_interior_nul_device_id_and_drops_closure() {
        let drops = Arc::new(AtomicUsize::new(0));
        let guard = DropCounter(Arc::clone(&drops));
        let result = Capture::start(
            MediaKind::Audio,
            Some("bad\0id"),
            move |_, _frame| {
                let _ = &guard;
            },
            || panic!("capture never started"),
        );
        assert!(result.is_err());
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn start_handles_null_error_pointer_without_ub() {
        let err = macos::start(|_| std::ptr::null_mut()).unwrap_err();
        assert_eq!(err, "Failed to initialize media device");
    }

    #[test]
    fn output_lifecycle_and_backpressure_do_not_crash() {
        match crate::client::room_output() {
            Ok(mut output) => {
                output.push(&[]).unwrap();
                let silence = [0i16; PCM_SAMPLES];
                // Exceed the 5-buffer playback slot budget to exercise backpressure drops.
                for _ in 0..8 {
                    if output.queued_samples() <= PCM_SAMPLES * 4 {
                        output.push(&silence).unwrap();
                    }
                }
                drop(output);
            }
            Err(err) => {
                assert!(
                    !err.is_empty(),
                    "failed output startup must return an error message"
                );
            }
        }
    }
}
