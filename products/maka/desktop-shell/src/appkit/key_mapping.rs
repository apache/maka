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

//! Pure-Rust macOS `CGEventTap` + `IOKit` HID global key remapping engine.
//!
//! All CoreFoundation RunLoop handles, `CapsLock` HID `UserKeyMapping`
//! snapshots, `NSWorkspace` frontmost-app observer tokens, and state machine
//! state live in the AppKit main-thread `STATE` cell. Teardown always releases
//! the `RefCell` borrow before invalidating RunLoop sources, restoring HID
//! mappings, or calling `CGEventPost`.

use std::{
    cell::RefCell,
    ffi::c_void,
    mem::ManuallyDrop,
    ptr::{self, NonNull},
    sync::{Arc, RwLock},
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

const K_CG_EVENT_KEY_DOWN: u32 = 10;
const K_CG_EVENT_KEY_UP: u32 = 11;
const K_CG_EVENT_FLAGS_CHANGED: u32 = 12;
const K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT: u32 = 0xFFFF_FFFE;
const K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT: u32 = 0xFFFF_FFFF;

const K_CG_KEYBOARD_EVENT_AUTOREPEAT: u32 = 8;
const K_CG_KEYBOARD_EVENT_KEYCODE: u32 = 9;
const K_CG_EVENT_SOURCE_USER_DATA: u32 = 42;

/// Unique tag stamped on every synthetic CGEvent we construct so our own tap
/// passes them straight through without re-entering the state machine.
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

/// Internal HID carrier key for LED-flicker-free CapsLock interception.
/// No Apple keyboard has a physical F20 key, and F20 is outside the user-facing
/// key allowlist so it cannot collide with user rules.
const KEY_CAPSLOCK_CARRIER: u16 = 0x5A; // kVK_F20
const HID_USAGE_CAPS_LOCK: i64 = 0x0007_0000_0039; // kHIDPage_KeyboardOrKeypad << 32 | CapsLock
const HID_USAGE_F20_CARRIER: i64 = 0x0007_0000_006F; // kHIDPage_KeyboardOrKeypad << 32 | F20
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
    fn IOHIDServiceClientConformsTo(service: *mut c_void, usage_page: u32, usage: u32) -> u8;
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

/// Thread-safe cache of the frontmost macOS application's lowercased bundle ID.
/// Updated asynchronously by `NSWorkspaceDidActivateApplicationNotification` so
/// `tap_callback` stays O(1) and never invokes AppKit / `NSWorkspace`.
static FRONTMOST_BUNDLE_ID: RwLock<Option<Arc<str>>> = RwLock::new(None);

fn store_frontmost_bundle_id(bundle_id: Option<String>) {
    let normalized = bundle_id
        .map(|id| id.trim().to_ascii_lowercase())
        .filter(|id| !id.is_empty())
        .map(Arc::<str>::from);
    if let Ok(mut guard) = FRONTMOST_BUNDLE_ID.write() {
        *guard = normalized;
    }
}

fn cached_frontmost_bundle_id() -> Option<Arc<str>> {
    FRONTMOST_BUNDLE_ID
        .try_read()
        .ok()
        .and_then(|guard| guard.clone())
}

fn read_current_frontmost_bundle_id_on_main() -> Option<String> {
    NSWorkspace::sharedWorkspace()
        .frontmostApplication()
        .and_then(|app| app.bundleIdentifier())
        .map(|id| id.to_string())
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
    store_frontmost_bundle_id(read_current_frontmost_bundle_id_on_main());
    let workspace = NSWorkspace::sharedWorkspace();
    let queue = NSOperationQueue::mainQueue();
    let block = RcBlock::new(|notification: NonNull<NSNotification>| {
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
            .or_else(read_current_frontmost_bundle_id_on_main);
        store_frontmost_bundle_id(bundle_id);
        handle_frontmost_app_changed_on_main();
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
    // SAFETY: checking CFTypeID before reading CFNumber as SInt64.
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

/// Strips any residual `CapsLock -> F20` entry left behind by a prior `SIGKILL`
/// while preserving unrelated user mappings (including custom `CapsLock -> Escape`).
fn sanitize_previous_mapping(
    previous: Option<&OwnedCf>,
    src_key: &OwnedCf,
    dst_key: &OwnedCf,
) -> Option<OwnedCf> {
    let prev = previous?;
    // SAFETY: checking CFArray type before iterating entries.
    unsafe {
        if CFGetTypeID(prev.as_const_ptr()) != CFArrayGetTypeID() {
            return None;
        }
        let count = CFArrayGetCount(prev.as_const_ptr());
        if count <= 0 {
            return None;
        }
        let cleaned = OwnedCf::from_create(CFArrayCreateMutable(
            ptr::null(),
            count,
            &raw const kCFTypeArrayCallBacks,
        ))?;
        for idx in 0..count {
            let entry = CFArrayGetValueAtIndex(prev.as_const_ptr(), idx);
            if entry.is_null() || is_self_carrier_mapping_entry(entry, src_key, dst_key) {
                continue;
            }
            CFArrayAppendValue(cleaned.as_ptr(), entry);
        }
        if CFArrayGetCount(cleaned.as_const_ptr()) == 0 {
            None
        } else {
            Some(cleaned)
        }
    }
}

struct OwnedHidManager(NonNull<c_void>);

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

        // SAFETY: public IOHIDManager without `IOHIDManagerOpen` delivers keyboard
        // arrival/removal notifications on the main RunLoop without opening devices.
        let mgr_ptr = NonNull::new(unsafe { IOHIDManagerCreate(ptr::null(), 0) })?;
        unsafe {
            IOHIDManagerSetDeviceMatching(mgr_ptr.as_ptr(), matching.as_const_ptr());
            IOHIDManagerRegisterDeviceMatchingCallback(
                mgr_ptr.as_ptr(),
                Some(hid_device_changed_callback),
                ptr::null_mut(),
            );
            IOHIDManagerRegisterDeviceRemovalCallback(
                mgr_ptr.as_ptr(),
                Some(hid_device_changed_callback),
                ptr::null_mut(),
            );
            IOHIDManagerScheduleWithRunLoop(
                mgr_ptr.as_ptr(),
                CFRunLoopGetMain(),
                kCFRunLoopCommonModes,
            );
        }
        Some(Self(mgr_ptr))
    }
}

impl Drop for OwnedHidManager {
    fn drop(&mut self) {
        // SAFETY: clear callbacks and unschedule from main RunLoop before CFRelease.
        unsafe {
            IOHIDManagerRegisterDeviceMatchingCallback(self.0.as_ptr(), None, ptr::null_mut());
            IOHIDManagerRegisterDeviceRemovalCallback(self.0.as_ptr(), None, ptr::null_mut());
            IOHIDManagerUnscheduleFromRunLoop(
                self.0.as_ptr(),
                CFRunLoopGetMain(),
                kCFRunLoopCommonModes,
            );
            CFRelease(self.0.as_ptr());
        }
    }
}

struct ServiceSnapshot {
    registry_id: Option<i64>,
    service: OwnedCf,
    previous_mapping: Option<OwnedCf>,
}

/// Manages macOS user-space IOKit `UserKeyMapping` (`CapsLock 0x700000039 -> F20 0x70000006F`)
/// so physical CapsLock never toggles the keyboard LED or triggers `CapsLockDelayOverride`.
///
/// Field drop order hazard: `snapshots` MUST precede `client` because macOS
/// `IOHIDServiceClientRef` does not retain its parent `IOHIDEventSystemClientRef`;
/// releasing `client` first causes UAF on subsequent property writes or `CFRelease`.
#[derive(Default)]
struct CapsLockHidGuard {
    snapshots: Vec<ServiceSnapshot>,
    hotplug_monitor: Option<OwnedHidManager>,
    client: Option<OwnedCf>,
    engaged: bool,
}

impl CapsLockHidGuard {
    fn is_active(&self) -> bool {
        !self.snapshots.is_empty()
    }

    fn is_engaged(&self) -> bool {
        self.engaged
    }

    fn has_resources(&self) -> bool {
        self.engaged
            || !self.snapshots.is_empty()
            || self.hotplug_monitor.is_some()
            || self.client.is_some()
    }

    fn activate_or_refresh(&mut self) {
        if self.client.is_none() {
            let Some(client) = OwnedCf::from_create(unsafe {
                IOHIDEventSystemClientCreateSimpleClient(ptr::null())
            }) else {
                return;
            };
            self.client = Some(client);
        }
        self.engaged = true;
        if self.hotplug_monitor.is_none() {
            self.hotplug_monitor = OwnedHidManager::new_keyboard_monitor();
        }

        let Some(ref client) = self.client else {
            return;
        };
        let Some(services) =
            OwnedCf::from_create(unsafe { IOHIDEventSystemClientCopyServices(client.as_ptr()) })
        else {
            return;
        };
        let Some(prop_key) = cf_string("UserKeyMapping") else {
            return;
        };
        let Some(src_key) = cf_string("HIDKeyboardModifierMappingSrc") else {
            return;
        };
        let Some(dst_key) = cf_string("HIDKeyboardModifierMappingDst") else {
            return;
        };
        let Some(src_val) = cf_number_i64(HID_USAGE_CAPS_LOCK) else {
            return;
        };
        let Some(dst_val) = cf_number_i64(HID_USAGE_F20_CARRIER) else {
            return;
        };

        // SAFETY: `services` is an owned CFArrayRef of IOHIDServiceClientRef tied to `self.client`.
        let count = unsafe { CFArrayGetCount(services.as_const_ptr()) };
        let mut live_keyboards: Vec<(*mut c_void, Option<i64>)> = Vec::new();
        for i in 0..count {
            // SAFETY: index `i` is within `0..count`.
            let svc_raw =
                unsafe { CFArrayGetValueAtIndex(services.as_const_ptr(), i) } as *mut c_void;
            if svc_raw.is_null() {
                continue;
            }
            // SAFETY: querying HID conformance on a live service client while `self.client` is alive.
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

        // Drop snapshots for disconnected keyboards while `self.client` is still alive.
        self.snapshots.retain(|snap| {
            live_keyboards
                .iter()
                .any(|&(svc_raw, reg_id)| match (snap.registry_id, reg_id) {
                    (Some(a), Some(b)) => a == b,
                    _ => snap.service.as_ptr() == svc_raw,
                })
        });

        for (svc_raw, registry_id) in live_keyboards {
            let already_tracked =
                self.snapshots
                    .iter()
                    .any(|snap| match (snap.registry_id, registry_id) {
                        (Some(a), Some(b)) => a == b,
                        _ => snap.service.as_ptr() == svc_raw,
                    });
            if already_tracked {
                continue;
            }
            let Some(retained_svc) = OwnedCf::from_retain(svc_raw.cast_const()) else {
                continue;
            };
            // SAFETY: `CopyProperty` returns a +1 CFTypeRef (or NULL).
            let raw_previous = OwnedCf::from_create(unsafe {
                IOHIDServiceClientCopyProperty(retained_svc.as_ptr(), prop_key.as_const_ptr())
            });
            let previous_mapping =
                sanitize_previous_mapping(raw_previous.as_ref(), &src_key, &dst_key);

            let Some(updated) = OwnedCf::from_create(unsafe {
                CFArrayCreateMutable(ptr::null(), 0, &raw const kCFTypeArrayCallBacks)
            }) else {
                continue;
            };
            if let Some(ref prev) = previous_mapping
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

            let Some(mapping_dict) = OwnedCf::from_create(unsafe {
                CFDictionaryCreateMutable(
                    ptr::null(),
                    2,
                    &raw const kCFTypeDictionaryKeyCallBacks,
                    &raw const kCFTypeDictionaryValueCallBacks,
                )
            }) else {
                continue;
            };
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

            // SAFETY: applying UserKeyMapping to a retained keyboard service while
            // its parent `self.client` remains alive.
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
                });
            }
        }
    }

    fn restore(&mut self) {
        self.engaged = false;
        drop(self.hotplug_monitor.take());
        let snapshots = std::mem::take(&mut self.snapshots);
        if snapshots.is_empty() {
            self.client = None;
            return;
        }
        let prop_key = cf_string("UserKeyMapping");
        // Passing an empty CFArray reliably clears UserKeyMapping when prior value was NULL.
        let empty_array = OwnedCf::from_create(unsafe {
            CFArrayCreateMutable(ptr::null(), 0, &raw const kCFTypeArrayCallBacks)
        });
        let mut failed_restores: Vec<(i64, Option<OwnedCf>)> = Vec::new();
        if let Some(ref prop_key) = prop_key {
            for snap in snapshots {
                let restore_value = snap
                    .previous_mapping
                    .as_ref()
                    .map(OwnedCf::as_const_ptr)
                    .or_else(|| empty_array.as_ref().map(OwnedCf::as_const_ptr));
                let ok = if let Some(val) = restore_value {
                    // SAFETY: restoring snapshotted UserKeyMapping while `self.client` is alive.
                    unsafe {
                        IOHIDServiceClientSetProperty(
                            snap.service.as_ptr(),
                            prop_key.as_const_ptr(),
                            val,
                        ) != 0
                    }
                } else {
                    false
                };
                let ServiceSnapshot {
                    registry_id,
                    service,
                    previous_mapping,
                } = snap;
                // Release IOHIDServiceClientRef before dropping parent `self.client`.
                drop(service);
                if !ok && let Some(reg_id) = registry_id {
                    failed_restores.push((reg_id, previous_mapping));
                }
            }
        } else {
            drop(snapshots);
        }
        self.client = None;

        if !failed_restores.is_empty()
            && let Some(ref prop_key) = prop_key
        {
            restore_failed_by_registry_id(&failed_restores, prop_key, empty_array.as_ref());
        }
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
    // Release `services` before `fallback_client` so no child outlives its parent client.
    drop(services);
    drop(fallback_client);
}

impl Drop for CapsLockHidGuard {
    fn drop(&mut self) {
        self.restore();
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

    // CoreGraphics takes ownership of newly constructed events returned from a
    // CGEventTapCallBack and releases them after dispatch.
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
    caps_lock_hid: CapsLockHidGuard,
    active_owner: Option<String>,
    active_lease_id: Option<String>,
    stopped: StatusCode,
    generation: u64,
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
            caps_lock_hid: CapsLockHidGuard::default(),
            active_owner: None,
            active_lease_id: None,
            stopped: StatusCode::Inactive,
            generation: 0,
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
        // Stuck-Modifier Guard on thread/process teardown: invalidate tap & restore
        // HID CapsLock mapping, then release any virtually-held modifiers/keys.
        drop(self.watchdog.take());
        drop(self.source.take());
        drop(self.tap.take());
        drop(self.workspace_observer.take());
        self.caps_lock_hid.restore();
        let releases = self.engine.clear_rules();
        post_output_events_global(&releases);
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

fn side_or_generic_pressed(flags: u64, this_side: u64, both_sides: u64, generic_mask: u64) -> bool {
    if (flags & this_side) != 0 {
        true
    } else if (flags & both_sides) == 0 {
        (flags & generic_mask) != 0
    } else {
        false
    }
}

fn build_cg_event(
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
            let ev =
                OwnedCgEvent::new(unsafe { CGEventCreateKeyboardEvent(ptr::null(), key, true) })?;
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
            let ev =
                OwnedCgEvent::new(unsafe { CGEventCreateKeyboardEvent(ptr::null(), key, false) })?;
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
            let ev = OwnedCgEvent::new(unsafe {
                CGEventCreateKeyboardEvent(ptr::null(), key, pressed)
            })?;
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

fn post_output_events_global(events: &[OutputEvent]) {
    if events.is_empty() {
        return;
    }
    let now = unsafe { clock_gettime_nsec_np(libc::CLOCK_UPTIME_RAW) };
    for &output in events {
        if let Some(ev) = build_cg_event(output, 0, now) {
            // SAFETY: `ev` is an owned CGEventRef tagged with SYNTHETIC_EVENT_USER_DATA
            // so even if our tap is still enabled it passes straight through.
            unsafe {
                CGEventPost(K_CG_ANNOTATED_SESSION_EVENT_TAP, ev.as_ptr());
            }
        }
    }
}

fn is_secure_event_input_enabled() -> bool {
    // SAFETY: argument-free Carbon query safe on the main thread.
    unsafe { IsSecureEventInputEnabled() != 0 }
}

fn has_event_tap_permissions() -> bool {
    // SAFETY: argument-free CoreGraphics TCC preflights.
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
    let (watchdog, source, tap, observer, mut hid_guard, releases, cleared_lease_id) =
        STATE.with(|cell| {
            let mut state = cell.borrow_mut();
            let watchdog = state.watchdog.take();
            let source = state.source.take();
            let tap = state.tap.take();
            let observer = state.workspace_observer.take();
            let hid_guard = std::mem::take(&mut state.caps_lock_hid);
            let releases = state.engine.clear_rules();
            state.active_owner = None;
            let cleared_lease_id = state.active_lease_id.take();
            state.stopped = reason;
            state.generation = state.generation.wrapping_add(1);
            state.hid_sync_pending = false;
            state.hid_refresh_pending = false;
            (
                watchdog,
                source,
                tap,
                observer,
                hid_guard,
                releases,
                cleared_lease_id,
            )
        });
    // Drop handles, restore HID UserKeyMapping, post synthetic release events,
    // and sync lease revocation AFTER releasing STATE borrow so re-entrant
    // RunLoop/revoke callbacks cannot double-borrow the RefCell.
    drop(watchdog);
    drop(source);
    drop(tap);
    drop(observer);
    hid_guard.restore();
    post_output_events_global(&releases);

    if let (Some(lease_id), Some(revoke_reason)) = (cleared_lease_id, fatal_revoke_reason(reason)) {
        revoke_lease_by_id(&lease_id, revoke_reason);
    }
}

fn start_on_main() -> bool {
    let mask = (1u64 << K_CG_EVENT_KEY_DOWN)
        | (1u64 << K_CG_EVENT_KEY_UP)
        | (1u64 << K_CG_EVENT_FLAGS_CHANGED);
    // SAFETY: installed on the AppKit main RunLoop; invalidated before drop.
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

    // SAFETY: `tap` is a valid CFMachPortRef.
    let Some(source_ptr) =
        NonNull::new(unsafe { CFMachPortCreateRunLoopSource(ptr::null(), tap.0.as_ptr(), 0) })
    else {
        return false;
    };
    // SAFETY: attaching the source to the main RunLoop while executing on main.
    unsafe {
        CFRunLoopAddSource(
            CFRunLoopGetMain(),
            source_ptr.as_ptr(),
            kCFRunLoopCommonModes,
        );
    }
    let source = OwnedRunLoopSource(source_ptr);

    // Secure Input can withhold key-up events entirely; poll even when idle.
    // SAFETY: timer fires on the main RunLoop and is invalidated in `stop_on_main`.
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
    // SAFETY: attaching the timer to the main RunLoop while executing on main.
    unsafe {
        CFRunLoopAddTimer(
            CFRunLoopGetMain(),
            timer_ptr.as_ptr(),
            kCFRunLoopCommonModes,
        );
    }
    let watchdog = OwnedRunLoopTimer(timer_ptr);
    let observer = install_frontmost_observer_on_main();

    STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        state.generation = state.generation.wrapping_add(1);
        state.tap = Some(tap);
        state.source = Some(source);
        state.watchdog = Some(watchdog);
        state.workspace_observer = Some(observer);
    });
    true
}

fn schedule_stop_on_main(expected_generation: u64, reason: StatusCode) {
    // Keep IOKit IPC, NSWorkspace observer teardown, and LeaseRegistry locking
    // off the synchronous CGEventTapCallBack stack.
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
    let releases = STATE.with(|cell| cell.borrow_mut().engine.release_all());
    post_output_events_global(&releases);
}

fn toggle_caps_lock_state_on_main() {
    // SAFETY: opens the public IOHIDSystem parameter connection, flips
    // kIOHIDCapsLockState, and releases both service and connection.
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
        let mut current = false;
        if IOHIDGetModifierLockState(connect, K_IO_HID_CAPS_LOCK_STATE, &raw mut current)
            == KERN_SUCCESS
        {
            let _ = IOHIDSetModifierLockState(connect, K_IO_HID_CAPS_LOCK_STATE, !current);
        }
        IOServiceClose(connect);
    }
}

fn toggle_caps_lock_state_async() {
    // Never perform synchronous IOKit IPC inside CGEventTapCallBack.
    DispatchQueue::main().exec_async(|| {
        if MainThreadMarker::new().is_some() {
            toggle_caps_lock_state_on_main();
        }
    });
}

fn sync_caps_lock_hid_on_main(secure_input: bool, force_refresh: bool) {
    let frontmost = cached_frontmost_bundle_id();
    let work = STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        let should_be_active = state.is_running()
            && !secure_input
            && state.engine.uses_caps_lock_for_app(frontmost.as_deref());
        if should_be_active {
            if !state.caps_lock_hid.is_engaged() || force_refresh {
                Some((true, std::mem::take(&mut state.caps_lock_hid)))
            } else {
                None
            }
        } else if state.caps_lock_hid.has_resources() {
            Some((false, std::mem::take(&mut state.caps_lock_hid)))
        } else {
            None
        }
    });
    let Some((activate, mut hid_guard)) = work else {
        return;
    };
    if activate {
        hid_guard.activate_or_refresh();
        let latest_frontmost = cached_frontmost_bundle_id();
        let latest_secure = is_secure_event_input_enabled();
        let rejected = STATE.with(|cell| {
            let mut state = cell.borrow_mut();
            let still_wanted = state.is_running()
                && !latest_secure
                && state
                    .engine
                    .uses_caps_lock_for_app(latest_frontmost.as_deref());
            if still_wanted && !state.caps_lock_hid.has_resources() {
                state.caps_lock_hid = hid_guard;
                None
            } else {
                Some(hid_guard)
            }
        });
        if let Some(mut stale) = rejected {
            stale.restore();
        }
    } else {
        hid_guard.restore();
    }
}

