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

//! Listens to the target app: its Accessibility notifications, and the moment the window server
//! hands it the events we posted. Both arrive on one run-loop thread and wake whoever waits.

use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use objc2_application_services::{AXError, AXObserver, AXUIElement};
use objc2_core_foundation::{
    CFMachPort, CFRetained, CFRunLoop, CFRunLoopSource, CFRunLoopSourceContext, CFString,
    kCFRunLoopCommonModes,
};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventTapOptions, CGEventTapPlacement, CGEventTapProxy, CGEventType,
};

use super::ax::Element;

/// Notifications that show the app did something with an action.
const CHANGES: &[&str] = &[
    "AXValueChanged",
    "AXTitleChanged",
    "AXCreated",
    "AXWindowCreated",
    "AXSheetCreated",
    "AXFocusedWindowChanged",
    "AXMainWindowChanged",
    "AXFocusedUIElementChanged",
    "AXLayoutChanged",
    "AXMenuOpened",
    "AXMenuClosed",
];

/// Notifications that show the app is busy but not that it is done: System Settings sends them
/// while the old pane is still up, up to 100 ms before the new one replaces it.
const STIRRINGS: &[&str] = &[
    "AXUIElementDestroyed",
    "AXSelectedRowsChanged",
    "AXSelectedChildrenChanged",
    "AXRowCountChanged",
    "AXSelectedTextChanged",
];

const KEPT: usize = 256;

/// Left button down and up, key down and up, scroll wheel: the kinds of event we post. The
/// other buttons are there for what the person does.
const TAPPED: u64 = 1 << 1 | 1 << 2 | 1 << 3 | 1 << 10 | 1 << 11 | 1 << 22 | 1 << 25;

#[derive(Default)]
struct State {
    count: u64,
    last: Option<Instant>,
    last_change: Option<Instant>,
    menu_closed: Option<Instant>,
    changed: Vec<(Instant, Element)>,
    /// The stamp of the last of our events that reached the app.
    delivered: i64,
    /// The last event that reached the app and was not ours.
    foreign: Option<Instant>,
    tap: Option<bool>,
    /// The app whose events count.
    tapped: i32,
}

/// What one event tap is for. A tap stays in the run loop when the script moves on to another
/// app, and what reaches the app it left says nothing about the one the script works in now.
struct Tap {
    signals: &'static Signals,
    pid: i32,
    mark: i64,
}

impl State {
    /// One event reached the app. `ours` says that this process sent it, and `mark` and `stamp`
    /// are what it carries. An event of ours without our mark is a message of `input::make_key`,
    /// which arrives as a click.
    fn reached(&mut self, ours: bool, mark: i64, own_mark: i64, stamp: i64, now: Instant) {
        if !ours {
            self.foreign = Some(now);
        } else if mark == own_mark {
            self.delivered = self.delivered.max(stamp);
        }
    }
}

#[derive(Default)]
pub struct Signals {
    state: Mutex<State>,
    arrived: Condvar,
}

impl Signals {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn count(&self) -> u64 {
        self.lock().count
    }

    /// Waits until a notification arrives after the one numbered `seen`, or until `limit` passes.
    pub fn wait_after(&self, seen: u64, limit: Duration) {
        let state = self.lock();
        drop(
            self.arrived
                .wait_timeout_while(state, limit, |state| state.count == seen),
        );
    }

    /// Waits until our event with the stamp `event` reached the app. False when it did not in
    /// time, or when this cannot be observed.
    pub fn wait_delivered(&self, event: i64, limit: Duration) -> bool {
        let state = self.lock();
        let (state, _) = self
            .arrived
            .wait_timeout_while(state, limit, |state| {
                state.tap != Some(false) && state.delivered < event
            })
            .unwrap_or_else(PoisonError::into_inner);
        state.delivered >= event
    }

    /// Waits until events to the app can be observed; false when they never can.
    pub fn wait_tap(&self, limit: Duration) -> bool {
        let state = self.lock();
        let (state, _) = self
            .arrived
            .wait_timeout_while(state, limit, |state| state.tap.is_none())
            .unwrap_or_else(PoisonError::into_inner);
        state.tap == Some(true)
    }

    /// How long ago an event reached the app that this process did not post: the person's own,
    /// or another program's.
    pub fn foreign_ago(&self) -> Option<Duration> {
        self.lock().foreign.map(|at| at.elapsed())
    }

