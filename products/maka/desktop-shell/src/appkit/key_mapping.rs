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

//! Pure-Rust macOS `CGEventTap` global key remapping engine.
//!
//! All CoreFoundation RunLoop handles and held-key release state live in the
//! AppKit main-thread `STATE` cell. Teardown always releases the `RefCell`
//! borrow before invalidating RunLoop sources or calling `CGEventPost`.

use std::{
    cell::RefCell,
    ffi::c_void,
    mem::ManuallyDrop,
    ptr::{self, NonNull},
};

use dispatch2::DispatchQueue;
use nsh_engine::{HostCall, JsonValue};
use nsh_platform_macos::objc2::MainThreadMarker;

use crate::{
    key_mapping::{
        CompiledRuleSet, KEY_COUNT, KeyDownAction, KeyMappingRule, StatusCode, StatusSnapshot,
        TranslationEngine,
    },
    leases::{PrivilegedCapability, verify as verify_lease},
};

const K_CG_SESSION_EVENT_TAP: u32 = 1;
const K_CG_ANNOTATED_SESSION_EVENT_TAP: u32 = 2;
const K_CG_HEAD_INSERT_EVENT_TAP: u32 = 0;
const K_CG_EVENT_TAP_OPTION_DEFAULT: u32 = 0;

const K_CG_EVENT_KEY_DOWN: u32 = 10;
const K_CG_EVENT_KEY_UP: u32 = 11;
const K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT: u32 = 0xFFFF_FFFE;
const K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT: u32 = 0xFFFF_FFFF;

const K_CG_KEYBOARD_EVENT_AUTOREPEAT: u32 = 8;
const K_CG_KEYBOARD_EVENT_KEYCODE: u32 = 9;

const K_CG_EVENT_FLAG_MASK_ALPHA_SHIFT: u64 = 0x0001_0000;
const K_CG_EVENT_FLAG_MASK_SHIFT: u64 = 0x0002_0000;
const K_CG_EVENT_FLAG_MASK_CONTROL: u64 = 0x0004_0000;
const K_CG_EVENT_FLAG_MASK_ALTERNATE: u64 = 0x0008_0000;
const K_CG_EVENT_FLAG_MASK_COMMAND: u64 = 0x0010_0000;

const MODIFIER_FLAGS: [u64; 4] = [
    K_CG_EVENT_FLAG_MASK_SHIFT,
    K_CG_EVENT_FLAG_MASK_CONTROL,
    K_CG_EVENT_FLAG_MASK_ALTERNATE,
    K_CG_EVENT_FLAG_MASK_COMMAND,
];

const WATCHDOG_INTERVAL_SECS: f64 = 0.25;

type CgEventTapCallback =
    unsafe extern "C" fn(*mut c_void, u32, *mut c_void, *mut c_void) -> *mut c_void;
type CfRunLoopTimerCallback = unsafe extern "C" fn(*mut c_void, *mut c_void);

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFRunLoopCommonModes: *const c_void;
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
    fn CGEventCreateCopy(event: *mut c_void) -> *mut c_void;
    fn CGEventSetType(event: *mut c_void, event_type: u32);
    fn CGEventGetTimestamp(event: *mut c_void) -> u64;
    fn CGEventSetTimestamp(event: *mut c_void, timestamp: u64);
    fn CGEventGetFlags(event: *mut c_void) -> u64;
    fn CGEventSetFlags(event: *mut c_void, flags: u64);
    fn CGEventGetIntegerValueField(event: *mut c_void, field: u32) -> i64;
    fn CGEventSetIntegerValueField(event: *mut c_void, field: u32, value: i64);
    fn CGEventTapEnable(tap: *mut c_void, enable: bool);
    fn CGEventTapIsEnabled(tap: *mut c_void) -> bool;
    fn CGEventPost(tap: u32, event: *mut c_void);
    fn CGPreflightListenEventAccess() -> bool;
    fn CGPreflightPostEventAccess() -> bool;
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn IsSecureEventInputEnabled() -> u8;
}

