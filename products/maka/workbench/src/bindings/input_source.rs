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

#[derive(Clone, JsObject)]
pub struct InputSourceEventInput {
    pub kind: String,
    pub mode: Option<String>,
    pub main_window_mode: Option<String>,
}

#[cfg(any(target_os = "macos", test))]
mod controller;

#[cfg(target_os = "macos")]
mod macos {
    use super::controller::{
        InputSourceBackend, InputSourceController, InputSourceDescriptor, InputSourceEvent,
    };
    use objc2::MainThreadMarker;
    use std::{
        cell::RefCell,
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
        fn TISCopyCurrentASCIICapableKeyboardInputSource() -> TISInputSourceRef;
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
        static kTISPropertyInputSourceCategory: CFStringRef;
        static kTISCategoryKeyboardInputSource: CFStringRef;
        static kTISPropertyInputSourceType: CFStringRef;
        static kTISTypeKeyboardLayout: CFStringRef;
        static kTISTypeKeyboardInputMode: CFStringRef;
        static kTISPropertyInputSourceIsSelectCapable: CFStringRef;
        static kTISPropertyInputSourceIsEnabled: CFStringRef;
        static kTISPropertyInputSourceIsASCIICapable: CFStringRef;
        static kTISPropertyInputSourceLanguages: CFStringRef;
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
            // SAFETY: every CfOwned instance wraps a CoreFoundation/TIS Create/Copy-rule object.
            unsafe { CFRelease(self.0.as_ptr()) };
        }
    }

    fn cf_string_to_rust(ptr: CFTypeRef) -> Option<String> {
        if ptr.is_null() {
            return None;
        }
        // SAFETY: CFGetTypeID is valid on any non-null CFTypeRef; we verify CFString before reading.
        unsafe {
            if CFGetTypeID(ptr) != CFStringGetTypeID() {
                return None;
            }
            let len = CFStringGetLength(ptr);
            if len <= 0 {
                return Some(String::new());
            }
            let max_size =
                CFStringGetMaximumSizeForEncoding(len, K_CF_STRING_ENCODING_UTF8).checked_add(1)?;
            if max_size <= 0 {
                return None;
            }
            let mut buf = vec![0u8; max_size as usize];
            if CFStringGetCString(
                ptr,
                buf.as_mut_ptr().cast::<c_char>(),
                max_size,
                K_CF_STRING_ENCODING_UTF8,
            ) == 0
            {
                return None;
            }
            let nul = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            buf.truncate(nul);
            String::from_utf8(buf).ok()
        }
    }

    fn cf_bool(ptr: CFTypeRef) -> bool {
        if ptr.is_null() {
            return false;
        }
        // SAFETY: verify CFBoolean type ID before calling CFBooleanGetValue.
        unsafe { CFGetTypeID(ptr) == CFBooleanGetTypeID() && CFBooleanGetValue(ptr) != 0 }
    }

    fn cf_string_equals(ptr: CFTypeRef, expected: CFStringRef) -> bool {
        if ptr.is_null() || expected.is_null() {
            return false;
        }
        // SAFETY: both pointers are non-null CoreFoundation objects.
        unsafe { CFGetTypeID(ptr) == CFStringGetTypeID() && CFEqual(ptr, expected) != 0 }
    }

    fn cf_string_array(ptr: CFTypeRef) -> Vec<String> {
        if ptr.is_null() {
            return Vec::new();
        }
        // SAFETY: verify CFArray type ID before indexing elements.
        unsafe {
            if CFGetTypeID(ptr) != CFArrayGetTypeID() {
                return Vec::new();
            }
            let count = CFArrayGetCount(ptr);
            if count <= 0 {
                return Vec::new();
            }
            let mut out = Vec::with_capacity(count as usize);
            for idx in 0..count {
                let item = CFArrayGetValueAtIndex(ptr, idx);
                if let Some(text) = cf_string_to_rust(item)
                    && !text.is_empty()
                {
                    out.push(text);
                }
            }
            out
        }
    }

    fn describe_source(source: TISInputSourceRef) -> Option<InputSourceDescriptor> {
        if source.is_null() {
            return None;
        }
        // SAFETY: source is a live TISInputSourceRef on the main thread; returned property
        // pointers follow CoreFoundation's Get rule and must not be released.
        unsafe {
            let id =
                cf_string_to_rust(TISGetInputSourceProperty(source, kTISPropertyInputSourceID))?;
            if id.is_empty() {
                return None;
            }
            let category = TISGetInputSourceProperty(source, kTISPropertyInputSourceCategory);
            let kind = TISGetInputSourceProperty(source, kTISPropertyInputSourceType);
            let is_select_capable = cf_bool(TISGetInputSourceProperty(
                source,
                kTISPropertyInputSourceIsSelectCapable,
            ));
            let is_enabled = cf_bool(TISGetInputSourceProperty(
                source,
                kTISPropertyInputSourceIsEnabled,
            ));
            let is_ascii_capable = cf_bool(TISGetInputSourceProperty(
                source,
                kTISPropertyInputSourceIsASCIICapable,
            ));
            let languages = cf_string_array(TISGetInputSourceProperty(
                source,
                kTISPropertyInputSourceLanguages,
            ));

            Some(InputSourceDescriptor {
                id,
                is_keyboard_category: cf_string_equals(category, kTISCategoryKeyboardInputSource),
                is_select_capable,
                is_enabled,
                is_ascii_capable,
                is_keyboard_layout: cf_string_equals(kind, kTISTypeKeyboardLayout),
                is_input_mode: cf_string_equals(kind, kTISTypeKeyboardInputMode),
                languages,
            })
        }
    }

    /// Carbon TIS APIs require execution on the macOS main thread.
    struct MacosTisBackend<'a>(&'a MainThreadMarker);

    impl InputSourceBackend for MacosTisBackend<'_> {
        fn current_source(&self) -> Option<InputSourceDescriptor> {
            let _ = self.0;
            // SAFETY: called on the main thread; result is owned and released via CfOwned.
            let owned = CfOwned::new(unsafe { TISCopyCurrentKeyboardInputSource() })?;
            describe_source(owned.as_mut_ptr())
        }

        fn current_ascii_source(&self) -> Option<InputSourceDescriptor> {
            let _ = self.0;
            // SAFETY: called on the main thread; result is owned and released via CfOwned.
            let owned = CfOwned::new(unsafe { TISCopyCurrentASCIICapableKeyboardInputSource() })?;
            describe_source(owned.as_mut_ptr())
        }

        fn enabled_sources(&self) -> Vec<InputSourceDescriptor> {
            let _ = self.0;
            // SAFETY: passing NULL properties and include_all_installed = false lists only enabled sources.
            let Some(list) = CfOwned::new(unsafe { TISCreateInputSourceList(ptr::null(), 0) })
            else {
                return Vec::new();
            };
            // SAFETY: list is an owned CFArrayRef returned by TISCreateInputSourceList.
            unsafe {
                let count = CFArrayGetCount(list.as_ptr());
                if count <= 0 {
                    return Vec::new();
                }
                let mut out = Vec::with_capacity(count as usize);
                for idx in 0..count {
                    let source = CFArrayGetValueAtIndex(list.as_ptr(), idx).cast_mut();
                    if let Some(desc) = describe_source(source) {
                        out.push(desc);
                    }
                }
                out
            }
        }

        fn select_source(&self, target_id: &str) -> bool {
            let _ = self.0;
            // SAFETY: re-querying enabled sources avoids retaining stale TISInputSourceRef handles.
            let Some(list) = CfOwned::new(unsafe { TISCreateInputSourceList(ptr::null(), 0) })
            else {
                return false;
            };
            // SAFETY: list is an owned CFArrayRef of live TISInputSourceRef elements on the main thread.
            unsafe {
                let count = CFArrayGetCount(list.as_ptr());
                for idx in 0..count {
                    let source = CFArrayGetValueAtIndex(list.as_ptr(), idx).cast_mut();
                    let Some(desc) = describe_source(source) else {
                        continue;
                    };
                    if desc.id == target_id && desc.is_select_capable && desc.is_enabled {
                        return TISSelectInputSource(source) == 0;
                    }
                }
            }
            false
        }
    }

    thread_local! {
        static CONTROLLER: RefCell<InputSourceController> = RefCell::new(InputSourceController::default());
    }

    pub(super) async fn dispatch(event: InputSourceEvent) {
        let _ = nsh_core::prelude::run_on_main_thread(move || {
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let backend = MacosTisBackend(&mtm);
            CONTROLLER.with(|slot| {
                let _ = slot.borrow_mut().handle(event, &backend);
            });
        })
        .await;
    }
}

pub async fn apply_event(input: InputSourceEventInput) {
    #[cfg(target_os = "macos")]
    if let Some(event) = controller::InputSourceEvent::from_input(input) {
        macos::dispatch(event).await;
    }

    #[cfg(not(target_os = "macos"))]
    let _ = input;
}