    pub fn changed_since(&self, at: Instant) -> bool {
        self.lock().last_change.is_some_and(|last| last >= at)
    }

    pub fn menu_closed_since(&self, at: Instant) -> bool {
        self.lock().menu_closed.is_some_and(|closed| closed >= at)
    }

    /// How long the app has been silent.
    pub fn quiet_for(&self) -> Duration {
        self.lock()
            .last
            .map_or(Duration::MAX, |last| last.elapsed())
    }

    pub fn changed_elements_since(&self, at: Instant) -> Vec<Element> {
        self.lock()
            .changed
            .iter()
            .filter(|(when, _)| *when >= at)
            .map(|(_, element)| element.clone())
            .collect()
    }
}

unsafe extern "C-unwind" fn on_notification(
    _observer: NonNull<AXObserver>,
    element: NonNull<AXUIElement>,
    notification: NonNull<CFString>,
    signals: *mut c_void,
) {
    // SAFETY: `signals` is the `&'static Signals` given at registration; the element and the name
    // are valid for the length of the call.
    let (signals, element, name) = unsafe {
        (
            &*signals.cast::<Signals>(),
            Element::from_raw(element),
            notification.as_ref().to_string(),
        )
    };
    let now = Instant::now();
    let mut state = signals.lock();
    state.count += 1;
    state.last = Some(now);
    if name == "AXMenuClosed" {
        state.menu_closed = Some(now);
    }
    if CHANGES.contains(&name.as_str()) {
        state.last_change = Some(now);
        if state.changed.len() == KEPT {
            state.changed.remove(0);
        }
        state.changed.push((now, element));
    }
    drop(state);
    signals.arrived.notify_all();
}

unsafe extern "C-unwind" fn on_event(
    _proxy: CGEventTapProxy,
    kind: CGEventType,
    event: NonNull<CGEvent>,
    tap: *mut c_void,
) -> *mut CGEvent {
    if kind != CGEventType::TapDisabledByTimeout && kind != CGEventType::TapDisabledByUserInput {
        // SAFETY: `tap` is the `&'static Tap` given at creation; the event is valid for the
        // length of the call.
        let (tap, sent) = unsafe { (&*tap.cast::<Tap>(), event.as_ref()) };
        // A posted event carries the process that posted it.
        let sender =
            CGEvent::integer_value_field(Some(sent), CGEventField::EventSourceUnixProcessID);
        let mark = CGEvent::integer_value_field(Some(sent), CGEventField::EventSourceUserData);
        let stamp = i64::try_from(CGEvent::timestamp(Some(sent))).unwrap_or(i64::MAX);
        let mut state = tap.signals.lock();
        if state.tapped == tap.pid {
            state.reached(
                sender == i64::from(std::process::id()),
                mark,
                tap.mark,
                stamp,
                Instant::now(),
            );
            drop(state);
            tap.signals.arrived.notify_all();
        }
    }
    event.as_ptr()
}

struct ThreadLoop(CFRetained<CFRunLoop>);
// SAFETY: CFRunLoop's functions to add and remove sources and to wake it may be called from any
// thread; nothing else is used.
unsafe impl Send for ThreadLoop {}
// SAFETY: see above.
unsafe impl Sync for ThreadLoop {}

/// The run-loop thread and what it listens to.
pub struct Watcher {
    pub signals: &'static Signals,
    run_loop: &'static ThreadLoop,
    observer: Option<CFRetained<AXObserver>>,
    /// What the events of this process's `Input` carry.
    mark: i64,
}

// SAFETY: the observer is only used to add and remove its run-loop source, which any thread may do.
unsafe impl Send for Watcher {}

impl Watcher {
    pub fn new(mark: i64) -> Self {
        // One per desktop, kept for the life of the process: callbacks may still be running when
        // a watcher is dropped.
        let signals: &'static Signals = Box::leak(Box::default());
        let (send, receive) = mpsc::channel();
        thread::spawn(move || {
            let run_loop = CFRunLoop::current().expect("every thread has a run loop");
            // A run loop without sources returns at once; this one never fires.
            let mut context = CFRunLoopSourceContext {
                version: 0,
                info: ptr::null_mut(),
                retain: None,
                release: None,
                copyDescription: None,
                equal: None,
                hash: None,
                schedule: None,
                cancel: None,
                perform: None,
            };
            // SAFETY: the context is valid for the call, which copies it.
            let idle = unsafe { CFRunLoopSource::new(None, 0, &mut context) };
            // SAFETY: reads a constant string.
            run_loop.add_source(idle.as_deref(), unsafe { kCFRunLoopCommonModes });
            if send.send(ThreadLoop(run_loop)).is_ok() {
                CFRunLoop::run();
            }
        });
        let run_loop = receive.recv().expect("the run-loop thread starts");
        Self {
            signals,
            run_loop: Box::leak(Box::new(run_loop)),
            observer: None,
            mark,
        }
    }

