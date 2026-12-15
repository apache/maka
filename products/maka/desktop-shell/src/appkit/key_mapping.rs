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

//! macOS `CGEventTap` + `IOKit` HID global key remapping engine.
//!
//! All CoreFoundation RunLoop handles, `CapsLock` HID `UserKeyMapping`
//! snapshots, `NSWorkspace` frontmost-app observer tokens, and state machine
//! state live on the AppKit main thread in `STATE`. Teardown always drops the
//! `RefCell` borrow before invalidating RunLoop sources, restoring HID
//! mappings, or posting synthetic events.

use std::{
    cell::RefCell,
    ffi::{c_int, c_void},
    mem::ManuallyDrop,
    ptr::{self, NonNull},
};

use block2::RcBlock;
use dispatch2::DispatchQueue;
use nsh_engine::{HostCall, JsonValue};
use nsh_platform_macos::{
    objc2::{MainThreadMarker, rc::Retained, runtime::ProtocolObject},
    objc2_app_kit::{
        NSRunningApplication, NSWorkspace, NSWorkspaceApplicationKey,
        NSWorkspaceDidActivateApplicationNotification,
    },
    objc2_foundation::{NSNotification, NSObjectProtocol, NSOperationQueue},
};

use crate::{
    key_mapping::{
        CompiledRuleSet, KEY_CAPS_LOCK, KEY_COUNT, KEY_LEFT_COMMAND, KEY_LEFT_CONTROL,
        KEY_LEFT_OPTION, KEY_LEFT_SHIFT, KEY_RIGHT_COMMAND, KEY_RIGHT_CONTROL, KEY_RIGHT_OPTION,
        KEY_RIGHT_SHIFT, StatusCode, StatusSnapshot,
        state_machine::{
            EffectiveModifiers, EngineDecision, InputEvent, KeyMappingEngine, OutputEvent,
            PhysicalModifiers, SIDE_LEFT_COMMAND, SIDE_LEFT_CONTROL, SIDE_LEFT_OPTION,
            SIDE_LEFT_SHIFT, SIDE_RIGHT_COMMAND, SIDE_RIGHT_CONTROL, SIDE_RIGHT_OPTION,
            SIDE_RIGHT_SHIFT,
        },
    },
    leases::{
        PrivilegedCapability, RevokeReason, revoke_by_id as revoke_lease_by_id,
        verify as verify_lease,
    },
};

const K_CG_SESSION_EVENT_TAP: u32 = 1;
const K_CG_ANNOTATED_SESSION_EVENT_TAP: u32 = 2;
const K_CG_HEAD_INSERT_EVENT_TAP: u32 = 0;
const K_CG_EVENT_TAP_OPTION_DEFAULT: u32 = 0;

const K_CG_EVENT_SOURCE_STATE_PRIVATE: i32 = -1;

const K_CG_EVENT_KEY_DOWN: u32 = 10;
const K_CG_EVENT_KEY_UP: u32 = 11;
const K_CG_EVENT_FLAGS_CHANGED: u32 = 12;
const K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT: u32 = 0xFFFF_FFFE;
const K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT: u32 = 0xFFFF_FFFF;

const K_CG_KEYBOARD_EVENT_AUTOREPEAT: u32 = 8;
const K_CG_KEYBOARD_EVENT_KEYCODE: u32 = 9;
const K_CG_EVENT_SOURCE_USER_DATA: u32 = 42;

const SYNTHETIC_EVENT_USER_DATA: i64 = 0x4D41_4B41_4B4D_5632;

const K_CG_EVENT_FLAG_MASK_ALPHA_SHIFT: u64 = 0x0001_0000;
const K_CG_EVENT_FLAG_MASK_SHIFT: u64 = 0x0002_0000;
const K_CG_EVENT_FLAG_MASK_CONTROL: u64 = 0x0004_0000;
const K_CG_EVENT_FLAG_MASK_ALTERNATE: u64 = 0x0008_0000;
const K_CG_EVENT_FLAG_MASK_COMMAND: u64 = 0x0010_0000;

// Device-dependent modifier masks from IOKit/hidsystem/IOLLEvent.h.
const NX_DEVICELCTLKEYMASK: u64 = 0x0000_0001;
const NX_DEVICELSHIFTKEYMASK: u64 = 0x0000_0002;
const NX_DEVICERSHIFTKEYMASK: u64 = 0x0000_0004;
const NX_DEVICELCMDKEYMASK: u64 = 0x0000_0008;
const NX_DEVICERCMDKEYMASK: u64 = 0x0000_0010;
const NX_DEVICELALTKEYMASK: u64 = 0x0000_0020;
const NX_DEVICERALTKEYMASK: u64 = 0x0000_0040;
const NX_DEVICERCTLKEYMASK: u64 = 0x0000_2000;

const ALL_MODIFIER_FLAG_MASK: u64 = K_CG_EVENT_FLAG_MASK_SHIFT
    | K_CG_EVENT_FLAG_MASK_CONTROL
    | K_CG_EVENT_FLAG_MASK_ALTERNATE
    | K_CG_EVENT_FLAG_MASK_COMMAND
    | NX_DEVICELCTLKEYMASK
    | NX_DEVICELSHIFTKEYMASK
    | NX_DEVICERSHIFTKEYMASK
    | NX_DEVICELCMDKEYMASK
    | NX_DEVICERCMDKEYMASK
    | NX_DEVICELALTKEYMASK
    | NX_DEVICERALTKEYMASK
    | NX_DEVICERCTLKEYMASK;

const MODIFIER_FLAGS: [u64; 4] = [
    K_CG_EVENT_FLAG_MASK_SHIFT,
    K_CG_EVENT_FLAG_MASK_CONTROL,
    K_CG_EVENT_FLAG_MASK_ALTERNATE,
    K_CG_EVENT_FLAG_MASK_COMMAND,
];

const SIDE_DEVICE_FLAGS: [(u8, u64, u64); 8] = [
    (
        SIDE_LEFT_SHIFT,
        NX_DEVICELSHIFTKEYMASK,
        K_CG_EVENT_FLAG_MASK_SHIFT,
    ),
    (
        SIDE_RIGHT_SHIFT,
        NX_DEVICERSHIFTKEYMASK,
        K_CG_EVENT_FLAG_MASK_SHIFT,
    ),
    (
        SIDE_LEFT_CONTROL,
        NX_DEVICELCTLKEYMASK,
        K_CG_EVENT_FLAG_MASK_CONTROL,
    ),
    (
        SIDE_RIGHT_CONTROL,
        NX_DEVICERCTLKEYMASK,
        K_CG_EVENT_FLAG_MASK_CONTROL,
    ),
    (
        SIDE_LEFT_OPTION,
        NX_DEVICELALTKEYMASK,
        K_CG_EVENT_FLAG_MASK_ALTERNATE,
    ),
    (
        SIDE_RIGHT_OPTION,
        NX_DEVICERALTKEYMASK,
        K_CG_EVENT_FLAG_MASK_ALTERNATE,
    ),
    (
        SIDE_LEFT_COMMAND,
        NX_DEVICELCMDKEYMASK,
        K_CG_EVENT_FLAG_MASK_COMMAND,
    ),
    (
        SIDE_RIGHT_COMMAND,
        NX_DEVICERCMDKEYMASK,
        K_CG_EVENT_FLAG_MASK_COMMAND,
    ),
];

// Internal HID carrier key (kVK_F20, outside the user allowlist) so macOS delivers
// physical CapsLock press/release events without toggling the LED or CapsLockDelayOverride.
const KEY_CAPSLOCK_CARRIER: u16 = 0x5A;
const HID_USAGE_CAPS_LOCK: i64 = 0x0007_0000_0039;
const HID_USAGE_F20_CARRIER: i64 = 0x0007_0000_006F;
const K_HID_PAGE_GENERIC_DESKTOP: u32 = 0x01;
const K_HID_USAGE_GD_KEYBOARD: u32 = 0x06;
const K_CF_NUMBER_SINT32_TYPE: isize = 3;
const K_CF_NUMBER_SINT64_TYPE: isize = 4;
const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_IO_MAIN_PORT_DEFAULT: u32 = 0;
const K_IO_HID_PARAM_CONNECT_TYPE: u32 = 1;
const K_IO_HID_CAPS_LOCK_STATE: i32 = 1;
const KERN_SUCCESS: i32 = 0;

const WATCHDOG_INTERVAL_SECS: f64 = 0.25;

type CgEventTapCallback =
    unsafe extern "C" fn(*mut c_void, u32, *mut c_void, *mut c_void) -> *mut c_void;
type CfRunLoopTimerCallback = unsafe extern "C" fn(*mut c_void, *mut c_void);
type IoHidDeviceCallback = unsafe extern "C" fn(*mut c_void, i32, *mut c_void, *mut c_void);

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFRunLoopCommonModes: *const c_void;
    static kCFTypeArrayCallBacks: c_void;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    fn CFAbsoluteTimeGetCurrent() -> f64;
    fn CFMachPortCreateRunLoopSource(
        allocator: *const c_void,
        port: *mut c_void,
        order: isize,
    ) -> *mut c_void;
    fn CFMachPortInvalidate(port: *mut c_void);
    fn CFRunLoopGetMain() -> *mut c_void;
    fn CFRunLoopAddSource(rl: *mut c_void, source: *mut c_void, mode: *const c_void);
    fn CFRunLoopRemoveSource(rl: *mut c_void, source: *mut c_void, mode: *const c_void);
    fn CFRunLoopSourceInvalidate(source: *mut c_void);
    fn CFRunLoopTimerCreate(
        allocator: *const c_void,
        fire_date: f64,
        interval: f64,
        flags: usize,
        order: isize,
        callout: CfRunLoopTimerCallback,
        context: *mut c_void,
    ) -> *mut c_void;
    fn CFRunLoopAddTimer(rl: *mut c_void, timer: *mut c_void, mode: *const c_void);
    fn CFRunLoopRemoveTimer(rl: *mut c_void, timer: *mut c_void, mode: *const c_void);
    fn CFRunLoopTimerInvalidate(timer: *mut c_void);
    fn CFArrayCreateMutable(
        allocator: *const c_void,
        capacity: isize,
        callbacks: *const c_void,
    ) -> *mut c_void;
    fn CFArrayGetCount(array: *const c_void) -> isize;
    fn CFArrayGetValueAtIndex(array: *const c_void, idx: isize) -> *const c_void;
    fn CFArrayAppendValue(array: *mut c_void, value: *const c_void);
    fn CFArrayGetTypeID() -> usize;
    fn CFDictionaryCreateMutable(
        allocator: *const c_void,
        capacity: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> *mut c_void;
    fn CFDictionaryGetValue(dict: *const c_void, key: *const c_void) -> *const c_void;
    fn CFDictionarySetValue(dict: *mut c_void, key: *const c_void, value: *const c_void);
    fn CFDictionaryGetTypeID() -> usize;
    fn CFNumberCreate(
        allocator: *const c_void,
        number_type: isize,
        value_ptr: *const c_void,
    ) -> *mut c_void;
    fn CFNumberGetValue(number: *const c_void, number_type: isize, value_ptr: *mut c_void) -> u8;
    fn CFNumberGetTypeID() -> usize;
    fn CFStringCreateWithBytes(
        allocator: *const c_void,
        bytes: *const u8,
        num_bytes: isize,
        encoding: u32,
        is_external_representation: u8,
    ) -> *mut c_void;
    fn CFGetTypeID(cf: *const c_void) -> usize;
    fn CFRetain(cf: *const c_void) -> *const c_void;
    fn CFRelease(cf: *const c_void);
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventSourceCreate(state_id: i32) -> *mut c_void;
    fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        events_of_interest: u64,
        callback: CgEventTapCallback,
        user_info: *mut c_void,
    ) -> *mut c_void;
    fn CGEventCreateKeyboardEvent(
        source: *const c_void,
        virtual_key: u16,
        key_down: bool,
    ) -> *mut c_void;
    fn CGEventSetType(event: *mut c_void, event_type: u32);
    fn CGEventGetTimestamp(event: *mut c_void) -> u64;
    fn CGEventSetTimestamp(event: *mut c_void, timestamp: u64);
    fn CGEventGetFlags(event: *mut c_void) -> u64;
    fn CGEventSetFlags(event: *mut c_void, flags: u64);
    fn CGEventGetIntegerValueField(event: *mut c_void, field: u32) -> i64;
    fn CGEventSetIntegerValueField(event: *mut c_void, field: u32, value: i64);
    fn CGEventTapEnable(tap: *mut c_void, enable: bool);
    fn CGEventTapIsEnabled(tap: *mut c_void) -> bool;
    fn CGEventTapPostEvent(proxy: *mut c_void, event: *mut c_void);
    fn CGEventPost(tap: u32, event: *mut c_void);
    fn CGPreflightListenEventAccess() -> bool;
    fn CGPreflightPostEventAccess() -> bool;
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOHIDEventSystemClientCreateSimpleClient(allocator: *const c_void) -> *mut c_void;
    fn IOHIDEventSystemClientCopyServices(client: *mut c_void) -> *mut c_void;
    // IOKit/hidsystem/IOHIDServiceClient.h returns Mach boolean_t (32-bit int), not Boolean (u8).
    fn IOHIDServiceClientConformsTo(service: *mut c_void, usage_page: u32, usage: u32) -> c_int;
    fn IOHIDServiceClientGetRegistryID(service: *mut c_void) -> *const c_void;
    fn IOHIDServiceClientCopyProperty(service: *mut c_void, key: *const c_void) -> *mut c_void;
    fn IOHIDServiceClientSetProperty(
        service: *mut c_void,
        key: *const c_void,
        property: *const c_void,
    ) -> u8;
    fn IOHIDManagerCreate(allocator: *const c_void, options: u32) -> *mut c_void;
    fn IOHIDManagerSetDeviceMatching(manager: *mut c_void, matching: *const c_void);
    fn IOHIDManagerRegisterDeviceMatchingCallback(
        manager: *mut c_void,
        callback: Option<IoHidDeviceCallback>,
        context: *mut c_void,
    );
    fn IOHIDManagerRegisterDeviceRemovalCallback(
        manager: *mut c_void,
        callback: Option<IoHidDeviceCallback>,
        context: *mut c_void,
    );
    fn IOHIDManagerScheduleWithRunLoop(
        manager: *mut c_void,
        run_loop: *mut c_void,
        run_loop_mode: *const c_void,
    );
    fn IOHIDManagerUnscheduleFromRunLoop(
        manager: *mut c_void,
        run_loop: *mut c_void,
        run_loop_mode: *const c_void,
    );
    fn IOHIDManagerOpen(manager: *mut c_void, options: u32) -> i32;
    fn IOHIDManagerClose(manager: *mut c_void, options: u32) -> i32;
    fn IOServiceMatching(name: *const std::ffi::c_char) -> *mut c_void;
    fn IOServiceGetMatchingService(main_port: u32, matching: *mut c_void) -> u32;
    fn IOServiceOpen(service: u32, owning_task: u32, connect_type: u32, connect: *mut u32) -> i32;
    fn IOServiceClose(connect: u32) -> i32;
    fn IOObjectRelease(object: u32) -> i32;
    fn IOHIDGetModifierLockState(handle: u32, selector: i32, state: *mut bool) -> i32;
    fn IOHIDSetModifierLockState(handle: u32, selector: i32, state: bool) -> i32;
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn IsSecureEventInputEnabled() -> u8;
}

