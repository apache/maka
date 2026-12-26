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

//! The texts that name this person or this Mac. A model has no use for them, so they are taken
//! out of what a model is shown.

use std::ffi::{CStr, c_char, c_void};
use std::ptr::NonNull;

use objc2_core_foundation::{CFRetained, CFString, CFType};

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> *const c_void;
    fn IOServiceGetMatchingService(main_port: u32, matching: *const c_void) -> u32;
    fn IORegistryEntryCreateCFProperty(
        entry: u32,
        key: &CFString,
        allocator: *const c_void,
        options: u32,
    ) -> *mut CFType;
    fn IOObjectRelease(object: u32) -> i32;
}

fn serial_number() -> Option<String> {
    // SAFETY: the class name is a C string. `IOServiceGetMatchingService` consumes the matching
    // dictionary. The property is returned retained, or null; the service is released after use.
    unsafe {
        let service =
            IOServiceGetMatchingService(0, IOServiceMatching(c"IOPlatformExpertDevice".as_ptr()));
        if service == 0 {
            return None;
        }
        let value = IORegistryEntryCreateCFProperty(
            service,
            &CFString::from_str("IOPlatformSerialNumber"),
            std::ptr::null(),
            0,
        );
        IOObjectRelease(service);
        let value = CFRetained::from_raw(NonNull::new(value)?);
        value.downcast_ref::<CFString>().map(CFString::to_string)
    }
}

fn account_names() -> Vec<String> {
    // SAFETY: `getpwuid` returns null or a record that stays valid until the next call on this
    // thread; both strings are copied before that.
    unsafe {
        let record = libc::getpwuid(libc::getuid());
        if record.is_null() {
            return Vec::new();
        }
        [(*record).pw_gecos, (*record).pw_name]
            .into_iter()
            .filter(|text| !text.is_null())
            .map(|text| CStr::from_ptr(text).to_string_lossy().into_owned())
            .collect()
    }
}

/// The person's full name, account name and the serial number of the Mac. Longest first, so that
/// a name is replaced whole before a part of it.
pub fn texts() -> Vec<String> {
    let mut texts: Vec<String> = account_names().into_iter().chain(serial_number()).collect();
    texts.retain(|text| text.trim().chars().count() >= 2);
    texts.sort_by_key(|text| std::cmp::Reverse(text.len()));
    texts.dedup();
    texts
}