fn handle_frontmost_app_changed_on_main() {
    let secure_input = is_secure_event_input_enabled();
    let frontmost = cached_frontmost_bundle_id();
    let (release_caps_lock, needs_sync) = STATE.with(|cell| {
        let state = cell.borrow();
        if !state.is_running() {
            return (false, false);
        }
        let should_be_active =
            !secure_input && state.engine.uses_caps_lock_for_app(frontmost.as_deref());
        let currently_engaged = state.caps_lock_hid.is_engaged();
        let release_caps =
            currently_engaged && !should_be_active && state.engine.is_key_active(KEY_CAPS_LOCK);
        let needs_sync = if should_be_active {
            !currently_engaged
        } else {
            state.caps_lock_hid.has_resources()
        };
        (release_caps, needs_sync)
    });
    if release_caps_lock {
        release_all_on_main();
    }
    if needs_sync {
        sync_caps_lock_hid_on_main(secure_input, false);
    }
}

fn schedule_caps_lock_hid_sync(secure_input: bool) {
    let frontmost = cached_frontmost_bundle_id();
    let should_dispatch = STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        if state.hid_sync_pending {
            return false;
        }
        let should_be_active = state.is_running()
            && !secure_input
            && state.engine.uses_caps_lock_for_app(frontmost.as_deref());
        let needed = if should_be_active {
            !state.caps_lock_hid.is_engaged()
        } else {
            state.caps_lock_hid.has_resources()
        };
        if needed {
            state.hid_sync_pending = true;
        }
        needed
    });
    if should_dispatch {
        // Never perform IOKit IPC synchronously inside CGEventTapCallBack.
        DispatchQueue::main().exec_async(|| {
            if MainThreadMarker::new().is_some() {
                STATE.with(|cell| cell.borrow_mut().hid_sync_pending = false);
                sync_caps_lock_hid_on_main(is_secure_event_input_enabled(), false);
            }
        });
    }
}