unsafe extern "C" {
    fn clock_gettime_nsec_np(clock_id: libc::clockid_t) -> u64;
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
    engine: TranslationEngine<OwnedCgEvent>,
    tap: Option<OwnedMachPort>,
    source: Option<OwnedRunLoopSource>,
    watchdog: Option<OwnedRunLoopTimer>,
    active_owner: Option<String>,
    active_lease_id: Option<String>,
    stopped: StatusCode,
}

impl TapState {
    fn new() -> Self {
        Self {
            engine: TranslationEngine::default(),
            tap: None,
            source: None,
            watchdog: None,
            active_owner: None,
            active_lease_id: None,
            stopped: StatusCode::Inactive,
        }
    }

    fn is_running(&self) -> bool {
        self.tap.is_some()
    }
}

thread_local! {
    static STATE: RefCell<TapState> = RefCell::new(TapState::new());
}

fn modifiers_from_flags(flags: u64) -> u8 {
    let mut out = 0u8;
    for (bit, &mask) in MODIFIER_FLAGS.iter().enumerate() {
        if (flags & mask) != 0 {
            out |= 1u8 << bit;
        }
    }
    out
}

fn flags_for_rule(input_flags: u64, to_modifiers: u8) -> u64 {
    let mut flags = input_flags & K_CG_EVENT_FLAG_MASK_ALPHA_SHIFT;
    for (bit, &mask) in MODIFIER_FLAGS.iter().enumerate() {
        if (to_modifiers & (1u8 << bit)) != 0 {
            flags |= mask;
        }
    }
    flags
}

fn is_secure_event_input_enabled() -> bool {
    // SAFETY: argument-free Carbon query safe on the main thread.
    unsafe { IsSecureEventInputEnabled() != 0 }
}

fn has_event_tap_permissions() -> bool {
    // SAFETY: argument-free CoreGraphics TCC preflights.
    unsafe { CGPreflightListenEventAccess() && CGPreflightPostEventAccess() }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TimeoutRecovery {
    Reenabled,
    StopPermissionRequired,
    StopUnavailable,
}

fn decide_timeout_recovery(
    has_permissions: bool,
    reenable: impl FnOnce() -> bool,
) -> TimeoutRecovery {
    if !has_permissions {
        return TimeoutRecovery::StopPermissionRequired;
    }
    if reenable() {
        TimeoutRecovery::Reenabled
    } else {
        TimeoutRecovery::StopUnavailable
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ObservedAction {
    StopPermissionRequired,
    PauseSecureInput,
    ReportCurrent,
}

fn decide_observed_action(has_permissions: bool, secure_input: bool) -> ObservedAction {
    if !has_permissions {
        ObservedAction::StopPermissionRequired
    } else if secure_input {
        ObservedAction::PauseSecureInput
    } else {
        ObservedAction::ReportCurrent
    }
}

fn post_held_releases(held: Vec<OwnedCgEvent>) {
    for event in held {
        // SAFETY: each entry is an owned key-up CGEventRef; posting after tap
        // invalidation ensures synthetic releases never re-enter our callback.
        unsafe {
            let now = clock_gettime_nsec_np(libc::CLOCK_UPTIME_RAW);
            CGEventSetTimestamp(event.as_ptr(), now);
            CGEventPost(K_CG_ANNOTATED_SESSION_EVENT_TAP, event.as_ptr());
        }
    }
}

fn stop_on_main(reason: StatusCode) {
    let (watchdog, source, tap, held) = STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        let watchdog = state.watchdog.take();
        let source = state.source.take();
        let tap = state.tap.take();
        let held = state.engine.drain_held();
        state.engine.clear_rules();
        state.active_owner = None;
        state.active_lease_id = None;
        state.stopped = reason;
        (watchdog, source, tap, held)
    });
    // Drop handles and post synthetic key-ups after releasing STATE borrow so
    // any re-entrant RunLoop callback cannot double-borrow the RefCell.
    drop(watchdog);
    drop(source);
    drop(tap);
    post_held_releases(held);
}

fn start_on_main() -> bool {
    let mask = (1u64 << K_CG_EVENT_KEY_DOWN) | (1u64 << K_CG_EVENT_KEY_UP);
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

    STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        state.tap = Some(tap);
        state.source = Some(source);
        state.watchdog = Some(watchdog);
    });
    true
}