unsafe extern "C" {
    static mach_task_self_: u32;
    fn clock_gettime_nsec_np(clock_id: libc::clockid_t) -> u64;
}

fn normalize_bundle_id(bundle_id: Option<String>) -> Option<String> {
    bundle_id
        .map(|id| id.trim().to_ascii_lowercase())
        .filter(|id| !id.is_empty())
}

fn read_current_frontmost_bundle_id_on_main() -> Option<String> {
    normalize_bundle_id(
        NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .and_then(|app| app.bundleIdentifier())
            .map(|id| id.to_string()),
    )
}

struct OwnedWorkspaceObserver(Retained<ProtocolObject<dyn NSObjectProtocol>>);

impl Drop for OwnedWorkspaceObserver {
    fn drop(&mut self) {
        // SAFETY: `self.0` is our observer token registered on NSWorkspace's notification center.
        unsafe {
            NSWorkspace::sharedWorkspace()
                .notificationCenter()
                .removeObserver(self.0.as_ref());
        }
    }
}

fn install_frontmost_observer_on_main() -> OwnedWorkspaceObserver {
    let workspace = NSWorkspace::sharedWorkspace();
    let queue = NSOperationQueue::mainQueue();
    let block = RcBlock::new(|notification: NonNull<NSNotification>| {
        // Guard ObjC FFI boundary so Rust panics cannot unwind across AppKit frames.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: AppKit passes a live NSNotification for the duration of the callback.
            let notif = unsafe { notification.as_ref() };
            let bundle_id = notif
                .userInfo()
                .and_then(|info| {
                    // SAFETY: `NSWorkspaceApplicationKey` is a static AppKit NSString constant.
                    let key = unsafe { NSWorkspaceApplicationKey };
                    info.objectForKey(key)
                })
                .and_then(|obj| obj.downcast::<NSRunningApplication>().ok())
                .and_then(|app| app.bundleIdentifier())
                .map(|id| id.to_string())
                .and_then(|id| normalize_bundle_id(Some(id)))
                .or_else(read_current_frontmost_bundle_id_on_main);
            handle_frontmost_app_changed_on_main(bundle_id);
        }));
    });
    // SAFETY: `NSWorkspaceDidActivateApplicationNotification` is a static AppKit constant;
    // the observer token is removed in `OwnedWorkspaceObserver::drop`.
    let token = unsafe {
        workspace
            .notificationCenter()
            .addObserverForName_object_queue_usingBlock(
                Some(NSWorkspaceDidActivateApplicationNotification),
                None,
                Some(&queue),
                &block,
            )
    };
    OwnedWorkspaceObserver(token)
}

struct OwnedCf(NonNull<c_void>);

impl OwnedCf {
    fn from_create(ptr: *mut c_void) -> Option<Self> {
        NonNull::new(ptr).map(Self)
    }

    fn from_retain(ptr: *const c_void) -> Option<Self> {
        if ptr.is_null() {
            return None;
        }
        // SAFETY: `ptr` is a valid non-null CFTypeRef.
        let retained = unsafe { CFRetain(ptr) } as *mut c_void;
        NonNull::new(retained).map(Self)
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    fn as_const_ptr(&self) -> *const c_void {
        self.0.as_ptr().cast_const()
    }
}

impl Drop for OwnedCf {
    fn drop(&mut self) {
        // SAFETY: `self.0` is an owned +1 CFTypeRef.
        unsafe { CFRelease(self.0.as_ptr()) };
    }
}

fn cf_string(s: &str) -> Option<OwnedCf> {
    // SAFETY: valid UTF-8 byte slice; returned CFStringRef is owned (+1).
    OwnedCf::from_create(unsafe {
        CFStringCreateWithBytes(
            ptr::null(),
            s.as_ptr(),
            s.len() as isize,
            K_CF_STRING_ENCODING_UTF8,
            0,
        )
    })
}

fn cf_number_i32(value: i32) -> Option<OwnedCf> {
    // SAFETY: points to a stack `i32` matching `K_CF_NUMBER_SINT32_TYPE`.
    OwnedCf::from_create(unsafe {
        CFNumberCreate(
            ptr::null(),
            K_CF_NUMBER_SINT32_TYPE,
            (&raw const value).cast(),
        )
    })
}

fn cf_number_i64(value: i64) -> Option<OwnedCf> {
    // SAFETY: points to a stack `i64` matching `K_CF_NUMBER_SINT64_TYPE`.
    OwnedCf::from_create(unsafe {
        CFNumberCreate(
            ptr::null(),
            K_CF_NUMBER_SINT64_TYPE,
            (&raw const value).cast(),
        )
    })
}

fn cf_number_as_i64(ptr: *const c_void) -> Option<i64> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: verifying CFTypeID before reading CFNumber as SInt64.
    unsafe {
        if CFGetTypeID(ptr) != CFNumberGetTypeID() {
            return None;
        }
        let mut out = 0i64;
        if CFNumberGetValue(ptr, K_CF_NUMBER_SINT64_TYPE, (&raw mut out).cast()) != 0 {
            Some(out)
        } else {
            None
        }
    }
}

fn service_registry_id(service: *mut c_void) -> Option<i64> {
    if service.is_null() {
        return None;
    }
    // SAFETY: `IOHIDServiceClientGetRegistryID` follows the CF Get Rule (borrowed).
    let reg = unsafe { IOHIDServiceClientGetRegistryID(service) };
    cf_number_as_i64(reg)
}

fn is_self_carrier_mapping_entry(
    entry: *const c_void,
    src_key: &OwnedCf,
    dst_key: &OwnedCf,
) -> bool {
    if entry.is_null() {
        return false;
    }
    // SAFETY: verifying CFDictionary type before reading Src/Dst CFNumber entries.
    unsafe {
        if CFGetTypeID(entry) != CFDictionaryGetTypeID() {
            return false;
        }
        let src = CFDictionaryGetValue(entry, src_key.as_const_ptr());
        let dst = CFDictionaryGetValue(entry, dst_key.as_const_ptr());
        cf_number_as_i64(src) == Some(HID_USAGE_CAPS_LOCK)
            && cf_number_as_i64(dst) == Some(HID_USAGE_F20_CARRIER)
    }
}

// Strips residual CapsLock -> F20 left behind by a prior SIGKILL while preserving user mappings.
fn sanitize_previous_mapping(
    previous: Option<&OwnedCf>,
    src_key: &OwnedCf,
    dst_key: &OwnedCf,
) -> (Option<OwnedCf>, bool) {
    let Some(prev) = previous else {
        return (None, false);
    };
    // SAFETY: verifying CFArray type before iterating entries.
    unsafe {
        if CFGetTypeID(prev.as_const_ptr()) != CFArrayGetTypeID() {
            return (None, false);
        }
        let count = CFArrayGetCount(prev.as_const_ptr());
        if count <= 0 {
            return (None, false);
        }
        let Some(cleaned) = OwnedCf::from_create(CFArrayCreateMutable(
            ptr::null(),
            count,
            &raw const kCFTypeArrayCallBacks,
        )) else {
            return (None, false);
        };
        let mut stripped_self_residue = false;
        for idx in 0..count {
            let entry = CFArrayGetValueAtIndex(prev.as_const_ptr(), idx);
            if entry.is_null() {
                continue;
            }
            if is_self_carrier_mapping_entry(entry, src_key, dst_key) {
                stripped_self_residue = true;
                continue;
            }
            CFArrayAppendValue(cleaned.as_ptr(), entry);
        }
        if CFArrayGetCount(cleaned.as_const_ptr()) == 0 {
            (None, stripped_self_residue)
        } else {
            (Some(cleaned), stripped_self_residue)
        }
    }
}

fn has_custom_caps_lock_mapping(previous: Option<&OwnedCf>, src_key: &OwnedCf) -> bool {
    let Some(prev) = previous else {
        return false;
    };
    // SAFETY: verifying CFArray / CFDictionary types before inspecting Src usage entries.
    unsafe {
        if CFGetTypeID(prev.as_const_ptr()) != CFArrayGetTypeID() {
            return false;
        }
        let count = CFArrayGetCount(prev.as_const_ptr());
        for idx in 0..count {
            let entry = CFArrayGetValueAtIndex(prev.as_const_ptr(), idx);
            if entry.is_null() || CFGetTypeID(entry) != CFDictionaryGetTypeID() {
                continue;
            }
            let src = CFDictionaryGetValue(entry, src_key.as_const_ptr());
            if cf_number_as_i64(src) == Some(HID_USAGE_CAPS_LOCK) {
                return true;
            }
        }
    }
    false
}

fn build_carrier_mapping(
    previous_mapping: Option<&OwnedCf>,
    src_key: &OwnedCf,
    dst_key: &OwnedCf,
    src_val: &OwnedCf,
    dst_val: &OwnedCf,
) -> Option<OwnedCf> {
    let updated = OwnedCf::from_create(unsafe {
        CFArrayCreateMutable(ptr::null(), 0, &raw const kCFTypeArrayCallBacks)
    })?;
    if let Some(prev) = previous_mapping
        && unsafe { CFGetTypeID(prev.as_const_ptr()) == CFArrayGetTypeID() }
    {
        let prev_count = unsafe { CFArrayGetCount(prev.as_const_ptr()) };
        for j in 0..prev_count {
            let entry = unsafe { CFArrayGetValueAtIndex(prev.as_const_ptr(), j) };
            if entry.is_null() {
                continue;
            }
            let is_existing_capslock = unsafe {
                if CFGetTypeID(entry) == CFDictionaryGetTypeID() {
                    let existing_src = CFDictionaryGetValue(entry, src_key.as_const_ptr());
                    cf_number_as_i64(existing_src) == Some(HID_USAGE_CAPS_LOCK)
                } else {
                    false
                }
            };
            if !is_existing_capslock {
                unsafe { CFArrayAppendValue(updated.as_ptr(), entry) };
            }
        }
    }

    let mapping_dict = OwnedCf::from_create(unsafe {
        CFDictionaryCreateMutable(
            ptr::null(),
            2,
            &raw const kCFTypeDictionaryKeyCallBacks,
            &raw const kCFTypeDictionaryValueCallBacks,
        )
    })?;
    unsafe {
        CFDictionarySetValue(
            mapping_dict.as_ptr(),
            src_key.as_const_ptr(),
            src_val.as_const_ptr(),
        );
        CFDictionarySetValue(
            mapping_dict.as_ptr(),
            dst_key.as_const_ptr(),
            dst_val.as_const_ptr(),
        );
        CFArrayAppendValue(updated.as_ptr(), mapping_dict.as_const_ptr());
    }
    Some(updated)
}

