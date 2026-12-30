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

use super::Microphone;
use std::{
    ffi::{CStr, CString, c_char, c_void},
    ptr::{self, NonNull},
};

unsafe extern "C" {
    fn maka_duplex_authorize() -> *const c_char;
    fn maka_duplex_open(id: *const c_char, error: *mut *mut c_char) -> *mut c_void;
    fn maka_duplex_default_input() -> *mut c_char;
    fn maka_duplex_close(handle: *mut c_void);
    fn maka_duplex_microphones(
        context: *mut c_void,
        visit: extern "C" fn(*mut c_void, *const c_char, *const c_char),
    ) -> i32;
    fn free(ptr: *mut c_void);
    fn dispatch_semaphore_create(value: isize) -> *mut c_void;
    fn dispatch_semaphore_wait(handle: *mut c_void, timeout: u64) -> isize;
    fn dispatch_semaphore_signal(handle: *mut c_void) -> isize;
    fn dispatch_release(handle: *mut c_void);
}

pub struct Wake(NonNull<c_void>);
// SAFETY: dispatch semaphores allow concurrent signals and waits until the last owner drops.
unsafe impl Send for Wake {}
unsafe impl Sync for Wake {}
impl Wake {
    pub fn new() -> Result<Self, String> {
        // SAFETY: dispatch returns a retained semaphore.
        NonNull::new(unsafe { dispatch_semaphore_create(0) })
            .map(Self)
            .ok_or_else(|| "Semaphore allocation failed".into())
    }
    pub fn wait(&self) -> Result<(), String> {
        // SAFETY: the borrow keeps the semaphore alive across the wait.
        unsafe {
            dispatch_semaphore_wait(self.0.as_ptr(), u64::MAX);
        }
        Ok(())
    }
    pub fn signal(&self) {
        // SAFETY: the callback holds a live snapshot.
        unsafe {
            dispatch_semaphore_signal(self.0.as_ptr());
        }
    }
}
impl Drop for Wake {
    fn drop(&mut self) {
        // SAFETY: balances dispatch_semaphore_create.
        unsafe {
            dispatch_release(self.0.as_ptr());
        }
    }
}

pub fn authorize() -> Result<(), String> {
    // SAFETY: the permission check returns either null or a static error string.
    unsafe {
        let error = maka_duplex_authorize();
        if error.is_null() {
            Ok(())
        } else {
            Err(CStr::from_ptr(error).to_string_lossy().into_owned())
        }
    }
}

pub fn default_input(_: bool) -> Result<String, String> {
    // SAFETY: the Core Audio helper returns an owned copy of the UID.
    unsafe {
        let uid = maka_duplex_default_input();
        if uid.is_null() {
            return Err("dictation.error.no_microphone".into());
        }
        let id = CStr::from_ptr(uid).to_string_lossy().into_owned();
        free(uid.cast());
        Ok(id)
    }
}

pub struct Device(NonNull<c_void>);
// SAFETY: the sole handle can stop the unit on any control thread.
unsafe impl Send for Device {}
impl Device {
    pub fn open(routes: &super::Routes) -> Result<Self, String> {
        let id = routes
            .microphone
            .as_deref()
            .map(CString::new)
            .transpose()
            .map_err(|e| e.to_string())?;
        let mut error = ptr::null_mut();
        // SAFETY: open borrows the UID and writes a malloc-owned error on failure.
        unsafe {
            NonNull::new(maka_duplex_open(
                id.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
                &mut error,
            ))
            .map(Self)
            .ok_or_else(|| {
                let reason = CStr::from_ptr(error).to_string_lossy().into_owned();
                free(error.cast());
                reason
            })
        }
    }
}
impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: close stops callbacks before disposing of the unit.
        unsafe {
            maka_duplex_close(self.0.as_ptr());
        }
    }
}

pub fn microphones() -> Result<Vec<Microphone>, String> {
    extern "C" fn visit(context: *mut c_void, id: *const c_char, name: *const c_char) {
        // SAFETY: synchronous enumeration lends NUL-terminated UTF-8 strings.
        unsafe {
            (*context.cast::<Vec<Microphone>>()).push(Microphone {
                id: CStr::from_ptr(id).to_string_lossy().into_owned(),
                name: CStr::from_ptr(name).to_string_lossy().into_owned(),
            });
        }
    }
    let mut devices = Vec::new();
    // SAFETY: visit has exclusive access until enumeration returns.
    unsafe {
        let status = maka_duplex_microphones(ptr::from_mut(&mut devices).cast(), visit);
        if status != 0 {
            return Err(format!(
                "Core Audio device enumeration failed (OSStatus {status})"
            ));
        }
    }
    Ok(devices)
}

#[unsafe(no_mangle)]
extern "C" fn maka_duplex_input(data: *const f32, count: usize) {
    // SAFETY: AudioUnitRender filled count mono samples in the unit's input buffer.
    super::capture(unsafe { std::slice::from_raw_parts(data, count) });
}
#[unsafe(no_mangle)]
extern "C" fn maka_duplex_render(data: *mut f32, count: usize, delay: usize) {
    // SAFETY: the unit lends its exclusive mono output buffer for this render cycle.
    super::render(
        unsafe { std::slice::from_raw_parts_mut(data, count) },
        delay,
        || Ok::<_, std::convert::Infallible>(()),
    )
    .unwrap();
}
#[unsafe(no_mangle)]
extern "C" fn maka_duplex_fail() {
    super::device_failed();
}