fn translate_event(event_type: u32, event: *mut c_void) -> *mut c_void {
    // SAFETY: `event` is a valid non-null CGEventRef borrowed from CoreGraphics.
    let key = unsafe { CGEventGetIntegerValueField(event, K_CG_KEYBOARD_EVENT_KEYCODE) };
    if !(0..KEY_COUNT as i64).contains(&key) {
        return event;
    }
    let key = key as u16;
    // SAFETY: reading event fields from the borrowed CGEventRef.
    let timestamp = unsafe { CGEventGetTimestamp(event) };

    if event_type == K_CG_EVENT_KEY_UP {
        let release = STATE.with(|cell| cell.borrow_mut().engine.on_key_up(key));
        return match release {
            Some(up) => {
                // SAFETY: `up` is an owned CGEventRef transferred to CoreGraphics.
                unsafe { CGEventSetTimestamp(up.as_ptr(), timestamp) };
                up.into_raw()
            }
            None => event,
        };
    }

    // SAFETY: reading flags and autorepeat field from the borrowed CGEventRef.
    let input_flags = unsafe { CGEventGetFlags(event) };
    let autorepeat =
        unsafe { CGEventGetIntegerValueField(event, K_CG_KEYBOARD_EVENT_AUTOREPEAT) != 0 };
    let modifiers = modifiers_from_flags(input_flags);

    STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        match state
            .engine
            .on_key_down(key, modifiers, autorepeat, |rule: KeyMappingRule| {
                // SAFETY: creating paired keyboard events with NULL event source.
                let down = OwnedCgEvent::new(unsafe {
                    CGEventCreateKeyboardEvent(ptr::null(), rule.to_key, true)
                })?;
                let up = OwnedCgEvent::new(unsafe {
                    CGEventCreateKeyboardEvent(ptr::null(), rule.to_key, false)
                })?;
                let flags = flags_for_rule(input_flags, rule.to_modifiers);
                // SAFETY: configuring freshly created owned events.
                unsafe {
                    CGEventSetTimestamp(down.as_ptr(), timestamp);
                    CGEventSetFlags(down.as_ptr(), flags);
                    CGEventSetFlags(up.as_ptr(), flags);
                }
                Some((down, up))
            }) {
            KeyDownAction::Mapped(down) => down.into_raw(),
            KeyDownAction::RepeatHeld(held_up) => {
                // SAFETY: cloning our owned held release event to synthesize a key-down repeat.
                match OwnedCgEvent::new(unsafe { CGEventCreateCopy(held_up.as_ptr()) }) {
                    Some(repeat) => {
                        unsafe {
                            CGEventSetType(repeat.as_ptr(), K_CG_EVENT_KEY_DOWN);
                            CGEventSetIntegerValueField(
                                repeat.as_ptr(),
                                K_CG_KEYBOARD_EVENT_AUTOREPEAT,
                                1,
                            );
                            CGEventSetTimestamp(repeat.as_ptr(), timestamp);
                        }
                        repeat.into_raw()
                    }
                    None => ptr::null_mut(),
                }
            }
            KeyDownAction::PassThrough => event,
        }
    })
}

fn release_held_on_main() {
    let held = STATE.with(|cell| cell.borrow_mut().engine.drain_held());
    post_held_releases(held);
}

fn handle_tap_timeout_on_main() {
    // Release any held mapped keys outside STATE borrow before re-enabling or tearing down.
    release_held_on_main();
    let tap_ptr = STATE.with(|cell| cell.borrow().tap.as_ref().map(|tap| tap.0.as_ptr()));
    let Some(tap_ptr) = tap_ptr else {
        return;
    };
    match decide_timeout_recovery(has_event_tap_permissions(), || {
        // SAFETY: `tap_ptr` is owned by main-thread `STATE` for the duration of this call.
        unsafe {
            CGEventTapEnable(tap_ptr, true);
            CGEventTapIsEnabled(tap_ptr)
        }
    }) {
        TimeoutRecovery::Reenabled => {}
        TimeoutRecovery::StopPermissionRequired => stop_on_main(StatusCode::PermissionRequired),
        TimeoutRecovery::StopUnavailable => stop_on_main(StatusCode::Unavailable),
    }
}