fn restore_snapshot_mapping(
    service: *mut c_void,
    previous_mapping: Option<&OwnedCf>,
    prop_key: &OwnedCf,
    empty_array: Option<&OwnedCf>,
) -> bool {
    let restore_value = previous_mapping
        .map(OwnedCf::as_const_ptr)
        .or_else(|| empty_array.map(OwnedCf::as_const_ptr));
    if let Some(val) = restore_value {
        unsafe { IOHIDServiceClientSetProperty(service, prop_key.as_const_ptr(), val) != 0 }
    } else {
        false
    }
}

struct OwnedHidManager {
    ptr: NonNull<c_void>,
    opened: bool,
}

impl OwnedHidManager {
    fn new_keyboard_monitor() -> Option<Self> {
        let matching = OwnedCf::from_create(unsafe {
            CFDictionaryCreateMutable(
                ptr::null(),
                2,
                &raw const kCFTypeDictionaryKeyCallBacks,
                &raw const kCFTypeDictionaryValueCallBacks,
            )
        })?;
        let page_key = cf_string("DeviceUsagePage")?;
        let usage_key = cf_string("DeviceUsage")?;
        let page_val = cf_number_i32(K_HID_PAGE_GENERIC_DESKTOP as i32)?;
        let usage_val = cf_number_i32(K_HID_USAGE_GD_KEYBOARD as i32)?;
        unsafe {
            CFDictionarySetValue(
                matching.as_ptr(),
                page_key.as_const_ptr(),
                page_val.as_const_ptr(),
            );
            CFDictionarySetValue(
                matching.as_ptr(),
                usage_key.as_const_ptr(),
                usage_val.as_const_ptr(),
            );
        }

        // SAFETY: schedules and opens a non-exclusive IOHIDManager on the main RunLoop;
        // `Drop` clears callbacks, unschedules, pairs `IOHIDManagerClose`, and releases.
        let ptr = NonNull::new(unsafe { IOHIDManagerCreate(ptr::null(), 0) })?;
        let opened = unsafe {
            IOHIDManagerSetDeviceMatching(ptr.as_ptr(), matching.as_const_ptr());
            IOHIDManagerRegisterDeviceMatchingCallback(
                ptr.as_ptr(),
                Some(hid_device_changed_callback),
                ptr::null_mut(),
            );
            IOHIDManagerRegisterDeviceRemovalCallback(
                ptr.as_ptr(),
                Some(hid_device_changed_callback),
                ptr::null_mut(),
            );
            IOHIDManagerScheduleWithRunLoop(
                ptr.as_ptr(),
                CFRunLoopGetMain(),
                kCFRunLoopCommonModes,
            );
            IOHIDManagerOpen(ptr.as_ptr(), 0) == KERN_SUCCESS
        };
        Some(Self { ptr, opened })
    }
}

impl Drop for OwnedHidManager {
    fn drop(&mut self) {
        // SAFETY: detach callbacks and RunLoop before closing/releasing to prevent re-entrancy.
        unsafe {
            IOHIDManagerRegisterDeviceMatchingCallback(self.ptr.as_ptr(), None, ptr::null_mut());
            IOHIDManagerRegisterDeviceRemovalCallback(self.ptr.as_ptr(), None, ptr::null_mut());
            IOHIDManagerUnscheduleFromRunLoop(
                self.ptr.as_ptr(),
                CFRunLoopGetMain(),
                kCFRunLoopCommonModes,
            );
            if self.opened {
                let _ = IOHIDManagerClose(self.ptr.as_ptr(), 0);
            }
            CFRelease(self.ptr.as_ptr());
        }
    }
}

struct ServiceSnapshot {
    registry_id: Option<i64>,
    service: OwnedCf,
    previous_mapping: Option<OwnedCf>,
    has_custom_caps_lock_mapping: bool,
    carrier_applied: bool,
}

/// Manages macOS IOKit `UserKeyMapping` (`CapsLock -> F20`) across the tap lifetime.
///
/// Field drop order hazard: `snapshots` MUST precede `client` because macOS
/// `IOHIDServiceClientRef` does not retain its parent `IOHIDEventSystemClientRef`;
/// releasing `client` first causes UAF on subsequent property writes or `CFRelease`.
#[derive(Default)]
struct CapsLockHidGuard {
    snapshots: Vec<ServiceSnapshot>,
    hotplug_monitor: Option<OwnedHidManager>,
    client: Option<OwnedCf>,
    last_error: Option<String>,
}

impl CapsLockHidGuard {
    fn is_active(&self) -> bool {
        !self.snapshots.is_empty()
    }

    fn has_carrier_applied(&self) -> bool {
        self.snapshots.iter().any(|snap| snap.carrier_applied)
    }

    fn custom_mappings_need_sync(&self, app_uses_caps: bool) -> bool {
        self.snapshots
            .iter()
            .any(|snap| snap.has_custom_caps_lock_mapping && snap.carrier_applied != app_uses_caps)
    }

    fn failure_detail(&self) -> Option<&str> {
        (!self.is_active())
            .then_some(self.last_error.as_deref())
            .flatten()
    }

    fn has_resources(&self) -> bool {
        !self.snapshots.is_empty()
            || self.hotplug_monitor.is_some()
            || self.client.is_some()
            || self.last_error.is_some()
    }

    fn set_failure_if_empty(&mut self, reason: &str) {
        if self.snapshots.is_empty() {
            self.last_error = Some(reason.to_owned());
        } else {
            self.last_error = None;
        }
    }

    fn engage_or_refresh(&mut self, app_uses_caps: bool) {
        if self.client.is_none() {
            let Some(client) = OwnedCf::from_create(unsafe {
                IOHIDEventSystemClientCreateSimpleClient(ptr::null())
            }) else {
                self.set_failure_if_empty("failed to create IOHIDEventSystemClient");
                return;
            };
            self.client = Some(client);
        }
        if self.hotplug_monitor.is_none() {
            self.hotplug_monitor = OwnedHidManager::new_keyboard_monitor();
        }

        let Some(ref client) = self.client else {
            return;
        };
        let Some(services) =
            OwnedCf::from_create(unsafe { IOHIDEventSystemClientCopyServices(client.as_ptr()) })
        else {
            self.set_failure_if_empty("failed to enumerate HID keyboard services");
            return;
        };
        let (Some(prop_key), Some(src_key), Some(dst_key), Some(src_val), Some(dst_val)) = (
            cf_string("UserKeyMapping"),
            cf_string("HIDKeyboardModifierMappingSrc"),
            cf_string("HIDKeyboardModifierMappingDst"),
            cf_number_i64(HID_USAGE_CAPS_LOCK),
            cf_number_i64(HID_USAGE_F20_CARRIER),
        ) else {
            self.set_failure_if_empty("failed to allocate CoreFoundation HID mapping properties");
            return;
        };
        let empty_array = OwnedCf::from_create(unsafe {
            CFArrayCreateMutable(ptr::null(), 0, &raw const kCFTypeArrayCallBacks)
        });

        // SAFETY: `services` is an owned CFArrayRef of IOHIDServiceClientRef tied to `self.client`.
        let count = unsafe { CFArrayGetCount(services.as_const_ptr()) };
        let mut live_keyboards: Vec<(*mut c_void, Option<i64>)> = Vec::new();
        for i in 0..count {
            let svc_raw =
                unsafe { CFArrayGetValueAtIndex(services.as_const_ptr(), i) } as *mut c_void;
            if svc_raw.is_null() {
                continue;
            }
            let is_keyboard = unsafe {
                IOHIDServiceClientConformsTo(
                    svc_raw,
                    K_HID_PAGE_GENERIC_DESKTOP,
                    K_HID_USAGE_GD_KEYBOARD,
                ) != 0
            };
            if is_keyboard {
                live_keyboards.push((svc_raw, service_registry_id(svc_raw)));
            }
        }

        self.snapshots.retain(|snap| {
            live_keyboards
                .iter()
                .any(|&(svc_raw, reg_id)| match (snap.registry_id, reg_id) {
                    (Some(a), Some(b)) => a == b,
                    _ => snap.service.as_ptr() == svc_raw,
                })
        });

        let saw_keyboards = !live_keyboards.is_empty();
        for (svc_raw, registry_id) in live_keyboards {
            if let Some(existing_idx) =
                self.snapshots
                    .iter()
                    .position(|snap| match (snap.registry_id, registry_id) {
                        (Some(a), Some(b)) => a == b,
                        _ => snap.service.as_ptr() == svc_raw,
                    })
            {
                let snap = &mut self.snapshots[existing_idx];
                let want_carrier = app_uses_caps || !snap.has_custom_caps_lock_mapping;
                if snap.carrier_applied != want_carrier {
                    if want_carrier {
                        if let Some(updated) = build_carrier_mapping(
                            snap.previous_mapping.as_ref(),
                            &src_key,
                            &dst_key,
                            &src_val,
                            &dst_val,
                        ) && unsafe {
                            IOHIDServiceClientSetProperty(
                                snap.service.as_ptr(),
                                prop_key.as_const_ptr(),
                                updated.as_const_ptr(),
                            ) != 0
                        } {
                            snap.carrier_applied = true;
                        } else {
                            self.snapshots.remove(existing_idx);
                        }
                    } else if restore_snapshot_mapping(
                        snap.service.as_ptr(),
                        snap.previous_mapping.as_ref(),
                        &prop_key,
                        empty_array.as_ref(),
                    ) {
                        snap.carrier_applied = false;
                    }
                }
                continue;
            }

            let Some(retained_svc) = OwnedCf::from_retain(svc_raw.cast_const()) else {
                continue;
            };
            let raw_previous = OwnedCf::from_create(unsafe {
                IOHIDServiceClientCopyProperty(retained_svc.as_ptr(), prop_key.as_const_ptr())
            });
            let (previous_mapping, had_self_residue) =
                sanitize_previous_mapping(raw_previous.as_ref(), &src_key, &dst_key);
            let has_custom = has_custom_caps_lock_mapping(previous_mapping.as_ref(), &src_key);
            let want_carrier = app_uses_caps || !has_custom;

            if want_carrier {
                let Some(updated) = build_carrier_mapping(
                    previous_mapping.as_ref(),
                    &src_key,
                    &dst_key,
                    &src_val,
                    &dst_val,
                ) else {
                    continue;
                };
                let ok = unsafe {
                    IOHIDServiceClientSetProperty(
                        retained_svc.as_ptr(),
                        prop_key.as_const_ptr(),
                        updated.as_const_ptr(),
                    ) != 0
                };
                if ok {
                    self.snapshots.push(ServiceSnapshot {
                        registry_id,
                        service: retained_svc,
                        previous_mapping,
                        has_custom_caps_lock_mapping: has_custom,
                        carrier_applied: true,
                    });
                }
            } else {
                if had_self_residue {
                    let _ = restore_snapshot_mapping(
                        retained_svc.as_ptr(),
                        previous_mapping.as_ref(),
                        &prop_key,
                        empty_array.as_ref(),
                    );
                }
                self.snapshots.push(ServiceSnapshot {
                    registry_id,
                    service: retained_svc,
                    previous_mapping,
                    has_custom_caps_lock_mapping: true,
                    carrier_applied: false,
                });
            }
        }

        if self.snapshots.is_empty() {
            if saw_keyboards {
                self.set_failure_if_empty(
                    "failed to apply CapsLock HID UserKeyMapping to any keyboard",
                );
            } else {
                self.set_failure_if_empty("no HID keyboard devices found");
            }
        } else {
            self.last_error = None;
        }
    }

