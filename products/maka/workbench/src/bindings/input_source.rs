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

use nsh_core::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, JsObject)]
pub struct InputSourceInfo {
    pub id: String,
    pub name: String,
}

#[cfg(target_os = "macos")]
mod macos {
    use super::InputSourceInfo;
    use objc2::MainThreadMarker;
    use std::{
        collections::HashSet,
        ffi::{c_char, c_void},
        ptr::{self, NonNull},
    };

    type CFTypeRef = *const c_void;
    type CFStringRef = *const c_void;
    type CFArrayRef = *const c_void;
    type CFDictionaryRef = *const c_void;
    type CFBooleanRef = *const c_void;
    type TISInputSourceRef = *mut c_void;
    type CFIndex = isize;
    type OSStatus = i32;
    type CFStringEncoding = u32;

    const K_CF_STRING_ENCODING_UTF8: CFStringEncoding = 0x0800_0100;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(cf: CFTypeRef);
        fn CFEqual(cf1: CFTypeRef, cf2: CFTypeRef) -> u8;
        fn CFGetTypeID(cf: CFTypeRef) -> usize;
        fn CFStringGetTypeID() -> usize;
        fn CFArrayGetTypeID() -> usize;
        fn CFBooleanGetTypeID() -> usize;
        fn CFArrayGetCount(the_array: CFArrayRef) -> CFIndex;
        fn CFArrayGetValueAtIndex(the_array: CFArrayRef, idx: CFIndex) -> *const c_void;
        fn CFStringGetLength(the_string: CFStringRef) -> CFIndex;
        fn CFStringGetMaximumSizeForEncoding(
            length: CFIndex,
            encoding: CFStringEncoding,
        ) -> CFIndex;
        fn CFStringGetCString(
            the_string: CFStringRef,
            buffer: *mut c_char,
            buffer_size: CFIndex,
            encoding: CFStringEncoding,
        ) -> u8;
        fn CFBooleanGetValue(boolean: CFBooleanRef) -> u8;
    }

    #[link(name = "Carbon", kind = "framework")]
    unsafe extern "C" {
        fn TISCopyCurrentKeyboardInputSource() -> TISInputSourceRef;
        fn TISCreateInputSourceList(
            properties: CFDictionaryRef,
            include_all_installed: u8,
        ) -> CFArrayRef;
        fn TISGetInputSourceProperty(
            input_source: TISInputSourceRef,
            property_key: CFStringRef,
        ) -> *const c_void;
        fn TISSelectInputSource(input_source: TISInputSourceRef) -> OSStatus;

        static kTISPropertyInputSourceID: CFStringRef;
        static kTISPropertyLocalizedName: CFStringRef;
        static kTISPropertyInputSourceCategory: CFStringRef;
        static kTISCategoryKeyboardInputSource: CFStringRef;
        static kTISPropertyInputSourceIsSelectCapable: CFStringRef;
        static kTISPropertyInputSourceIsEnabled: CFStringRef;
    }

    struct CfOwned(NonNull<c_void>);

    impl CfOwned {
        fn new(ptr: *const c_void) -> Option<Self> {
            NonNull::new(ptr.cast_mut()).map(Self)
        }

        fn as_ptr(&self) -> *const c_void {
            self.0.as_ptr()
        }

        fn as_mut_ptr(&self) -> *mut c_void {
            self.0.as_ptr()
        }
    }

    impl Drop for CfOwned {
        fn drop(&mut self) {
            // SAFETY: CfOwned only wraps CoreFoundation/TIS Create/Copy-rule objects.
            unsafe { CFRelease(self.0.as_ptr()) };
        }
    }

    pub(super) fn cf_string_to_rust(ptr: CFTypeRef) -> Option<String> {
        if ptr.is_null() {
            return None;
        }
        // SAFETY: CFGetTypeID is valid on any non-null CFTypeRef.
        if unsafe { CFGetTypeID(ptr) != CFStringGetTypeID() } {
            return None;
        }
        // SAFETY: ptr is a verified CFStringRef.
        let len = unsafe { CFStringGetLength(ptr) };
        if len < 0 {
            return None;
        }
        // SAFETY: ptr is a verified CFStringRef.
        let max_size = unsafe { CFStringGetMaximumSizeForEncoding(len, K_CF_STRING_ENCODING_UTF8) };
        if max_size <= 0 {
            return Some(String::new());
        }
        let buf_len = usize::try_from(max_size.checked_add(1)?).ok()?;
        let mut buf = vec![0u8; buf_len];
        // SAFETY: buf has capacity buf_len matching buffer_size passed to CFStringGetCString.
        let ok = unsafe {
            CFStringGetCString(
                ptr,
                buf.as_mut_ptr().cast::<c_char>(),
                CFIndex::try_from(buf_len).ok()?,
                K_CF_STRING_ENCODING_UTF8,
            )
        };
        if ok == 0 {
            return None;
        }
        let nul = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        String::from_utf8(buf[..nul].to_vec()).ok()
    }

    pub(super) fn cf_bool(ptr: CFTypeRef) -> bool {
        if ptr.is_null() {
            return false;
        }
        // SAFETY: CFGetTypeID is valid on any non-null CFTypeRef.
        if unsafe { CFGetTypeID(ptr) != CFBooleanGetTypeID() } {
            return false;
        }
        // SAFETY: ptr is a verified CFBooleanRef.
        unsafe { CFBooleanGetValue(ptr) != 0 }
    }

    pub(super) fn cf_string_equals(ptr: CFTypeRef, expected: CFStringRef) -> bool {
        if ptr.is_null() || expected.is_null() {
            return false;
        }
        // SAFETY: CFGetTypeID is valid on any non-null CFTypeRef.
        if unsafe { CFGetTypeID(ptr) != CFStringGetTypeID() } {
            return false;
        }
        // SAFETY: both pointers are non-null CFStringRef instances.
        unsafe { CFEqual(ptr, expected) != 0 }
    }

    /// SAFETY: `source` must be a valid non-null TISInputSourceRef called on the main thread.
    unsafe fn source_id(source: TISInputSourceRef) -> Option<String> {
        let id = unsafe {
            cf_string_to_rust(TISGetInputSourceProperty(source, kTISPropertyInputSourceID))
        }?;
        (!id.is_empty()).then_some(id)
    }

    /// SAFETY: `source` must be a valid non-null TISInputSourceRef called on the main thread.
    unsafe fn is_selectable_keyboard(source: TISInputSourceRef) -> bool {
        let category =
            unsafe { TISGetInputSourceProperty(source, kTISPropertyInputSourceCategory) };
        let is_keyboard = unsafe { cf_string_equals(category, kTISCategoryKeyboardInputSource) };
        let is_selectable = unsafe {
            cf_bool(TISGetInputSourceProperty(
                source,
                kTISPropertyInputSourceIsSelectCapable,
            ))
        };
        let is_enabled = unsafe {
            cf_bool(TISGetInputSourceProperty(
                source,
                kTISPropertyInputSourceIsEnabled,
            ))
        };
        is_keyboard && is_selectable && is_enabled
    }

    /// Carbon TIS requires main-thread execution; `_mtm` enforces that at the type level.
    pub(super) fn current_input_source(_mtm: MainThreadMarker) -> Option<String> {
        // SAFETY: TISCopyCurrentKeyboardInputSource is called on the main thread and owned via CfOwned.
        let owned = CfOwned::new(unsafe { TISCopyCurrentKeyboardInputSource() })?;
        // SAFETY: owned wraps a valid TISInputSourceRef on the main thread.
        unsafe { source_id(owned.as_mut_ptr()) }
    }

    pub(super) fn list_input_sources(_mtm: MainThreadMarker) -> Vec<InputSourceInfo> {
        // SAFETY: NULL properties queries enabled input sources on the main thread.
        let Some(list) = CfOwned::new(unsafe { TISCreateInputSourceList(ptr::null(), 0) }) else {
            return Vec::new();
        };
        // SAFETY: list is a valid CFTypeRef.
        if unsafe { CFGetTypeID(list.as_ptr()) != CFArrayGetTypeID() } {
            return Vec::new();
        }
        // SAFETY: list is a verified CFArrayRef.
        let count = unsafe { CFArrayGetCount(list.as_ptr()) };
        if count <= 0 {
            return Vec::new();
        }
        let mut seen = HashSet::new();
        let mut out = Vec::with_capacity(usize::try_from(count).unwrap_or(0));
        for idx in 0..count {
            // SAFETY: idx is within 0..count.
            let raw = unsafe { CFArrayGetValueAtIndex(list.as_ptr(), idx) };
            if raw.is_null() {
                continue;
            }
            let source = raw as TISInputSourceRef;
            // SAFETY: source is a borrowed TISInputSourceRef from list on the main thread.
            if !unsafe { is_selectable_keyboard(source) } {
                continue;
            }
            // SAFETY: source is a borrowed TISInputSourceRef from list on the main thread.
            let Some(id) = (unsafe { source_id(source) }) else {
                continue;
            };
            if !seen.insert(id.clone()) {
                continue;
            }
            // SAFETY: source is a borrowed TISInputSourceRef from list on the main thread.
            let name = unsafe {
                cf_string_to_rust(TISGetInputSourceProperty(source, kTISPropertyLocalizedName))
            }
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| id.clone());
            out.push(InputSourceInfo { id, name });
        }
        out
    }

    pub(super) fn select_input_source(id: &str, mtm: MainThreadMarker) -> bool {
        if id.is_empty() {
            return false;
        }
        if current_input_source(mtm).as_deref() == Some(id) {
            return true;
        }
        // SAFETY: NULL properties queries enabled input sources on the main thread.
        let Some(list) = CfOwned::new(unsafe { TISCreateInputSourceList(ptr::null(), 0) }) else {
            return false;
        };
        // SAFETY: list is a valid CFTypeRef.
        if unsafe { CFGetTypeID(list.as_ptr()) != CFArrayGetTypeID() } {
            return false;
        }
        // SAFETY: list is a verified CFArrayRef.
        let count = unsafe { CFArrayGetCount(list.as_ptr()) };
        if count <= 0 {
            return false;
        }
        for idx in 0..count {
            // SAFETY: idx is within 0..count.
            let raw = unsafe { CFArrayGetValueAtIndex(list.as_ptr(), idx) };
            if raw.is_null() {
                continue;
            }
            let source = raw as TISInputSourceRef;
            // SAFETY: source is a borrowed TISInputSourceRef from list on the main thread.
            if !unsafe { is_selectable_keyboard(source) } {
                continue;
            }
            // SAFETY: source is a borrowed TISInputSourceRef from list on the main thread.
            if unsafe { source_id(source) }.as_deref() == Some(id) {
                // SAFETY: source is a valid borrowed TISInputSourceRef on the main thread.
                return unsafe { TISSelectInputSource(source) == 0 };
            }
        }
        false
    }
}