unsafe extern "C" fn tap_callback(
    _proxy: *mut c_void,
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
            stop_on_main(StatusCode::Unavailable);
            return event;
        }
        if event.is_null() {
            return event;
        }
        // Secure Input temporarily pauses remapping: release held keys and pass
        // through without destroying the tap so remapping resumes automatically.
        if is_secure_event_input_enabled() {
            release_held_on_main();
            return event;
        }
        if event_type != K_CG_EVENT_KEY_DOWN && event_type != K_CG_EVENT_KEY_UP {
            return event;
        }
        translate_event(event_type, event)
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
    let action =
        decide_observed_action(has_event_tap_permissions(), is_secure_event_input_enabled());
    let running = STATE.with(|cell| cell.borrow().is_running());
    match action {
        ObservedAction::StopPermissionRequired => {
            if running {
                stop_on_main(StatusCode::PermissionRequired);
            }
            StatusSnapshot {
                supported: true,
                status: StatusCode::PermissionRequired,
                rule_count: 0,
                active_lease_id: None,
                error: None,
            }
        }
        ObservedAction::PauseSecureInput => {
            if running {
                // Release held keys while keeping tap, rules, and lease active for auto-resume.
                release_held_on_main();
            }
            STATE.with(|cell| {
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
                        status: StatusCode::SecureInput,
                        rule_count: 0,
                        active_lease_id: None,
                        error: None,
                    }
                }
            })
        }
        ObservedAction::ReportCurrent => STATE.with(|cell| {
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
                let status = if state.stopped == StatusCode::Unavailable {
                    StatusCode::Unavailable
                } else {
                    StatusCode::Inactive
                };
                StatusSnapshot {
                    supported: true,
                    status,
                    rule_count: 0,
                    active_lease_id: None,
                    error: None,
                }
            }
        }),
    }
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
        let (running, owner_changed) = STATE.with(|cell| {
            let state = cell.borrow();
            let changed = state
                .active_owner
                .as_deref()
                .is_some_and(|existing| existing != owner);
            (state.is_running(), changed)
        });
        if owner_changed || secure_input {
            release_held_on_main();
        }
        if !running && !start_on_main() {
            stop_on_main(StatusCode::Unavailable);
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
        STATE.with(|cell| {
            let mut state = cell.borrow_mut();
            state.engine.replace_rules(compiled);
            state.active_owner = Some(owner);
            state.active_lease_id = Some(lease_id.clone());
            state.stopped = StatusCode::Inactive;
        });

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

/// Immediately stops any active `CGEventTap` and releases held mapped keys on
/// the AppKit main thread during shutdown or disconnect/reconnect barriers.
pub(crate) fn clear_all() {
    if MainThreadMarker::new().is_none() {
        return;
    }
    stop_on_main(StatusCode::Inactive);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeout_recovery_reenables_when_permitted_and_stops_on_failure_or_lost_access() {
        assert_eq!(
            decide_timeout_recovery(true, || true),
            TimeoutRecovery::Reenabled
        );
        assert_eq!(
            decide_timeout_recovery(true, || false),
            TimeoutRecovery::StopUnavailable
        );
        assert_eq!(
            decide_timeout_recovery(false, || panic!("must not re-enable without permissions")),
            TimeoutRecovery::StopPermissionRequired
        );
    }

    #[test]
    fn observed_action_distinguishes_permission_loss_from_temporary_secure_input_pause() {
        assert_eq!(
            decide_observed_action(false, false),
            ObservedAction::StopPermissionRequired
        );
        // Permission loss takes precedence over Secure Input pause.
        assert_eq!(
            decide_observed_action(false, true),
            ObservedAction::StopPermissionRequired
        );
        assert_eq!(
            decide_observed_action(true, true),
            ObservedAction::PauseSecureInput
        );
        // Leaving Secure Input resumes Active reporting automatically.
        assert_eq!(
            decide_observed_action(true, false),
            ObservedAction::ReportCurrent
        );
    }
}