    fn sync_custom_mappings_for_frontmost(&mut self, apply_carrier: bool) {
        let Some(prop_key) = cf_string("UserKeyMapping") else {
            return;
        };
        let mut any_failed = false;

        if apply_carrier {
            let (Some(src_key), Some(dst_key), Some(src_val), Some(dst_val)) = (
                cf_string("HIDKeyboardModifierMappingSrc"),
                cf_string("HIDKeyboardModifierMappingDst"),
                cf_number_i64(HID_USAGE_CAPS_LOCK),
                cf_number_i64(HID_USAGE_F20_CARRIER),
            ) else {
                return;
            };
            for snap in &mut self.snapshots {
                if !snap.has_custom_caps_lock_mapping || snap.carrier_applied {
                    continue;
                }
                let Some(updated) = build_carrier_mapping(
                    snap.previous_mapping.as_ref(),
                    &src_key,
                    &dst_key,
                    &src_val,
                    &dst_val,
                ) else {
                    any_failed = true;
                    continue;
                };
                let ok = unsafe {
                    IOHIDServiceClientSetProperty(
                        snap.service.as_ptr(),
                        prop_key.as_const_ptr(),
                        updated.as_const_ptr(),
                    ) != 0
                };
                if ok {
                    snap.carrier_applied = true;
                } else {
                    any_failed = true;
                }
            }
        } else {
            let empty_array = OwnedCf::from_create(unsafe {
                CFArrayCreateMutable(ptr::null(), 0, &raw const kCFTypeArrayCallBacks)
            });
            let mut failed_restores: Vec<(i64, Option<OwnedCf>)> = Vec::new();
            for snap in &mut self.snapshots {
                if !snap.has_custom_caps_lock_mapping || !snap.carrier_applied {
                    continue;
                }
                let ok = restore_snapshot_mapping(
                    snap.service.as_ptr(),
                    snap.previous_mapping.as_ref(),
                    &prop_key,
                    empty_array.as_ref(),
                );
                if ok {
                    snap.carrier_applied = false;
                } else {
                    any_failed = true;
                    if let Some(reg_id) = snap.registry_id {
                        let prev_clone = snap
                            .previous_mapping
                            .as_ref()
                            .and_then(|p| OwnedCf::from_retain(p.as_const_ptr()));
                        failed_restores.push((reg_id, prev_clone));
                    }
                }
            }
            if !failed_restores.is_empty() {
                restore_failed_by_registry_id(&failed_restores, &prop_key, empty_array.as_ref());
            }
        }

        if any_failed {
            self.engage_or_refresh(apply_carrier);
        }
    }

    fn restore_mappings_keep_client(&mut self) {
        self.last_error = None;
        let snapshots = std::mem::take(&mut self.snapshots);
        if snapshots.is_empty() {
            return;
        }
        let prop_key = cf_string("UserKeyMapping");
        // Empty CFArray clears UserKeyMapping reliably when prior value was NULL.
        let empty_array = OwnedCf::from_create(unsafe {
            CFArrayCreateMutable(ptr::null(), 0, &raw const kCFTypeArrayCallBacks)
        });
        let mut failed_restores: Vec<(i64, Option<OwnedCf>)> = Vec::new();
        if let Some(ref prop_key) = prop_key {
            for snap in snapshots {
                let ServiceSnapshot {
                    registry_id,
                    service,
                    previous_mapping,
                    carrier_applied,
                    ..
                } = snap;
                if !carrier_applied {
                    drop(service);
                    continue;
                }
                let ok = restore_snapshot_mapping(
                    service.as_ptr(),
                    previous_mapping.as_ref(),
                    prop_key,
                    empty_array.as_ref(),
                );
                drop(service);
                if !ok && let Some(reg_id) = registry_id {
                    failed_restores.push((reg_id, previous_mapping));
                }
            }
        } else {
            drop(snapshots);
        }

        if !failed_restores.is_empty()
            && let Some(ref prop_key) = prop_key
        {
            restore_failed_by_registry_id(&failed_restores, prop_key, empty_array.as_ref());
        }
    }

    fn restore_all(&mut self) {
        drop(self.hotplug_monitor.take());
        self.restore_mappings_keep_client();
        self.client = None;
    }
}

fn restore_failed_by_registry_id(
    failed: &[(i64, Option<OwnedCf>)],
    prop_key: &OwnedCf,
    empty_array: Option<&OwnedCf>,
) {
    let Some(fallback_client) =
        OwnedCf::from_create(unsafe { IOHIDEventSystemClientCreateSimpleClient(ptr::null()) })
    else {
        return;
    };
    let Some(services) = OwnedCf::from_create(unsafe {
        IOHIDEventSystemClientCopyServices(fallback_client.as_ptr())
    }) else {
        return;
    };
    let count = unsafe { CFArrayGetCount(services.as_const_ptr()) };
    for i in 0..count {
        let svc_raw = unsafe { CFArrayGetValueAtIndex(services.as_const_ptr(), i) } as *mut c_void;
        if svc_raw.is_null() {
            continue;
        }
        let Some(reg_id) = service_registry_id(svc_raw) else {
            continue;
        };
        if let Some((_, previous_mapping)) = failed.iter().find(|(id, _)| *id == reg_id) {
            let restore_value = previous_mapping
                .as_ref()
                .map(OwnedCf::as_const_ptr)
                .or_else(|| empty_array.map(OwnedCf::as_const_ptr));
            if let Some(val) = restore_value {
                unsafe {
                    IOHIDServiceClientSetProperty(svc_raw, prop_key.as_const_ptr(), val);
                }
            }
        }
    }
    // Release child services array before parent client.
    drop(services);
    drop(fallback_client);
}

impl Drop for CapsLockHidGuard {
    fn drop(&mut self) {
        self.restore_all();
    }
}

struct OwnedCgEvent(NonNull<c_void>);

impl OwnedCgEvent {
    fn new(ptr: *mut c_void) -> Option<Self> {
        NonNull::new(ptr).map(Self)
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    // CoreGraphics takes ownership of newly created events returned from CGEventTapCallBack.
    fn into_raw(self) -> *mut c_void {
        let this = ManuallyDrop::new(self);
        this.0.as_ptr()
    }
}

impl Drop for OwnedCgEvent {
    fn drop(&mut self) {
        // SAFETY: `self.0` is an owned +1 CGEventRef not transferred to CoreGraphics.
        unsafe { CFRelease(self.0.as_ptr()) };
    }
}

struct OwnedMachPort(NonNull<c_void>);

impl Drop for OwnedMachPort {
    fn drop(&mut self) {
        // SAFETY: `self.0` is our owned CFMachPortRef created by CGEventTapCreate.
        unsafe {
            CFMachPortInvalidate(self.0.as_ptr());
            CFRelease(self.0.as_ptr());
        }
    }
}

struct OwnedRunLoopSource(NonNull<c_void>);

impl Drop for OwnedRunLoopSource {
    fn drop(&mut self) {
        // SAFETY: `self.0` was added to the main RunLoop in `start_on_main`.
        unsafe {
            CFRunLoopRemoveSource(CFRunLoopGetMain(), self.0.as_ptr(), kCFRunLoopCommonModes);
            CFRunLoopSourceInvalidate(self.0.as_ptr());
            CFRelease(self.0.as_ptr());
        }
    }
}

struct OwnedRunLoopTimer(NonNull<c_void>);

impl Drop for OwnedRunLoopTimer {
    fn drop(&mut self) {
        // SAFETY: `self.0` was added to the main RunLoop in `start_on_main`.
        unsafe {
            CFRunLoopRemoveTimer(CFRunLoopGetMain(), self.0.as_ptr(), kCFRunLoopCommonModes);
            CFRunLoopTimerInvalidate(self.0.as_ptr());
            CFRelease(self.0.as_ptr());
        }
    }
}

struct TapState {
    engine: KeyMappingEngine,
    tap: Option<OwnedMachPort>,
    source: Option<OwnedRunLoopSource>,
    watchdog: Option<OwnedRunLoopTimer>,
    workspace_observer: Option<OwnedWorkspaceObserver>,
    synthetic_source: Option<OwnedCf>,
    caps_lock_hid: CapsLockHidGuard,
    frontmost_bundle_id: Option<String>,
    active_owner: Option<String>,
    active_lease_id: Option<String>,
    stopped: StatusCode,
    generation: u64,
    paused_for_secure_input: bool,
    hid_sync_pending: bool,
    hid_refresh_pending: bool,
}

impl TapState {
    fn new() -> Self {
        Self {
            engine: KeyMappingEngine::default(),
            tap: None,
            source: None,
            watchdog: None,
            workspace_observer: None,
            synthetic_source: None,
            caps_lock_hid: CapsLockHidGuard::default(),
            frontmost_bundle_id: None,
            active_owner: None,
            active_lease_id: None,
            stopped: StatusCode::Inactive,
            generation: 0,
            paused_for_secure_input: false,
            hid_sync_pending: false,
            hid_refresh_pending: false,
        }
    }

