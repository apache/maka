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

#[cfg(target_os = "macos")]
pub use macos::{Capture, Output, microphones};

#[cfg(target_os = "macos")]
mod macos {
    use std::{
        ffi::{CStr, CString, c_char, c_void},
        ptr::{self, NonNull},
    };

    use bytes::Bytes;

    use crate::{MediaFrame, MediaKind, Microphone};

    unsafe extern "C" {
        fn maka_room_microphones(
            context: *mut c_void,
            visit: extern "C" fn(*mut c_void, *const c_char, *const c_char),
        );
        fn maka_room_capture_start(
            video: bool,
            id: *const c_char,
            context: *mut c_void,
            emit: extern "C" fn(*mut c_void, *const u8, usize, u32, u32),
            release: extern "C" fn(*mut c_void),
            error: *mut *mut c_char,
        ) -> *mut c_void;
        fn maka_room_capture_stop(handle: *mut c_void);
        fn maka_room_output_start(error: *mut *mut c_char) -> *mut c_void;
        fn maka_room_output_play(handle: *mut c_void, pcm: *const i16, count: usize);
        fn maka_room_output_stop(handle: *mut c_void);
        fn free(ptr: *mut c_void);
    }

    pub fn microphones() -> Result<Vec<Microphone>, String> {
        extern "C" fn visit(context: *mut c_void, id: *const c_char, name: *const c_char) {
            // SAFETY: Swift visits synchronously with two borrowed, NUL-terminated UTF-8 strings.
            unsafe {
                (*context.cast::<Vec<Microphone>>()).push(Microphone {
                    id: CStr::from_ptr(id).to_str().unwrap().to_owned(),
                    name: CStr::from_ptr(name).to_str().unwrap().to_owned(),
                });
            }
        }
        let mut devices = Vec::new();
        // SAFETY: The exclusive borrow lasts until the last synchronous visit.
        unsafe { maka_room_microphones(ptr::from_mut(&mut devices).cast(), visit) };
        Ok(devices)
    }

    fn start(
        make: impl FnOnce(*mut *mut c_char) -> *mut c_void,
    ) -> Result<NonNull<c_void>, String> {
        let mut error = ptr::null_mut();
        NonNull::new(make(&mut error)).ok_or_else(|| {
            // SAFETY: On failure both Swift constructors transfer a strdup of the error.
            unsafe {
                let message = CStr::from_ptr(error).to_str().unwrap().to_owned();
                free(error.cast());
                message
            }
        })
    }

    pub struct Capture(NonNull<c_void>);

    // SAFETY: AVFoundation delivers callbacks on its own queue. Only the owner can stop the session.
    unsafe impl Send for Capture {}

    impl Capture {
        pub fn start<F>(kind: MediaKind, device_id: Option<&str>, emit: F) -> Result<Self, String>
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
                // SAFETY: Swift holds the boxed closure and immutable frame bytes through this call.
                let (emit, bytes) = unsafe {
                    (
                        &*context.cast::<F>(),
                        Bytes::copy_from_slice(std::slice::from_raw_parts(data, len)),
                    )
                };
                emit(if width == 0 {
                    MediaFrame::Pcm(bytes)
                } else {
                    MediaFrame::Rgba {
                        width,
                        height,
                        rgba: bytes,
                    }
                });
            }
            extern "C" fn release<F>(context: *mut c_void) {
                // SAFETY: The Swift delegate releases the box once, after its final callback.
                unsafe { drop(Box::from_raw(context.cast::<F>())) }
            }

            let id = device_id
                .map(CString::new)
                .transpose()
                .map_err(|e| e.to_string())?;
            // SAFETY: Swift borrows id during start and owns the box even when startup fails.
            start(|error| unsafe {
                maka_room_capture_start(
                    matches!(kind, MediaKind::Video),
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

    impl Capture {
        pub fn stop(self) {
            drop(self);
        }
    }

    impl Drop for Capture {
        fn drop(&mut self) {
            // SAFETY: Consumes the sole retained handle returned by capture_start.
            unsafe { maka_room_capture_stop(self.0.as_ptr()) }
        }
    }

    pub struct Output(NonNull<c_void>);

    // SAFETY: AVAudioEngine and its player can be driven and stopped from any owning thread.
    unsafe impl Send for Output {}

    impl Output {
        pub fn start() -> Result<Self, String> {
            // SAFETY: start lends a writable error slot for the duration of construction.
            start(|error| unsafe { maka_room_output_start(error) }).map(Self)
        }

        pub fn play(&self, pcm: &[i16]) {
            if !pcm.is_empty() {
                // SAFETY: The live player copies the samples before the slice borrow ends.
                unsafe { maka_room_output_play(self.0.as_ptr(), pcm.as_ptr(), pcm.len()) }
            }
        }
    }

    impl Drop for Output {
        fn drop(&mut self) {
            // SAFETY: Consumes the sole retained handle returned by output_start.
            unsafe { maka_room_output_stop(self.0.as_ptr()) }
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub use unsupported::{Capture, Output, microphones};

#[cfg(not(target_os = "macos"))]
mod unsupported {
    use crate::{MediaFrame, MediaKind, Microphone};

    const UNSUPPORTED: &str = "Unsupported: Room media devices require macOS";

    pub fn microphones() -> Result<Vec<Microphone>, String> {
        Err(UNSUPPORTED.into())
    }

    pub enum Capture {}

    impl Capture {
        pub fn stop(self) {
            match self {}
        }

        pub fn start(
            _kind: MediaKind,
            _device_id: Option<&str>,
            _emit: impl Fn(MediaFrame) + Send + Sync + 'static,
        ) -> Result<Self, String> {
            Err(UNSUPPORTED.into())
        }
    }

    pub enum Output {}

    impl Output {
        pub fn start() -> Result<Self, String> {
            Err(UNSUPPORTED.into())
        }

        pub fn play(&self, _pcm: &[i16]) {
            match *self {}
        }
    }
}