fn schedule_caps_lock_hid_refresh() {
    let should_dispatch = STATE.with(|cell| {
        let Ok(mut state) = cell.try_borrow_mut() else {
            return true;
        };
        if !state.is_running() || state.hid_refresh_pending {
            return false;
        }
        state.hid_refresh_pending = true;
        true
    });
    if should_dispatch {
        DispatchQueue::main().exec_async(|| {
            if MainThreadMarker::new().is_some() {
                STATE.with(|cell| cell.borrow_mut().hid_refresh_pending = false);
                sync_caps_lock_hid_on_main(is_secure_event_input_enabled(), true);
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
        schedule_caps_lock_hid_refresh();
    }));
}

fn translate_event(proxy: *mut c_void, event_type: u32, event: *mut c_void) -> *mut c_void {
    // SAFETY: `event` is a valid non-null CGEventRef borrowed from CoreGraphics.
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

    // O(1) non-blocking read of cached frontmost bundle ID (never calls NSWorkspace).
    let frontmost = cached_frontmost_bundle_id();

    let (is_carrier_event, is_autorepeat, needs_hid_refresh, decision) = STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        let is_carrier = state.caps_lock_hid.is_active()
            && raw_key == KEY_CAPSLOCK_CARRIER
            && (event_type == K_CG_EVENT_KEY_DOWN || event_type == K_CG_EVENT_KEY_UP);
        let logical_key = if is_carrier { KEY_CAPS_LOCK } else { raw_key };

        if event_type == K_CG_EVENT_FLAGS_CHANGED && logical_key == KEY_CAPS_LOCK {
            // Native macOS CapsLock FlagsChanged uses latched ALPHA_SHIFT semantics
            // (key-up emits no release event), so feeding it into TapHold/VirtualModifier
            // would leave virtual modifiers stuck. Refresh HID mapping asynchronously for
            // newly attached keyboards and pass the native event through.
            let needs_refresh = state.engine.uses_caps_lock_for_app(frontmost.as_deref());
            return (false, false, needs_refresh, EngineDecision::PassThrough);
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
                    return (false, false, false, EngineDecision::PassThrough);
                };
                InputEvent::FlagsChanged {
                    key: logical_key,
                    pressed,
                    physical_mods,
                    timestamp_ms,
                }
            }
            _ => return (false, false, false, EngineDecision::PassThrough),
        };

        let decision = state.engine.handle_event(input_event, frontmost.as_deref());
        (is_carrier, autorepeat, false, decision)
    });

    if needs_hid_refresh {
        schedule_caps_lock_hid_refresh();
    }

    match decision {
        EngineDecision::PassThrough => {
            if is_carrier_event {
                // CapsLock chord missed (e.g. plain CapsLock when only Cmd+CapsLock is
                // mapped) or app-switch race: toggle real CapsLock instead of swallowing.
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
        EngineDecision::Replace(outputs) => match outputs.as_slice() {
            [] => ptr::null_mut(),
            [single] => build_cg_event(*single, alpha_shift_flag, timestamp)
                .map_or(ptr::null_mut(), OwnedCgEvent::into_raw),
            many => {
                for &output in many {
                    if let Some(ev) = build_cg_event(output, alpha_shift_flag, timestamp) {
                        // SAFETY: `proxy` is live for the duration of `tap_callback`,
                        // and STATE borrow was already dropped above.
                        unsafe { CGEventTapPostEvent(proxy, ev.as_ptr()) };
                    }
                }
                ptr::null_mut()
            }
        },
    }
}

fn handle_tap_timeout_on_main() {
    // Stuck-Modifier Guard: release held keys & virtual modifiers before re-enabling or tearing down.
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
    // SAFETY: `tap_ptr` is owned by main-thread `STATE` for the duration of this call.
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
        // macOS can deliver tap-disabled notifications with a null event pointer,
        // so handle them before checking `event.is_null()`.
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
        // Pass our own synthetic events straight through to prevent re-entrancy.
        if unsafe { CGEventGetIntegerValueField(event, K_CG_EVENT_SOURCE_USER_DATA) }
            == SYNTHETIC_EVENT_USER_DATA
        {
            return event;
        }
        // Secure Input temporarily pauses remapping: release held keys/modifiers,
        // restore CapsLock HID mapping asynchronously, and pass through without destroying the tap.
        if is_secure_event_input_enabled() {
            release_all_on_main();
            schedule_caps_lock_hid_sync(true);
            return event;
        }
        schedule_caps_lock_hid_sync(false);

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

fn observe_status_on_main(caller_owner: Option<&str>) -> StatusSnapshot {
    // macOS caches negative CGPreflight* results per process until relaunch:
    // never query TCC preflight while stopped/ungranted, or status() calls
    // before authorization will break child-probe isolation.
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

    if is_secure_event_input_enabled() {
        // Release held keys/modifiers and restore HID CapsLock while keeping tap/lease active.
        release_all_on_main();
        sync_caps_lock_hid_on_main(true, false);
        return STATE.with(|cell| {
            let state = cell.borrow();
            if state.is_running() {
                StatusSnapshot {
                    supported: true,
                    status: StatusCode::SecureInput,
                    rule_count: state.engine.rule_count(),
                    active_lease_id: visible_lease_for(&state, caller_owner),
                    error: None,
                }
            } else {
                StatusSnapshot {
                    supported: true,
                    status: state.stopped,
                    rule_count: 0,
                    active_lease_id: None,
                    error: None,
                }
            }
        });
    }

    // Re-engage CapsLock HID carrier automatically once Secure Input clears.
    sync_caps_lock_hid_on_main(false, false);

    STATE.with(|cell| {
        let state = cell.borrow();
        if state.is_running() {
            StatusSnapshot {
                supported: true,
                status: StatusCode::Active,
                rule_count: state.engine.rule_count(),
                active_lease_id: visible_lease_for(&state, caller_owner),
                error: None,
            }
        } else {
            StatusSnapshot {
                supported: true,
                status: state.stopped,
                rule_count: 0,
                active_lease_id: None,
                error: None,
            }
        }
    })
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
        // Re-verify after crossing onto the main queue so a lease revoked in flight
        // cannot install or reactivate a CGEventTap.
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

        let rule_count = compiled.len();
        // Stuck-Modifier Guard: replacing rules always releases any currently held
        // virtual modifiers and mapped keys before swapping the compiled rule set.
        let releases = STATE.with(|cell| {
            let mut state = cell.borrow_mut();
            let releases = state.engine.replace_rules(compiled);
            state.active_owner = Some(owner);
            state.active_lease_id = Some(lease_id.clone());
            state.stopped = StatusCode::Inactive;
            releases
        });
        post_output_events_global(&releases);
        sync_caps_lock_hid_on_main(secure_input, false);

        resolve_snapshot(
            call,
            StatusSnapshot {
                supported: true,
                status: if secure_input {
                    StatusCode::SecureInput
                } else {
                    StatusCode::Active
                },
                rule_count,
                active_lease_id: Some(lease_id),
                error: None,
            },
        );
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
            let visible_lease = if state.active_owner.as_deref() == Some(owner.as_str()) {
                state.active_lease_id.clone()
            } else {
                None
            };
            StatusSnapshot {
                supported: true,
                status: StatusCode::InvalidRules,
                rule_count: if state.is_running() {
                    state.engine.rule_count()
                } else {
                    0
                },
                active_lease_id: visible_lease,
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

/// Invoked from `leases::on_revoke` outside `LeaseRegistry`'s mutex.
/// Runs synchronously when already on the AppKit main thread (shutdown/reload),
/// and dispatches asynchronously onto the main serial queue otherwise.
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

/// Immediately stops any active `CGEventTap`, restores any HID `UserKeyMapping`
/// override, and releases held mapped keys & virtual modifiers on the AppKit
/// main thread during shutdown or disconnect/reconnect barriers.
pub(crate) fn clear_all() {
    if MainThreadMarker::new().is_none() {
        return;
    }
    stop_on_main(StatusCode::Inactive);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::key_mapping::{MOD_CONTROL, MOD_SHIFT};

    const K_CG_EVENT_FLAG_MASK_NON_COALESCED: u64 = 0x0000_0100;
    const K_CG_EVENT_FLAG_MASK_NUMERIC_PAD: u64 = 0x0020_0000;
    const K_CG_EVENT_FLAG_MASK_SECONDARY_FN: u64 = 0x0080_0000;
    const HID_USAGE_ESCAPE: i64 = 0x0007_0000_0029;
    const HID_USAGE_LEFT_OPTION: i64 = 0x0007_0000_00E2;
    const HID_USAGE_LEFT_COMMAND: i64 = 0x0007_0000_00E3;

    fn make_mapping_entry(src_key: &OwnedCf, dst_key: &OwnedCf, src: i64, dst: i64) -> OwnedCf {
        let dict = OwnedCf::from_create(unsafe {
            CFDictionaryCreateMutable(
                ptr::null(),
                2,
                &raw const kCFTypeDictionaryKeyCallBacks,
                &raw const kCFTypeDictionaryValueCallBacks,
            )
        })
        .expect("CFDictionaryCreateMutable");
        let src_val = cf_number_i64(src).expect("cf_number_i64 src");
        let dst_val = cf_number_i64(dst).expect("cf_number_i64 dst");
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
    fn modify_flags_preserves_numeric_pad_secondary_fn_non_coalesced_and_alpha_shift() {
        let input_flags = K_CG_EVENT_FLAG_MASK_NUMERIC_PAD
            | K_CG_EVENT_FLAG_MASK_SECONDARY_FN
            | K_CG_EVENT_FLAG_MASK_NON_COALESCED
            | K_CG_EVENT_FLAG_MASK_ALPHA_SHIFT
            | K_CG_EVENT_FLAG_MASK_COMMAND
            | NX_DEVICERCMDKEYMASK;
        let effective = EffectiveModifiers {
            generic: MOD_CONTROL | MOD_SHIFT,
            sides: SIDE_LEFT_CONTROL | SIDE_LEFT_SHIFT,
        };

        let merged = merge_flags_preserving_non_modifiers(input_flags, effective);
        assert_ne!(merged & K_CG_EVENT_FLAG_MASK_NUMERIC_PAD, 0);
        assert_ne!(merged & K_CG_EVENT_FLAG_MASK_SECONDARY_FN, 0);
        assert_ne!(merged & K_CG_EVENT_FLAG_MASK_NON_COALESCED, 0);
        assert_ne!(merged & K_CG_EVENT_FLAG_MASK_ALPHA_SHIFT, 0);
        // Replaced physical Command bits must be cleared.
        assert_eq!(merged & K_CG_EVENT_FLAG_MASK_COMMAND, 0);
        assert_eq!(merged & NX_DEVICERCMDKEYMASK, 0);
        // Effective virtual Control + Shift bits must be set.
        assert_ne!(merged & K_CG_EVENT_FLAG_MASK_CONTROL, 0);
        assert_ne!(merged & NX_DEVICELCTLKEYMASK, 0);
        assert_ne!(merged & K_CG_EVENT_FLAG_MASK_SHIFT, 0);
        assert_ne!(merged & NX_DEVICELSHIFTKEYMASK, 0);
    }

    #[test]
    fn sanitize_previous_mapping_strips_sigkill_capslock_f20_residue_only() {
        let src_key = cf_string("HIDKeyboardModifierMappingSrc").unwrap();
        let dst_key = cf_string("HIDKeyboardModifierMappingDst").unwrap();

        // 1. Only self-injected CapsLock -> F20 residue -> collapses to None.
        let only_residue = OwnedCf::from_create(unsafe {
            CFArrayCreateMutable(ptr::null(), 1, &raw const kCFTypeArrayCallBacks)
        })
        .unwrap();
        let residue_entry = make_mapping_entry(
            &src_key,
            &dst_key,
            HID_USAGE_CAPS_LOCK,
            HID_USAGE_F20_CARRIER,
        );
        unsafe { CFArrayAppendValue(only_residue.as_ptr(), residue_entry.as_const_ptr()) };
        assert!(sanitize_previous_mapping(Some(&only_residue), &src_key, &dst_key).is_none());

        // 2. Mixed user mapping + residue -> preserves user Option->Cmd and custom CapsLock->Esc.
        let mixed = OwnedCf::from_create(unsafe {
            CFArrayCreateMutable(ptr::null(), 3, &raw const kCFTypeArrayCallBacks)
        })
        .unwrap();
        let opt_to_cmd = make_mapping_entry(
            &src_key,
            &dst_key,
            HID_USAGE_LEFT_OPTION,
            HID_USAGE_LEFT_COMMAND,
        );
        let caps_to_esc =
            make_mapping_entry(&src_key, &dst_key, HID_USAGE_CAPS_LOCK, HID_USAGE_ESCAPE);
        unsafe {
            CFArrayAppendValue(mixed.as_ptr(), opt_to_cmd.as_const_ptr());
            CFArrayAppendValue(mixed.as_ptr(), residue_entry.as_const_ptr());
            CFArrayAppendValue(mixed.as_ptr(), caps_to_esc.as_const_ptr());
        }
        let cleaned = sanitize_previous_mapping(Some(&mixed), &src_key, &dst_key)
            .expect("user mappings must be preserved");
        let count = unsafe { CFArrayGetCount(cleaned.as_const_ptr()) };
        assert_eq!(count, 2);
        for idx in 0..count {
            let entry = unsafe { CFArrayGetValueAtIndex(cleaned.as_const_ptr(), idx) };
            assert!(!is_self_carrier_mapping_entry(entry, &src_key, &dst_key));
        }
    }

    #[test]
    fn iokit_client_outlives_retained_keyboard_services_on_read_and_drop() {
        // Read-only verification of the P0 IOKit lifetime invariant:
        // retaining IOHIDServiceClientRef while keeping its parent IOHIDEventSystemClientRef
        // alive, querying a live property, and releasing every service BEFORE the client.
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
        let mut retained = Vec::new();
        let count = unsafe { CFArrayGetCount(services.as_const_ptr()) };
        for i in 0..count {
            let svc_raw =
                unsafe { CFArrayGetValueAtIndex(services.as_const_ptr(), i) } as *mut c_void;
            if svc_raw.is_null() {
                continue;
            }
            let is_kbd = unsafe {
                IOHIDServiceClientConformsTo(
                    svc_raw,
                    K_HID_PAGE_GENERIC_DESKTOP,
                    K_HID_USAGE_GD_KEYBOARD,
                ) != 0
            };
            if is_kbd && let Some(owned) = OwnedCf::from_retain(svc_raw.cast_const()) {
                retained.push((service_registry_id(owned.as_ptr()), owned));
            }
        }
        // Drop the CopyServices array first; retained services must stay valid while client lives.
        drop(services);
        for (reg_id, svc) in &retained {
            assert!(reg_id.is_some());
            let _prop = OwnedCf::from_create(unsafe {
                IOHIDServiceClientCopyProperty(svc.as_ptr(), prop_key.as_const_ptr())
            });
        }
        // Drop every child service BEFORE releasing the parent client.
        drop(retained);
        drop(client);
    }
}