    fn is_running(&self) -> bool {
        self.tap.is_some()
    }
}

impl Drop for TapState {
    fn drop(&mut self) {
        drop(self.watchdog.take());
        drop(self.source.take());
        drop(self.tap.take());
        drop(self.workspace_observer.take());
        self.caps_lock_hid.restore_all();
        let releases = self.engine.clear_rules();
        let synthetic_source = self.synthetic_source.take();
        post_output_events_global(synthetic_source.as_ref(), &releases);
    }
}

thread_local! {
    static STATE: RefCell<TapState> = RefCell::new(TapState::new());
}

fn physical_modifiers_from_flags(flags: u64) -> PhysicalModifiers {
    let mut generic = 0u8;
    for (bit, &mask) in MODIFIER_FLAGS.iter().enumerate() {
        if (flags & mask) != 0 {
            generic |= 1u8 << bit;
        }
    }
    let mut sides = 0u8;
    for &(side_bit, device_mask, _) in &SIDE_DEVICE_FLAGS {
        if (flags & device_mask) != 0 {
            sides |= side_bit;
        }
    }
    PhysicalModifiers::new(sides, generic)
}

fn side_or_generic_pressed(flags: u64, this_side: u64, both_sides: u64, generic_mask: u64) -> bool {
    if (flags & this_side) != 0 {
        true
    } else if (flags & both_sides) == 0 {
        (flags & generic_mask) != 0
    } else {
        false
    }
}

fn modifier_pressed_from_flags(key: u16, flags: u64) -> Option<bool> {
    match key {
        KEY_LEFT_SHIFT => Some(side_or_generic_pressed(
            flags,
            NX_DEVICELSHIFTKEYMASK,
            NX_DEVICELSHIFTKEYMASK | NX_DEVICERSHIFTKEYMASK,
            K_CG_EVENT_FLAG_MASK_SHIFT,
        )),
        KEY_RIGHT_SHIFT => Some(side_or_generic_pressed(
            flags,
            NX_DEVICERSHIFTKEYMASK,
            NX_DEVICELSHIFTKEYMASK | NX_DEVICERSHIFTKEYMASK,
            K_CG_EVENT_FLAG_MASK_SHIFT,
        )),
        KEY_LEFT_CONTROL => Some(side_or_generic_pressed(
            flags,
            NX_DEVICELCTLKEYMASK,
            NX_DEVICELCTLKEYMASK | NX_DEVICERCTLKEYMASK,
            K_CG_EVENT_FLAG_MASK_CONTROL,
        )),
        KEY_RIGHT_CONTROL => Some(side_or_generic_pressed(
            flags,
            NX_DEVICERCTLKEYMASK,
            NX_DEVICELCTLKEYMASK | NX_DEVICERCTLKEYMASK,
            K_CG_EVENT_FLAG_MASK_CONTROL,
        )),
        KEY_LEFT_OPTION => Some(side_or_generic_pressed(
            flags,
            NX_DEVICELALTKEYMASK,
            NX_DEVICELALTKEYMASK | NX_DEVICERALTKEYMASK,
            K_CG_EVENT_FLAG_MASK_ALTERNATE,
        )),
        KEY_RIGHT_OPTION => Some(side_or_generic_pressed(
            flags,
            NX_DEVICERALTKEYMASK,
            NX_DEVICELALTKEYMASK | NX_DEVICERALTKEYMASK,
            K_CG_EVENT_FLAG_MASK_ALTERNATE,
        )),
        KEY_LEFT_COMMAND => Some(side_or_generic_pressed(
            flags,
            NX_DEVICELCMDKEYMASK,
            NX_DEVICELCMDKEYMASK | NX_DEVICERCMDKEYMASK,
            K_CG_EVENT_FLAG_MASK_COMMAND,
        )),
        KEY_RIGHT_COMMAND => Some(side_or_generic_pressed(
            flags,
            NX_DEVICERCMDKEYMASK,
            NX_DEVICELCMDKEYMASK | NX_DEVICERCMDKEYMASK,
            K_CG_EVENT_FLAG_MASK_COMMAND,
        )),
        _ => None,
    }
}

fn flags_from_effective(alpha_shift_flag: u64, effective: EffectiveModifiers) -> u64 {
    let mut flags = alpha_shift_flag & K_CG_EVENT_FLAG_MASK_ALPHA_SHIFT;
    for &(side_bit, device_mask, generic_mask) in &SIDE_DEVICE_FLAGS {
        if (effective.sides & side_bit) != 0 {
            flags |= device_mask | generic_mask;
        }
    }
    for (bit, &generic_mask) in MODIFIER_FLAGS.iter().enumerate() {
        if (effective.generic & (1u8 << bit)) != 0 {
            flags |= generic_mask;
        }
    }
    flags
}

fn merge_flags_preserving_non_modifiers(input_flags: u64, effective: EffectiveModifiers) -> u64 {
    (input_flags & !ALL_MODIFIER_FLAG_MASK) | flags_from_effective(0, effective)
}

fn build_cg_event(
    source: *const c_void,
    output: OutputEvent,
    alpha_shift_flag: u64,
    timestamp: u64,
) -> Option<OwnedCgEvent> {
    match output {
        OutputEvent::KeyDown {
            key,
            modifiers,
            is_repeat,
        } => {
            let ev = OwnedCgEvent::new(unsafe { CGEventCreateKeyboardEvent(source, key, true) })?;
            let flags = flags_from_effective(alpha_shift_flag, modifiers);
            unsafe {
                CGEventSetTimestamp(ev.as_ptr(), timestamp);
                CGEventSetFlags(ev.as_ptr(), flags);
                if is_repeat {
                    CGEventSetIntegerValueField(ev.as_ptr(), K_CG_KEYBOARD_EVENT_AUTOREPEAT, 1);
                }
                CGEventSetIntegerValueField(
                    ev.as_ptr(),
                    K_CG_EVENT_SOURCE_USER_DATA,
                    SYNTHETIC_EVENT_USER_DATA,
                );
            }
            Some(ev)
        }
        OutputEvent::KeyUp { key, modifiers } => {
            let ev = OwnedCgEvent::new(unsafe { CGEventCreateKeyboardEvent(source, key, false) })?;
            let flags = flags_from_effective(alpha_shift_flag, modifiers);
            unsafe {
                CGEventSetTimestamp(ev.as_ptr(), timestamp);
                CGEventSetFlags(ev.as_ptr(), flags);
                CGEventSetIntegerValueField(
                    ev.as_ptr(),
                    K_CG_EVENT_SOURCE_USER_DATA,
                    SYNTHETIC_EVENT_USER_DATA,
                );
            }
            Some(ev)
        }
        OutputEvent::FlagsChanged {
            key,
            pressed,
            modifiers,
        } => {
            let ev =
                OwnedCgEvent::new(unsafe { CGEventCreateKeyboardEvent(source, key, pressed) })?;
            let flags = flags_from_effective(alpha_shift_flag, modifiers);
            unsafe {
                CGEventSetType(ev.as_ptr(), K_CG_EVENT_FLAGS_CHANGED);
                CGEventSetTimestamp(ev.as_ptr(), timestamp);
                CGEventSetFlags(ev.as_ptr(), flags);
                CGEventSetIntegerValueField(
                    ev.as_ptr(),
                    K_CG_EVENT_SOURCE_USER_DATA,
                    SYNTHETIC_EVENT_USER_DATA,
                );
            }
            Some(ev)
        }
    }
}

fn post_output_events_global(source: Option<&OwnedCf>, events: &[OutputEvent]) {
    if events.is_empty() {
        return;
    }
    let fallback;
    let source_ptr = match source {
        Some(owned) => owned.as_const_ptr(),
        None => {
            fallback = OwnedCf::from_create(unsafe {
                CGEventSourceCreate(K_CG_EVENT_SOURCE_STATE_PRIVATE)
            });
            let Some(ref owned) = fallback else {
                return;
            };
            owned.as_const_ptr()
        }
    };
    let now = unsafe { clock_gettime_nsec_np(libc::CLOCK_UPTIME_RAW) };
    for &output in events {
        if let Some(ev) = build_cg_event(source_ptr, output, 0, now) {
            unsafe {
                CGEventPost(K_CG_ANNOTATED_SESSION_EVENT_TAP, ev.as_ptr());
            }
        }
    }
}

fn is_secure_event_input_enabled() -> bool {
    unsafe { IsSecureEventInputEnabled() != 0 }
}

fn has_event_tap_permissions() -> bool {
    unsafe { CGPreflightListenEventAccess() && CGPreflightPostEventAccess() }
}

fn fatal_revoke_reason(status: StatusCode) -> Option<RevokeReason> {
    match status {
        StatusCode::PermissionRequired => Some(RevokeReason::PermissionRevoked),
        StatusCode::Unavailable => Some(RevokeReason::Unavailable),
        _ => None,
    }
}

fn stop_on_main(reason: StatusCode) {
    let (
        watchdog,
        source,
        tap,
        observer,
        synthetic_source,
        mut hid_guard,
        releases,
        cleared_lease_id,
    ) = STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        let watchdog = state.watchdog.take();
        let source = state.source.take();
        let tap = state.tap.take();
        let observer = state.workspace_observer.take();
        let synthetic_source = state.synthetic_source.take();
        let hid_guard = std::mem::take(&mut state.caps_lock_hid);
        let releases = state.engine.clear_rules();
        state.frontmost_bundle_id = None;
        state.active_owner = None;
        let cleared_lease_id = state.active_lease_id.take();
        state.stopped = reason;
        state.generation = state.generation.wrapping_add(1);
        state.paused_for_secure_input = false;
        state.hid_sync_pending = false;
        state.hid_refresh_pending = false;
        (
            watchdog,
            source,
            tap,
            observer,
            synthetic_source,
            hid_guard,
            releases,
            cleared_lease_id,
        )
    });
    // Drop handles, restore HID mappings, post releases, and revoke lease outside STATE borrow
    // so re-entrant RunLoop or revoke callbacks cannot double-borrow the RefCell.
    drop(watchdog);
    drop(source);
    drop(tap);
    drop(observer);
    hid_guard.restore_all();
    post_output_events_global(synthetic_source.as_ref(), &releases);
    drop(synthetic_source);

    if let (Some(lease_id), Some(revoke_reason)) = (cleared_lease_id, fatal_revoke_reason(reason)) {
        revoke_lease_by_id(&lease_id, revoke_reason);
    }
}

fn start_on_main() -> bool {
    // Dedicated private event source isolates synthetic events from CombinedSessionState.
    let Some(synthetic_source) =
        OwnedCf::from_create(unsafe { CGEventSourceCreate(K_CG_EVENT_SOURCE_STATE_PRIVATE) })
    else {
        return false;
    };

    let mask = (1u64 << K_CG_EVENT_KEY_DOWN)
        | (1u64 << K_CG_EVENT_KEY_UP)
        | (1u64 << K_CG_EVENT_FLAGS_CHANGED);
    let Some(tap_ptr) = NonNull::new(unsafe {
        CGEventTapCreate(
            K_CG_SESSION_EVENT_TAP,
            K_CG_HEAD_INSERT_EVENT_TAP,
            K_CG_EVENT_TAP_OPTION_DEFAULT,
            mask,
            tap_callback,
            ptr::null_mut(),
        )
    }) else {
        return false;
    };
    let tap = OwnedMachPort(tap_ptr);

    let Some(source_ptr) =
        NonNull::new(unsafe { CFMachPortCreateRunLoopSource(ptr::null(), tap.0.as_ptr(), 0) })
    else {
        return false;
    };
    unsafe {
        CFRunLoopAddSource(
            CFRunLoopGetMain(),
            source_ptr.as_ptr(),
            kCFRunLoopCommonModes,
        );
    }
    let source = OwnedRunLoopSource(source_ptr);

    // Secure Input can withhold key-up events entirely; poll even while idle.
    let Some(timer_ptr) = NonNull::new(unsafe {
        CFRunLoopTimerCreate(
            ptr::null(),
            CFAbsoluteTimeGetCurrent() + WATCHDOG_INTERVAL_SECS,
            WATCHDOG_INTERVAL_SECS,
            0,
            0,
            watchdog_callback,
            ptr::null_mut(),
        )
    }) else {
        return false;
    };
    unsafe {
        CFRunLoopAddTimer(
            CFRunLoopGetMain(),
            timer_ptr.as_ptr(),
            kCFRunLoopCommonModes,
        );
    }
    let watchdog = OwnedRunLoopTimer(timer_ptr);
    let frontmost = read_current_frontmost_bundle_id_on_main();
    let observer = install_frontmost_observer_on_main();

    STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        state.generation = state.generation.wrapping_add(1);
        state.tap = Some(tap);
        state.source = Some(source);
        state.watchdog = Some(watchdog);
        state.workspace_observer = Some(observer);
        state.synthetic_source = Some(synthetic_source);
        state.frontmost_bundle_id = frontmost;
        state.paused_for_secure_input = false;
    });
    true
}

fn schedule_stop_on_main(expected_generation: u64, reason: StatusCode) {
    // Keep IOKit IPC, NSWorkspace teardown, and LeaseRegistry locking off CGEventTapCallBack.
    DispatchQueue::main().exec_async(move || {
        if MainThreadMarker::new().is_none() {
            return;
        }
        let matches_generation = STATE.with(|cell| {
            let state = cell.borrow();
            state.is_running() && state.generation == expected_generation
        });
        if matches_generation {
            stop_on_main(reason);
        }
    });
}

fn release_all_on_main() {
    let (synthetic_source, releases) = STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        let releases = state.engine.release_all();
        let src = if releases.is_empty() {
            None
        } else {
            state
                .synthetic_source
                .as_ref()
                .and_then(|s| OwnedCf::from_retain(s.as_const_ptr()))
        };
        (src, releases)
    });
    post_output_events_global(synthetic_source.as_ref(), &releases);
}

fn with_hid_system_connect(f: impl FnOnce(u32)) {
    // SAFETY: opens public IOHIDSystem parameter connect, invokes `f`, then closes & releases.
    unsafe {
        let matching = IOServiceMatching(c"IOHIDSystem".as_ptr());
        if matching.is_null() {
            return;
        }
        // IOServiceGetMatchingService consumes one reference to `matching`.
        let service = IOServiceGetMatchingService(K_IO_MAIN_PORT_DEFAULT, matching);
        if service == 0 {
            return;
        }
        let mut connect: u32 = 0;
        let open_kr = IOServiceOpen(
            service,
            mach_task_self_,
            K_IO_HID_PARAM_CONNECT_TYPE,
            &raw mut connect,
        );
        IOObjectRelease(service);
        if open_kr != KERN_SUCCESS || connect == 0 {
            return;
        }
        f(connect);
        IOServiceClose(connect);
    }
}

fn clear_caps_lock_state_if_on_on_main() {
    with_hid_system_connect(|connect| unsafe {
        let mut current = false;
        if IOHIDGetModifierLockState(connect, K_IO_HID_CAPS_LOCK_STATE, &raw mut current)
            == KERN_SUCCESS
            && current
        {
            let _ = IOHIDSetModifierLockState(connect, K_IO_HID_CAPS_LOCK_STATE, false);
        }
    });
}

fn toggle_caps_lock_state_on_main() {
    with_hid_system_connect(|connect| unsafe {
        let mut current = false;
        if IOHIDGetModifierLockState(connect, K_IO_HID_CAPS_LOCK_STATE, &raw mut current)
            == KERN_SUCCESS
        {
            let _ = IOHIDSetModifierLockState(connect, K_IO_HID_CAPS_LOCK_STATE, !current);
        }
    });
}