    /// Starts listening to an app and stops listening to the one before. Returns false when the
    /// app does not take observers yet, which is normal while it starts.
    pub fn watch(&mut self, pid: i32) -> bool {
        self.stop();
        let mut out: *mut AXObserver = ptr::null_mut();
        // SAFETY: `out` receives an observer we own when the call succeeds.
        let error =
            unsafe { AXObserver::create(pid, Some(on_notification), NonNull::from(&mut out)) };
        let Some(observer) = NonNull::new(out).filter(|_| error == AXError::Success) else {
            return false;
        };
        // SAFETY: a created observer with a +1 retain count.
        let observer = unsafe { CFRetained::from_raw(observer) };
        let app = Element::app(pid);
        let refcon = ptr::from_ref(self.signals).cast_mut().cast::<c_void>();
        for name in CHANGES.iter().chain(STIRRINGS) {
            // SAFETY: `refcon` is a `&'static Signals`, as the callback expects.
            let error =
                unsafe { observer.add_notification(app.raw(), &CFString::from_str(name), refcon) };
            if error == AXError::CannotComplete {
                return false;
            }
        }
        // SAFETY: the observer is valid, and the constant is a string.
        unsafe {
            self.run_loop
                .0
                .add_source(Some(&observer.run_loop_source()), kCFRunLoopCommonModes)
        };
        self.observer = Some(observer);
        true
    }

    /// Starts observing the events that reach the app. Runs on its own thread, because the first
    /// connection to the window server takes about 50 ms.
    pub fn tap(&self, pid: i32) {
        let (signals, run_loop) = (self.signals, self.run_loop);
        let mut state = signals.lock();
        state.tap = None;
        state.foreign = None;
        state.tapped = pid;
        drop(state);
        let tap: &'static Tap = Box::leak(Box::new(Tap {
            signals,
            pid,
            mark: self.mark,
        }));
        thread::spawn(move || {
            let refcon = ptr::from_ref(tap).cast_mut().cast::<c_void>();
            // SAFETY: a listen-only tap on one process; `refcon` is a `&'static Tap`.
            let tap = unsafe {
                CGEvent::tap_create_for_pid(
                    pid,
                    CGEventTapPlacement::TailAppendEventTap,
                    CGEventTapOptions::ListenOnly,
                    TAPPED,
                    Some(on_event),
                    refcon,
                )
            };
            let source = tap
                .as_deref()
                .and_then(|tap| CFMachPort::new_run_loop_source(None, Some(tap), 0));
            if let Some(source) = &source {
                // SAFETY: reads a constant string.
                run_loop
                    .0
                    .add_source(Some(source), unsafe { kCFRunLoopCommonModes });
            }
            signals.lock().tap = Some(source.is_some());
            signals.arrived.notify_all();
        });
    }

    fn stop(&mut self) {
        if let Some(observer) = self.observer.take() {
            // SAFETY: the observer is valid, and the constant is a string.
            unsafe {
                self.run_loop
                    .0
                    .remove_source(Some(&observer.run_loop_source()), kCFRunLoopCommonModes)
            };
        }
        let mut state = self.signals.lock();
        state.changed.clear();
        state.last_change = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_marked_events_of_this_process_count_as_delivered_and_only_others_as_the_persons() {
        let (mark, now) = (7, Instant::now());
        let mut state = State::default();
        state.reached(true, mark, mark, 500, now);
        state.reached(true, mark, mark, 300, now);
        assert_eq!((state.delivered, state.foreign), (500, None));
        // A message of `make_key` arrives with a later time and no mark.
        state.reached(true, 0, mark, 900, now);
        assert_eq!((state.delivered, state.foreign), (500, None));
        state.reached(false, mark, mark, 950, now);
        assert_eq!((state.delivered, state.foreign), (500, Some(now)));
    }
}