pub async fn list_input_sources() -> Vec<InputSourceInfo> {
    #[cfg(target_os = "macos")]
    {
        nsh_core::prelude::run_on_main_thread(|| {
            objc2::MainThreadMarker::new()
                .map(macos::list_input_sources)
                .unwrap_or_default()
        })
        .await
        .unwrap_or_default()
    }
    #[cfg(not(target_os = "macos"))]
    {
        Vec::new()
    }
}

pub async fn current_input_source() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        nsh_core::prelude::run_on_main_thread(|| {
            objc2::MainThreadMarker::new().and_then(macos::current_input_source)
        })
        .await
        .ok()
        .flatten()
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

pub async fn select_input_source(id: String) -> bool {
    #[cfg(target_os = "macos")]
    {
        nsh_core::prelude::run_on_main_thread(move || {
            objc2::MainThreadMarker::new().is_some_and(|mtm| macos::select_input_source(&id, mtm))
        })
        .await
        .unwrap_or(false)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = id;
        false
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::macos;
    use std::ptr;

    #[test]
    fn cf_null_pointer_guards_fail_closed() {
        assert_eq!(macos::cf_string_to_rust(ptr::null()), None);
        assert!(!macos::cf_bool(ptr::null()));
        assert!(!macos::cf_string_equals(ptr::null(), ptr::null()));
    }
}