fn toggle_caps_lock_state_async() {
    // Never perform synchronous IOKit IPC inside CGEventTapCallBack.
    DispatchQueue::main().exec_async(|| {
        if MainThreadMarker::new().is_some() {
            toggle_caps_lock_state_on_main();
        }
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HidSyncDecision {
    None,
    ReleaseAll,
    PauseKeepClient,
    Engage {
        clear_caps_lock: bool,
        app_uses_caps: bool,
    },
    SyncCustomMappings {
        apply_carrier: bool,
        clear_caps_lock: bool,
    },
}

#[derive(Debug, Clone, Copy)]
struct HidSyncInput {
    running: bool,
    uses_caps_lock: bool,
    uses_caps_lock_for_frontmost: bool,
    secure_input: bool,
    has_resources: bool,
    is_active: bool,
    has_failure: bool,
    custom_mappings_need_sync: bool,
    force_refresh: bool,
}

fn decide_hid_sync(input: HidSyncInput) -> HidSyncDecision {
    if !input.running || !input.uses_caps_lock {
        return if input.has_resources {
            HidSyncDecision::ReleaseAll
        } else {
            HidSyncDecision::None
        };
    }
    if input.secure_input {
        return if input.is_active {
            HidSyncDecision::PauseKeepClient
        } else {
            HidSyncDecision::None
        };
    }
    if (!input.is_active && !input.has_failure) || input.force_refresh {
        HidSyncDecision::Engage {
            clear_caps_lock: input.uses_caps_lock_for_frontmost,
            app_uses_caps: input.uses_caps_lock_for_frontmost,
        }
    } else if input.custom_mappings_need_sync {
        HidSyncDecision::SyncCustomMappings {
            apply_carrier: input.uses_caps_lock_for_frontmost,
            clear_caps_lock: input.uses_caps_lock_for_frontmost,
        }
    } else {
        HidSyncDecision::None
    }
}

enum HidSyncAction {
    Engage {
        clear_caps_lock: bool,
        app_uses_caps: bool,
        guard: CapsLockHidGuard,
    },
    SyncCustomMappings {
        apply_carrier: bool,
        clear_caps_lock: bool,
        guard: CapsLockHidGuard,
    },
    PauseKeepClient(CapsLockHidGuard),
    ReleaseAll(CapsLockHidGuard),
}

fn sync_caps_lock_hid_on_main(secure_input: bool, force_refresh: bool) {
    let action = STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        let app_uses_caps = state
            .engine
            .uses_caps_lock_for_app(state.frontmost_bundle_id.as_deref());
        let decision = decide_hid_sync(HidSyncInput {
            running: state.is_running(),
            uses_caps_lock: state.engine.uses_caps_lock(),
            uses_caps_lock_for_frontmost: app_uses_caps,
            secure_input,
            has_resources: state.caps_lock_hid.has_resources(),
            is_active: state.caps_lock_hid.is_active(),
            has_failure: state.caps_lock_hid.failure_detail().is_some(),
            custom_mappings_need_sync: state.caps_lock_hid.custom_mappings_need_sync(app_uses_caps),
            force_refresh,
        });
        match decision {
            HidSyncDecision::None => None,
            HidSyncDecision::ReleaseAll => Some(HidSyncAction::ReleaseAll(std::mem::take(
                &mut state.caps_lock_hid,
            ))),
            HidSyncDecision::PauseKeepClient => Some(HidSyncAction::PauseKeepClient(
                std::mem::take(&mut state.caps_lock_hid),
            )),
            HidSyncDecision::Engage {
                clear_caps_lock,
                app_uses_caps,
            } => Some(HidSyncAction::Engage {
                clear_caps_lock,
                app_uses_caps,
                guard: std::mem::take(&mut state.caps_lock_hid),
            }),
            HidSyncDecision::SyncCustomMappings {
                apply_carrier,
                clear_caps_lock,
            } => Some(HidSyncAction::SyncCustomMappings {
                apply_carrier,
                clear_caps_lock,
                guard: std::mem::take(&mut state.caps_lock_hid),
            }),
        }
    });

    let mut reschedule_sync = false;
    match action {
        None => {}
        Some(HidSyncAction::ReleaseAll(mut guard)) => {
            guard.restore_all();
        }
        Some(HidSyncAction::PauseKeepClient(mut guard)) => {
            guard.restore_mappings_keep_client();
            let rejected = STATE.with(|cell| {
                let mut state = cell.borrow_mut();
                if state.is_running()
                    && state.engine.uses_caps_lock()
                    && !state.caps_lock_hid.has_resources()
                {
                    state.caps_lock_hid = guard;
                    None
                } else {
                    Some(guard)
                }
            });
            if let Some(mut stale) = rejected {
                stale.restore_all();
            }
        }
        Some(HidSyncAction::Engage {
            clear_caps_lock,
            app_uses_caps,
            mut guard,
        }) => {
            // Clear latched CapsLock lock state before UserKeyMapping intercepts physical CapsLock.
            if clear_caps_lock {
                clear_caps_lock_state_if_on_on_main();
            }
            guard.engage_or_refresh(app_uses_caps);
            let latest_secure = is_secure_event_input_enabled();
            let rejected = STATE.with(|cell| {
                let mut state = cell.borrow_mut();
                let still_wanted =
                    state.is_running() && !latest_secure && state.engine.uses_caps_lock();
                if still_wanted && !state.caps_lock_hid.has_resources() {
                    let latest_app_uses = state
                        .engine
                        .uses_caps_lock_for_app(state.frontmost_bundle_id.as_deref());
                    reschedule_sync = guard.custom_mappings_need_sync(latest_app_uses);
                    state.caps_lock_hid = guard;
                    None
                } else {
                    Some(guard)
                }
            });
            if let Some(mut stale) = rejected {
                stale.restore_all();
            }
        }
        Some(HidSyncAction::SyncCustomMappings {
            apply_carrier,
            clear_caps_lock,
            mut guard,
        }) => {
            if clear_caps_lock {
                clear_caps_lock_state_if_on_on_main();
            }
            guard.sync_custom_mappings_for_frontmost(apply_carrier);
            let latest_secure = is_secure_event_input_enabled();
            let rejected = STATE.with(|cell| {
                let mut state = cell.borrow_mut();
                let still_wanted =
                    state.is_running() && !latest_secure && state.engine.uses_caps_lock();
                if still_wanted && !state.caps_lock_hid.has_resources() {
                    let latest_app_uses = state
                        .engine
                        .uses_caps_lock_for_app(state.frontmost_bundle_id.as_deref());
                    reschedule_sync = guard.custom_mappings_need_sync(latest_app_uses);
                    state.caps_lock_hid = guard;
                    None
                } else {
                    Some(guard)
                }
            });
            if let Some(mut stale) = rejected {
                stale.restore_all();
            }
        }
    }
    if reschedule_sync {
        schedule_caps_lock_hid_sync(false);
    }
}

fn handle_frontmost_app_changed_on_main(bundle_id: Option<String>) {
    let secure_input = is_secure_event_input_enabled();
    let (release_caps_lock, clear_caps_lock, needs_custom_hid_sync) = STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        state.frontmost_bundle_id = bundle_id;
        if !state.is_running() {
            return (false, false, false);
        }
        let app_uses_caps = state
            .engine
            .uses_caps_lock_for_app(state.frontmost_bundle_id.as_deref());
        let release_caps = !app_uses_caps && state.engine.is_key_active(KEY_CAPS_LOCK);
        let needs_custom_sync =
            !secure_input && state.caps_lock_hid.custom_mappings_need_sync(app_uses_caps);
        let clear_caps = !needs_custom_sync
            && !secure_input
            && app_uses_caps
            && state.caps_lock_hid.has_carrier_applied();
        (release_caps, clear_caps, needs_custom_sync)
    });
    if release_caps_lock {
        release_all_on_main();
    }
    if needs_custom_hid_sync {
        schedule_caps_lock_hid_sync(false);
    } else if clear_caps_lock {
        clear_caps_lock_state_if_on_on_main();
    }
}

fn schedule_caps_lock_hid_sync(force_refresh: bool) {
    let should_dispatch = STATE.with(|cell| {
        let Ok(mut state) = cell.try_borrow_mut() else {
            return true;
        };
        if !state.is_running() {
            return false;
        }
        if force_refresh {
            if state.hid_refresh_pending {
                return false;
            }
            state.hid_refresh_pending = true;
        } else {
            if state.hid_sync_pending {
                return false;
            }
            state.hid_sync_pending = true;
        }
        true
    });
    if should_dispatch {
        DispatchQueue::main().exec_async(move || {
            if MainThreadMarker::new().is_some() {
                STATE.with(|cell| {
                    let mut state = cell.borrow_mut();
                    if force_refresh {
                        state.hid_refresh_pending = false;
                    } else {
                        state.hid_sync_pending = false;
                    }
                });
                sync_caps_lock_hid_on_main(is_secure_event_input_enabled(), force_refresh);
            }
        });
    }
}

unsafe extern "C" fn hid_device_changed_callback(
    _context: *mut c_void,
    _result: i32,
    _sender: *mut c_void,
    _device: *mut c_void,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        schedule_caps_lock_hid_sync(true);
    }));
}

fn translate_event(proxy: *mut c_void, event_type: u32, event: *mut c_void) -> *mut c_void {
    let raw_key = unsafe { CGEventGetIntegerValueField(event, K_CG_KEYBOARD_EVENT_KEYCODE) };
    if !(0..KEY_COUNT as i64).contains(&raw_key) {
        return event;
    }
    let raw_key = raw_key as u16;
    let timestamp = unsafe { CGEventGetTimestamp(event) };
    let timestamp_ms = timestamp / 1_000_000;
    let input_flags = unsafe { CGEventGetFlags(event) };
    let alpha_shift_flag = input_flags & K_CG_EVENT_FLAG_MASK_ALPHA_SHIFT;
    let physical_mods = physical_modifiers_from_flags(input_flags);

    let (
        is_carrier_event,
        is_autorepeat,
        needs_hid_sync,
        needs_hid_refresh,
        synthetic_source,
        decision,
    ) = STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        let mut needs_sync = false;
        if state.paused_for_secure_input {
            state.paused_for_secure_input = false;
            needs_sync = state.engine.uses_caps_lock() && !state.caps_lock_hid.is_active();
        }

        let is_carrier = state.caps_lock_hid.has_carrier_applied()
            && raw_key == KEY_CAPSLOCK_CARRIER
            && (event_type == K_CG_EVENT_KEY_DOWN || event_type == K_CG_EVENT_KEY_UP);
        let logical_key = if is_carrier { KEY_CAPS_LOCK } else { raw_key };

        if event_type == K_CG_EVENT_FLAGS_CHANGED && logical_key == KEY_CAPS_LOCK {
            // Native macOS CapsLock FlagsChanged uses latched ALPHA_SHIFT semantics without
            // key-up; pass through and trigger async HID refresh for newly attached keyboards.
            let needs_refresh = state.engine.uses_caps_lock()
                && (!state.caps_lock_hid.is_active()
                    || state
                        .engine
                        .uses_caps_lock_for_app(state.frontmost_bundle_id.as_deref()));
            return (
                false,
                false,
                needs_sync,
                needs_refresh,
                None,
                EngineDecision::PassThrough,
            );
        }

        let mut autorepeat = false;
        let input_event = match event_type {
            K_CG_EVENT_KEY_DOWN => {
                autorepeat = unsafe {
                    CGEventGetIntegerValueField(event, K_CG_KEYBOARD_EVENT_AUTOREPEAT) != 0
                };
                InputEvent::KeyDown {
                    key: logical_key,
                    physical_mods,
                    is_autorepeat: autorepeat,
                    timestamp_ms,
                }
            }
            K_CG_EVENT_KEY_UP => InputEvent::KeyUp {
                key: logical_key,
                physical_mods,
                timestamp_ms,
            },
            K_CG_EVENT_FLAGS_CHANGED => {
                let Some(pressed) = modifier_pressed_from_flags(logical_key, input_flags) else {
                    return (
                        false,
                        false,
                        needs_sync,
                        false,
                        None,
                        EngineDecision::PassThrough,
                    );
                };
                InputEvent::FlagsChanged {
                    key: logical_key,
                    pressed,
                    physical_mods,
                    timestamp_ms,
                }
            }
            _ => {
                return (
                    false,
                    false,
                    needs_sync,
                    false,
                    None,
                    EngineDecision::PassThrough,
                );
            }
        };

        let state = &mut *state;
        let frontmost = state.frontmost_bundle_id.as_deref();
        let decision = state.engine.handle_event(input_event, frontmost);
        let synthetic_source = match &decision {
            EngineDecision::Replace(outputs) if !outputs.is_empty() => state
                .synthetic_source
                .as_ref()
                .and_then(|s| OwnedCf::from_retain(s.as_const_ptr())),
            _ => None,
        };
        (
            is_carrier,
            autorepeat,
            needs_sync,
            false,
            synthetic_source,
            decision,
        )
    });

    if needs_hid_refresh {
        schedule_caps_lock_hid_sync(true);
    } else if needs_hid_sync {
        schedule_caps_lock_hid_sync(false);
    }

    match decision {
        EngineDecision::PassThrough => {
            if is_carrier_event {
                if event_type == K_CG_EVENT_KEY_DOWN && !is_autorepeat {
                    toggle_caps_lock_state_async();
                }
                ptr::null_mut()
            } else {
                event
            }
        }
        EngineDecision::ModifyFlags(effective) => {
            if is_carrier_event {
                if event_type == K_CG_EVENT_KEY_DOWN && !is_autorepeat {
                    toggle_caps_lock_state_async();
                }
                return ptr::null_mut();
            }
            let new_flags = merge_flags_preserving_non_modifiers(input_flags, effective);
            unsafe { CGEventSetFlags(event, new_flags) };
            event
        }
        EngineDecision::Replace(outputs) => {
            let Some(ref src) = synthetic_source else {
                return ptr::null_mut();
            };
            match outputs.as_slice() {
                [] => ptr::null_mut(),
                [single] => {
                    build_cg_event(src.as_const_ptr(), *single, alpha_shift_flag, timestamp)
                        .map_or(ptr::null_mut(), OwnedCgEvent::into_raw)
                }
                many => {
                    for &output in many {
                        if let Some(ev) =
                            build_cg_event(src.as_const_ptr(), output, alpha_shift_flag, timestamp)
                        {
                            // SAFETY: `proxy` is live for the duration of `tap_callback`,
                            // and STATE borrow was already dropped above.
                            unsafe { CGEventTapPostEvent(proxy, ev.as_ptr()) };
                        }
                    }
                    ptr::null_mut()
                }
            }
        }
    }
}

fn handle_tap_timeout_on_main() {
    release_all_on_main();
    let (tap_ptr, generation) = STATE.with(|cell| {
        let state = cell.borrow();
        (
            state.tap.as_ref().map(|tap| tap.0.as_ptr()),
            state.generation,
        )
    });
    let Some(tap_ptr) = tap_ptr else {
        return;
    };
    if !has_event_tap_permissions() {
        schedule_stop_on_main(generation, StatusCode::PermissionRequired);
        return;
    }
    let reenabled = unsafe {
        CGEventTapEnable(tap_ptr, true);
        CGEventTapIsEnabled(tap_ptr)
    };
    if !reenabled {
        schedule_stop_on_main(generation, StatusCode::Unavailable);
    }
}

unsafe extern "C" fn tap_callback(
    proxy: *mut c_void,
    event_type: u32,
    event: *mut c_void,
    _user_info: *mut c_void,
) -> *mut c_void {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // macOS can deliver tap-disabled notifications with a null event pointer.
        if event_type == K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT {
            handle_tap_timeout_on_main();
            return event;
        }
        if event_type == K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT {
            release_all_on_main();
            let generation = STATE.with(|cell| cell.borrow().generation);
            schedule_stop_on_main(generation, StatusCode::Unavailable);
            return event;
        }
        if event.is_null() {
            return event;
        }
        if unsafe { CGEventGetIntegerValueField(event, K_CG_EVENT_SOURCE_USER_DATA) }
            == SYNTHETIC_EVENT_USER_DATA
        {
            return event;
        }
        if is_secure_event_input_enabled() {
            let (needs_release, needs_hid_pause) = STATE.with(|cell| {
                let mut state = cell.borrow_mut();
                let needs_release = state.engine.has_active_keys();
                let needs_hid_pause =
                    !state.paused_for_secure_input && state.caps_lock_hid.is_active();
                state.paused_for_secure_input = true;
                (needs_release, needs_hid_pause)
            });
            if needs_release {
                release_all_on_main();
            }
            if needs_hid_pause {
                schedule_caps_lock_hid_sync(false);
            }
            return event;
        }

        if event_type != K_CG_EVENT_KEY_DOWN
            && event_type != K_CG_EVENT_KEY_UP
            && event_type != K_CG_EVENT_FLAGS_CHANGED
        {
            return event;
        }
        translate_event(proxy, event_type, event)
    }))
    .unwrap_or(event)
}

unsafe extern "C" fn watchdog_callback(_timer: *mut c_void, _info: *mut c_void) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = observe_status_on_main(None);
    }));
}

fn visible_lease_for(state: &TapState, caller_owner: Option<&str>) -> Option<String> {
    match caller_owner {
        Some(owner) if state.active_owner.as_deref() == Some(owner) => {
            state.active_lease_id.clone()
        }
        None => state.active_lease_id.clone(),
        _ => None,
    }
}

fn running_status_snapshot(
    rule_count: usize,
    active_lease_id: Option<String>,
    secure_input: bool,
    uses_caps_lock: bool,
    hid_active: bool,
    hid_failure_detail: Option<&str>,
) -> StatusSnapshot {
    if secure_input {
        return StatusSnapshot {
            supported: true,
            status: StatusCode::SecureInput,
            rule_count,
            active_lease_id,
            error: None,
        };
    }
    if uses_caps_lock && !hid_active {
        return StatusSnapshot {
            supported: true,
            status: StatusCode::HidMappingUnavailable,
            rule_count,
            active_lease_id,
            error: Some(
                hid_failure_detail
                    .unwrap_or("CapsLock HID UserKeyMapping is unavailable")
                    .to_owned(),
            ),
        };
    }
    StatusSnapshot {
        supported: true,
        status: StatusCode::Active,
        rule_count,
        active_lease_id,
        error: None,
    }
}

fn active_status_snapshot(
    state: &TapState,
    caller_owner: Option<&str>,
    secure_input: bool,
) -> StatusSnapshot {
    if !state.is_running() {
        return StatusSnapshot {
            supported: true,
            status: state.stopped,
            rule_count: 0,
            active_lease_id: None,
            error: None,
        };
    }
    running_status_snapshot(
        state.engine.rule_count(),
        visible_lease_for(state, caller_owner),
        secure_input,
        state.engine.uses_caps_lock(),
        state.caps_lock_hid.is_active(),
        state.caps_lock_hid.failure_detail(),
    )
}

fn observe_status_on_main(caller_owner: Option<&str>) -> StatusSnapshot {
    // macOS caches negative CGPreflight* results per process until relaunch; never query
    // TCC preflight while stopped/ungranted or child-probe isolation breaks.
    let stopped = STATE.with(|cell| {
        let state = cell.borrow();
        (!state.is_running()).then_some(state.stopped)
    });
    if let Some(status) = stopped {
        return StatusSnapshot {
            supported: true,
            status,
            rule_count: 0,
            active_lease_id: None,
            error: None,
        };
    }

    if !has_event_tap_permissions() {
        stop_on_main(StatusCode::PermissionRequired);
        return StatusSnapshot {
            supported: true,
            status: StatusCode::PermissionRequired,
            rule_count: 0,
            active_lease_id: None,
            error: None,
        };
    }

    let secure_input = is_secure_event_input_enabled();
    if secure_input {
        STATE.with(|cell| cell.borrow_mut().paused_for_secure_input = true);
        release_all_on_main();
        sync_caps_lock_hid_on_main(true, false);
        return STATE.with(|cell| active_status_snapshot(&cell.borrow(), caller_owner, true));
    }

    STATE.with(|cell| cell.borrow_mut().paused_for_secure_input = false);
    sync_caps_lock_hid_on_main(false, false);

    STATE.with(|cell| active_status_snapshot(&cell.borrow(), caller_owner, false))
}

fn deactivate_for_lease_on_main(lease_id: &str) {
    let matches = STATE.with(|cell| cell.borrow().active_lease_id.as_deref() == Some(lease_id));
    if matches {
        stop_on_main(StatusCode::Inactive);
    }
}

fn resolve_snapshot(call: HostCall, snapshot: StatusSnapshot) {
    call.resolve(serde_json::to_value(snapshot).unwrap_or(JsonValue::Null));
}

pub(crate) fn apply_async(
    owner: String,
    lease_id: String,
    compiled: CompiledRuleSet,
    call: HostCall,
) {
    DispatchQueue::main().exec_async(move || {
        if MainThreadMarker::new().is_none() {
            call.reject("desktopKeyMapping.apply must execute on AppKit main thread");
            return;
        }
        if call.sender().is_closed() {
            call.reject("the engine is closing");
            return;
        }
        // Re-verify after crossing onto the main queue so a lease revoked in flight cannot
        // install or reactivate a CGEventTap.
        if !verify_lease(&lease_id, &owner, PrivilegedCapability::KeyMapping) {
            call.reject("active keyMapping lease is required");
            return;
        }

        if !has_event_tap_permissions() {
            stop_on_main(StatusCode::PermissionRequired);
            revoke_lease_by_id(&lease_id, RevokeReason::PermissionRevoked);
            resolve_snapshot(
                call,
                StatusSnapshot {
                    supported: true,
                    status: StatusCode::PermissionRequired,
                    rule_count: 0,
                    active_lease_id: None,
                    error: None,
                },
            );
            return;
        }

        let secure_input = is_secure_event_input_enabled();
        let running = STATE.with(|cell| cell.borrow().is_running());

        if !running && !start_on_main() {
            stop_on_main(StatusCode::Unavailable);
            revoke_lease_by_id(&lease_id, RevokeReason::Unavailable);
            resolve_snapshot(
                call,
                StatusSnapshot {
                    supported: true,
                    status: StatusCode::Unavailable,
                    rule_count: 0,
                    active_lease_id: None,
                    error: None,
                },
            );
            return;
        }

        let (synthetic_source, releases) = STATE.with(|cell| {
            let mut state = cell.borrow_mut();
            let releases = state.engine.replace_rules(compiled);
            state.active_owner = Some(owner.clone());
            state.active_lease_id = Some(lease_id.clone());
            state.stopped = StatusCode::Inactive;
            state.paused_for_secure_input = secure_input;
            let src = if releases.is_empty() {
                None
            } else {
                state
                    .synthetic_source
                    .as_ref()
                    .and_then(|s| OwnedCf::from_retain(s.as_const_ptr()))
            };
            (src, releases)
        });
        post_output_events_global(synthetic_source.as_ref(), &releases);
        sync_caps_lock_hid_on_main(secure_input, true);

        let snapshot =
            STATE.with(|cell| active_status_snapshot(&cell.borrow(), Some(&owner), secure_input));
        resolve_snapshot(call, snapshot);
    });
}

pub(crate) fn invalid_rules_async(owner: String, error: String, call: HostCall) {
    DispatchQueue::main().exec_async(move || {
        if MainThreadMarker::new().is_none() {
            call.reject("desktopKeyMapping.apply must execute on AppKit main thread");
            return;
        }
        let current = STATE.with(|cell| {
            let state = cell.borrow();
            StatusSnapshot {
                supported: true,
                status: StatusCode::InvalidRules,
                rule_count: if state.is_running() {
                    state.engine.rule_count()
                } else {
                    0
                },
                active_lease_id: visible_lease_for(&state, Some(&owner)),
                error: Some(error),
            }
        });
        resolve_snapshot(call, current);
    });
}

pub(crate) fn status_async(owner: String, call: HostCall) {
    DispatchQueue::main().exec_async(move || {
        if MainThreadMarker::new().is_none() {
            call.reject("desktopKeyMapping.status must execute on AppKit main thread");
            return;
        }
        let snapshot = observe_status_on_main(Some(&owner));
        resolve_snapshot(call, snapshot);
    });
}

pub(crate) fn deactivate_async(owner: String, call: HostCall) {
    DispatchQueue::main().exec_async(move || {
        if MainThreadMarker::new().is_none() {
            call.reject("desktopKeyMapping.deactivate must execute on AppKit main thread");
            return;
        }
        let owned =
            STATE.with(|cell| cell.borrow().active_owner.as_deref() == Some(owner.as_str()));
        if owned {
            stop_on_main(StatusCode::Inactive);
        }
        let snapshot = observe_status_on_main(Some(&owner));
        resolve_snapshot(call, snapshot);
    });
}

pub(crate) fn revoke_lease(lease_id: String) {
    if MainThreadMarker::new().is_some() {
        deactivate_for_lease_on_main(&lease_id);
        return;
    }
    DispatchQueue::main().exec_async(move || {
        if MainThreadMarker::new().is_some() {
            deactivate_for_lease_on_main(&lease_id);
        }
    });
}

pub(crate) fn clear_all() {
    if MainThreadMarker::new().is_none() {
        return;
    }
    stop_on_main(StatusCode::Inactive);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::key_mapping::{MOD_CONTROL, MOD_SHIFT, ModifierRemapRule};

    const K_CG_EVENT_FLAG_MASK_NON_COALESCED: u64 = 0x0000_0100;
    const K_CG_EVENT_FLAG_MASK_NUMERIC_PAD: u64 = 0x0020_0000;
    const K_CG_EVENT_FLAG_MASK_SECONDARY_FN: u64 = 0x0080_0000;

    fn make_mapping_entry(src_key: &OwnedCf, dst_key: &OwnedCf, src: i64, dst: i64) -> OwnedCf {
        let dict = OwnedCf::from_create(unsafe {
            CFDictionaryCreateMutable(
                ptr::null(),
                2,
                &raw const kCFTypeDictionaryKeyCallBacks,
                &raw const kCFTypeDictionaryValueCallBacks,
            )
        })
        .unwrap();
        let src_val = cf_number_i64(src).unwrap();
        let dst_val = cf_number_i64(dst).unwrap();
        unsafe {
            CFDictionarySetValue(
                dict.as_ptr(),
                src_key.as_const_ptr(),
                src_val.as_const_ptr(),
            );
            CFDictionarySetValue(
                dict.as_ptr(),
                dst_key.as_const_ptr(),
                dst_val.as_const_ptr(),
            );
        }
        dict
    }

    #[test]
    fn event_snapshot_flag_parsing_handles_device_sides_remote_generic_and_non_modifiers() {
        assert_eq!(
            physical_modifiers_from_flags(0),
            PhysicalModifiers::new(0, 0)
        );
        assert_eq!(
            physical_modifiers_from_flags(K_CG_EVENT_FLAG_MASK_CONTROL | NX_DEVICERCTLKEYMASK),
            PhysicalModifiers::new(SIDE_RIGHT_CONTROL, MOD_CONTROL)
        );
        // Remote/non-HID events may carry generic modifier flags without NX_DEVICE* side bits.
        assert_eq!(
            physical_modifiers_from_flags(K_CG_EVENT_FLAG_MASK_CONTROL),
            PhysicalModifiers::new(0, MOD_CONTROL)
        );
        assert_eq!(
            modifier_pressed_from_flags(
                KEY_RIGHT_CONTROL,
                K_CG_EVENT_FLAG_MASK_CONTROL | NX_DEVICELCTLKEYMASK | NX_DEVICERCTLKEYMASK,
            ),
            Some(true)
        );
        assert_eq!(
            modifier_pressed_from_flags(
                KEY_RIGHT_CONTROL,
                K_CG_EVENT_FLAG_MASK_CONTROL | NX_DEVICELCTLKEYMASK,
            ),
            Some(false)
        );
        assert_eq!(
            modifier_pressed_from_flags(KEY_LEFT_CONTROL, K_CG_EVENT_FLAG_MASK_CONTROL),
            Some(true)
        );
        assert_eq!(
            modifier_pressed_from_flags(KEY_LEFT_CONTROL, 0),
            Some(false)
        );
        assert_eq!(modifier_pressed_from_flags(KEY_CAPS_LOCK, 0), None);

        let preserved = K_CG_EVENT_FLAG_MASK_NUMERIC_PAD
            | K_CG_EVENT_FLAG_MASK_SECONDARY_FN
            | K_CG_EVENT_FLAG_MASK_NON_COALESCED
            | K_CG_EVENT_FLAG_MASK_ALPHA_SHIFT;
        let polluted_input = preserved | K_CG_EVENT_FLAG_MASK_SHIFT | NX_DEVICELSHIFTKEYMASK;
        let merged = merge_flags_preserving_non_modifiers(
            polluted_input,
            EffectiveModifiers {
                generic: MOD_CONTROL,
                sides: SIDE_RIGHT_CONTROL,
            },
        );
        assert_eq!(merged & preserved, preserved);
        assert_eq!(
            merged & (K_CG_EVENT_FLAG_MASK_SHIFT | NX_DEVICELSHIFTKEYMASK),
            0
        );
        assert_ne!(merged & K_CG_EVENT_FLAG_MASK_CONTROL, 0);
        assert_ne!(merged & NX_DEVICERCTLKEYMASK, 0);
        assert_eq!(merged & NX_DEVICELCTLKEYMASK, 0);
        assert_eq!(
            flags_from_effective(
                K_CG_EVENT_FLAG_MASK_ALPHA_SHIFT,
                EffectiveModifiers {
                    generic: MOD_SHIFT,
                    sides: SIDE_LEFT_SHIFT,
                },
            ) & K_CG_EVENT_FLAG_MASK_ALPHA_SHIFT,
            K_CG_EVENT_FLAG_MASK_ALPHA_SHIFT
        );
    }

    #[test]
    fn private_event_source_builds_tagged_synthetic_events() {
        let source =
            OwnedCf::from_create(unsafe { CGEventSourceCreate(K_CG_EVENT_SOURCE_STATE_PRIVATE) })
                .expect("private CGEventSource must allocate");
        let ev = build_cg_event(
            source.as_const_ptr(),
            OutputEvent::FlagsChanged {
                key: KEY_RIGHT_CONTROL,
                pressed: true,
                modifiers: EffectiveModifiers {
                    generic: MOD_CONTROL,
                    sides: SIDE_RIGHT_CONTROL,
                },
            },
            0,
            12345,
        )
        .expect("synthetic FlagsChanged event must allocate");
        let tag = unsafe { CGEventGetIntegerValueField(ev.as_ptr(), K_CG_EVENT_SOURCE_USER_DATA) };
        let flags = unsafe { CGEventGetFlags(ev.as_ptr()) };
        assert_eq!(tag, SYNTHETIC_EVENT_USER_DATA);
        assert_ne!(flags & NX_DEVICERCTLKEYMASK, 0);
        assert_eq!(flags & NX_DEVICELCTLKEYMASK, 0);
    }

    #[test]
    fn empty_hid_guard_never_reports_active_and_surfaces_diagnostic_status() {
        let mut guard = CapsLockHidGuard::default();
        guard.set_failure_if_empty("no HID keyboard devices found");
        assert!(!guard.is_active());
        assert_eq!(
            guard.failure_detail(),
            Some("no HID keyboard devices found")
        );

        let mut state = TapState::new();
        let compiled = CompiledRuleSet::compile_v2(
            Vec::new(),
            vec![ModifierRemapRule {
                from_key: KEY_CAPS_LOCK,
                to_key: KEY_LEFT_CONTROL,
                frontmost_application_if: Vec::new(),
                frontmost_application_unless: Vec::new(),
            }],
            Vec::new(),
        )
        .unwrap();
        state.engine.replace_rules(compiled);
        state.caps_lock_hid = guard;
        state.active_owner = Some("plugin-a".to_owned());
        state.active_lease_id = Some("lease-1".to_owned());
        let degraded = running_status_snapshot(
            state.engine.rule_count(),
            visible_lease_for(&state, Some("plugin-a")),
            false,
            state.engine.uses_caps_lock(),
            state.caps_lock_hid.is_active(),
            state.caps_lock_hid.failure_detail(),
        );
        assert_eq!(degraded.status, StatusCode::HidMappingUnavailable);
        assert_eq!(
            degraded.error.as_deref(),
            Some("no HID keyboard devices found")
        );
        assert_eq!(degraded.active_lease_id.as_deref(), Some("lease-1"));

        let healthy =
            running_status_snapshot(1, Some("lease-1".to_owned()), false, true, true, None);
        assert_eq!(healthy.status, StatusCode::Active);
        assert_eq!(healthy.error, None);

        // Watchdog ticks must not re-poll IOKit after HID mapping failed, while explicit refresh
        // (hotplug / apply / native CapsLock) and post-Secure-Input resume still re-engage.
        let failed_base = HidSyncInput {
            running: true,
            uses_caps_lock: true,
            uses_caps_lock_for_frontmost: true,
            secure_input: false,
            has_resources: true,
            is_active: false,
            has_failure: true,
            custom_mappings_need_sync: false,
            force_refresh: false,
        };
        assert_eq!(decide_hid_sync(failed_base), HidSyncDecision::None);
        assert_eq!(
            decide_hid_sync(HidSyncInput {
                force_refresh: true,
                ..failed_base
            }),
            HidSyncDecision::Engage {
                clear_caps_lock: true,
                app_uses_caps: true,
            }
        );
        assert_eq!(
            decide_hid_sync(HidSyncInput {
                has_failure: false,
                ..failed_base
            }),
            HidSyncDecision::Engage {
                clear_caps_lock: true,
                app_uses_caps: true,
            }
        );

        // Hot-updating rules via apply (force_refresh = true) while HID guard is already active
        // must still clear latched CapsLock iff the new rule set covers the frontmost app.
        let active_base = HidSyncInput {
            is_active: true,
            has_failure: false,
            force_refresh: false,
            ..failed_base
        };
        assert_eq!(decide_hid_sync(active_base), HidSyncDecision::None);
        assert_eq!(
            decide_hid_sync(HidSyncInput {
                force_refresh: true,
                uses_caps_lock_for_frontmost: true,
                ..active_base
            }),
            HidSyncDecision::Engage {
                clear_caps_lock: true,
                app_uses_caps: true,
            }
        );
        assert_eq!(
            decide_hid_sync(HidSyncInput {
                force_refresh: true,
                uses_caps_lock_for_frontmost: false,
                ..active_base
            }),
            HidSyncDecision::Engage {
                clear_caps_lock: false,
                app_uses_caps: false,
            }
        );

        // Switching apps with no custom CapsLock mapping stays zero-overhead (None);
        // when a keyboard has a custom CapsLock mapping, switching out restores it and
        // switching back re-applies the F20 carrier and clears latched CapsLock.
        assert_eq!(
            decide_hid_sync(HidSyncInput {
                uses_caps_lock_for_frontmost: false,
                custom_mappings_need_sync: false,
                ..active_base
            }),
            HidSyncDecision::None
        );
        assert_eq!(
            decide_hid_sync(HidSyncInput {
                uses_caps_lock_for_frontmost: false,
                custom_mappings_need_sync: true,
                ..active_base
            }),
            HidSyncDecision::SyncCustomMappings {
                apply_carrier: false,
                clear_caps_lock: false,
            }
        );
        assert_eq!(
            decide_hid_sync(HidSyncInput {
                uses_caps_lock_for_frontmost: true,
                custom_mappings_need_sync: true,
                ..active_base
            }),
            HidSyncDecision::SyncCustomMappings {
                apply_carrier: true,
                clear_caps_lock: true,
            }
        );
    }

    #[test]
    fn sanitize_and_detect_custom_caps_lock_mappings() {
        let src_key = cf_string("HIDKeyboardModifierMappingSrc").unwrap();
        let dst_key = cf_string("HIDKeyboardModifierMappingDst").unwrap();

        assert!(!has_custom_caps_lock_mapping(None, &src_key));

        let only_residue = OwnedCf::from_create(unsafe {
            CFArrayCreateMutable(ptr::null(), 1, &raw const kCFTypeArrayCallBacks)
        })
        .unwrap();
        let residue = make_mapping_entry(
            &src_key,
            &dst_key,
            HID_USAGE_CAPS_LOCK,
            HID_USAGE_F20_CARRIER,
        );
        unsafe { CFArrayAppendValue(only_residue.as_ptr(), residue.as_const_ptr()) };
        let (cleaned_residue, had_residue) =
            sanitize_previous_mapping(Some(&only_residue), &src_key, &dst_key);
        assert!(cleaned_residue.is_none());
        assert!(had_residue);
        assert!(!has_custom_caps_lock_mapping(
            cleaned_residue.as_ref(),
            &src_key
        ));

        let other_only = OwnedCf::from_create(unsafe {
            CFArrayCreateMutable(ptr::null(), 1, &raw const kCFTypeArrayCallBacks)
        })
        .unwrap();
        let opt_to_cmd = make_mapping_entry(&src_key, &dst_key, 0x0007_0000_00E2, 0x0007_0000_00E3);
        unsafe { CFArrayAppendValue(other_only.as_ptr(), opt_to_cmd.as_const_ptr()) };
        let (cleaned_other, had_other_residue) =
            sanitize_previous_mapping(Some(&other_only), &src_key, &dst_key);
        assert!(!had_other_residue);
        assert!(!has_custom_caps_lock_mapping(
            cleaned_other.as_ref(),
            &src_key
        ));

        let mixed = OwnedCf::from_create(unsafe {
            CFArrayCreateMutable(ptr::null(), 2, &raw const kCFTypeArrayCallBacks)
        })
        .unwrap();
        let user_caps_esc =
            make_mapping_entry(&src_key, &dst_key, HID_USAGE_CAPS_LOCK, 0x0007_0000_0029);
        unsafe {
            CFArrayAppendValue(mixed.as_ptr(), residue.as_const_ptr());
            CFArrayAppendValue(mixed.as_ptr(), user_caps_esc.as_const_ptr());
        }
        let (cleaned_mixed, had_mixed_residue) =
            sanitize_previous_mapping(Some(&mixed), &src_key, &dst_key);
        assert!(had_mixed_residue);
        let cleaned_mixed = cleaned_mixed.unwrap();
        assert_eq!(unsafe { CFArrayGetCount(cleaned_mixed.as_const_ptr()) }, 1);
        assert!(has_custom_caps_lock_mapping(Some(&cleaned_mixed), &src_key));
    }

    #[test]
    fn iokit_client_lifetime_and_conforms_to_abi() {
        let Some(client) =
            OwnedCf::from_create(unsafe { IOHIDEventSystemClientCreateSimpleClient(ptr::null()) })
        else {
            return;
        };
        let Some(services) =
            OwnedCf::from_create(unsafe { IOHIDEventSystemClientCopyServices(client.as_ptr()) })
        else {
            return;
        };
        let prop_key = cf_string("UserKeyMapping").unwrap();
        let count = unsafe { CFArrayGetCount(services.as_const_ptr()) };
        let mut retained: Vec<(Option<i64>, OwnedCf)> = Vec::new();
        for i in 0..count {
            let svc_raw =
                unsafe { CFArrayGetValueAtIndex(services.as_const_ptr(), i) } as *mut c_void;
            if svc_raw.is_null() {
                continue;
            }
            let conforms: c_int = unsafe {
                IOHIDServiceClientConformsTo(
                    svc_raw,
                    K_HID_PAGE_GENERIC_DESKTOP,
                    K_HID_USAGE_GD_KEYBOARD,
                )
            };
            if conforms != 0
                && let Some(owned) = OwnedCf::from_retain(svc_raw.cast_const())
            {
                retained.push((service_registry_id(owned.as_ptr()), owned));
            }
        }
        drop(services);
        for (reg_id, svc) in &retained {
            assert!(reg_id.is_some());
            let _prop = OwnedCf::from_create(unsafe {
                IOHIDServiceClientCopyProperty(svc.as_ptr(), prop_key.as_const_ptr())
            });
        }
        drop(retained);
        drop(client);
    }
}
