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

//! Keyboard and pointer events sent to one app, without moving the person's pointer or taking
//! the keyboard from the app in front.

use std::ffi::{c_int, c_void};
use std::sync::OnceLock;
use std::thread;
use std::time::Duration;

use objc2_application_services::{AXError, AXUIElement};
use objc2_core_foundation::{CFRetained, CGPoint, CGRect};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventType,
    CGMouseButton, CGScrollEventUnit,
};

use crate::desktop::{Permit, Stopped};

use super::ax::Element;
use super::chord::{Chord, key_code};

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ProcessSerialNumber {
    high: u32,
    low: u32,
}

/// Window-server calls that have no public equivalent. Each is optional: without it the engine
/// still works through Accessibility and falls back to bringing the app forward.
struct Private {
    front_process: Option<unsafe extern "C" fn(*mut ProcessSerialNumber) -> c_int>,
    post_record: Option<unsafe extern "C" fn(*mut ProcessSerialNumber, *mut u8) -> c_int>,
    process_for_pid: Option<unsafe extern "C" fn(i32, *mut ProcessSerialNumber) -> i32>,
    pid_for_process: Option<unsafe extern "C" fn(*const ProcessSerialNumber, *mut i32) -> i32>,
    window_of: Option<unsafe extern "C" fn(*const AXUIElement, *mut u32) -> AXError>,
    set_window_location: Option<unsafe extern "C" fn(*const CGEvent, CGPoint)>,
}

fn private() -> &'static Private {
    static PRIVATE: OnceLock<Private> = OnceLock::new();
    PRIVATE.get_or_init(|| {
        let skylight = c"/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight";
        // SAFETY: loads a system framework that the frameworks we link already use.
        let skylight = unsafe { libc::dlopen(skylight.as_ptr(), libc::RTLD_LAZY) };
        let find = |handle: *mut c_void, name: &std::ffi::CStr| {
            // SAFETY: a lookup by name in a valid handle.
            let symbol = unsafe { libc::dlsym(handle, name.as_ptr()) };
            (!symbol.is_null()).then_some(symbol)
        };
        let shared = libc::RTLD_DEFAULT;
        // SAFETY: each symbol is a function with the signature its field declares.
        unsafe {
            Private {
                front_process: find(skylight, c"_SLPSGetFrontProcess")
                    .map(|f| std::mem::transmute(f)),
                post_record: find(skylight, c"SLPSPostEventRecordTo")
                    .map(|f| std::mem::transmute(f)),
                process_for_pid: find(shared, c"GetProcessForPID").map(|f| std::mem::transmute(f)),
                pid_for_process: find(shared, c"GetProcessPID").map(|f| std::mem::transmute(f)),
                window_of: find(shared, c"_AXUIElementGetWindow").map(|f| std::mem::transmute(f)),
                set_window_location: find(shared, c"CGEventSetWindowLocation")
                    .map(|f| std::mem::transmute(f)),
            }
        }
    })
}

/// The app that has the person's keyboard. NSWorkspace answers the same question from a cache
/// that only a running main run loop refreshes.
pub fn front_pid() -> Option<i32> {
    let (front, pid_for) = (private().front_process?, private().pid_for_process?);
    let mut process = ProcessSerialNumber::default();
    let mut pid = 0;
    // SAFETY: both calls write to valid out pointers.
    unsafe { front(&mut process) == 0 && pid_for(&process, &mut pid) == 0 }.then_some(pid)
}

/// The window server's number for a window.
pub fn window_number(window: &Element) -> Option<u32> {
    let mut number = 0;
    // SAFETY: a valid element and a valid out pointer.
    let error = unsafe { private().window_of?(window.raw(), &mut number) };
    (error == AXError::Success && number != 0).then_some(number)
}

fn post_record(pid: i32, record: &mut [u8; 0xf8]) -> bool {
    let (Some(process_for), Some(post)) = (private().process_for_pid, private().post_record) else {
        return false;
    };
    let mut process = ProcessSerialNumber::default();
    // SAFETY: the record is 0xf8 bytes long, as its length field says, and the process is valid.
    unsafe { process_for(pid, &mut process) == 0 && post(&mut process, record.as_mut_ptr()) == 0 }
}

fn record(kind: u8, window: u32) -> [u8; 0xf8] {
    let mut bytes = [0; 0xf8];
    bytes[0x04] = 0xf8;
    bytes[0x08] = kind;
    bytes[0x3c..0x40].copy_from_slice(&window.to_ne_bytes());
    bytes
}

/// Tells an app that it is active, while the person's app stays in front and keeps the keyboard.
/// AppKit needs this to have a key window, and without one it disables commands such as Close.
/// It also lifts App Nap, which makes a covered app answer Accessibility calls 5 to 10 times
/// slower; macOS puts it back after a second or two without events.
pub fn wake(pid: i32, window: u32) -> bool {
    let mut bytes = record(0x0d, window);
    bytes[0x8a] = 0x01;
    post_record(pid, &mut bytes)
}

/// Makes a window of an app that `wake` woke its key window, without raising it.
pub fn make_key(pid: i32, window: u32) -> bool {
    let mut bytes = record(0x01, window);
    bytes[0x20..0x30].fill(0xff);
    bytes[0x3a] = 0x10;
    let down = post_record(pid, &mut bytes);
    bytes[0x08] = 0x02;
    down && post_record(pid, &mut bytes)
}

/// How long ago the person last pressed a key or a button, dragged, or turned the wheel, in
/// whichever app. Events that a program posts to a process do not count. "Any input" is no use
/// here: null events, which nobody caused, reset it every few seconds.
pub fn hardware_idle() -> Duration {
    const KINDS: [CGEventType; 6] = [
        CGEventType::KeyDown,
        CGEventType::LeftMouseDown,
        CGEventType::LeftMouseDragged,
        CGEventType::RightMouseDown,
        CGEventType::OtherMouseDown,
        CGEventType::ScrollWheel,
    ];
    let seconds = KINDS
        .iter()
        .map(|kind| {
            CGEventSource::seconds_since_last_event_type(
                CGEventSourceStateID::HIDSystemState,
                *kind,
            )
        })
        .fold(f64::MAX, f64::min);
    Duration::try_from_secs_f64(seconds).unwrap_or(Duration::MAX)
}

/// Connects to the window server and loads the keyboard layout ahead of need: together they take
/// about 90 ms the first time.
pub fn warm_up() {
    thread::spawn(|| {
        private();
        let source = CGEventSource::new(CGEventSourceStateID::Private);
        CGEvent::new_keyboard_event(source.as_deref(), 0, true);
    });
}

/// The mark of this engine's events when no host gives one of its own.
pub const OWN_MARK: i64 = i64::from_be_bytes(*b"bakadive");

/// Posts events to an app, marks them and stamps them, so that the event tap can tell which
/// arrived and a host can tell them from the person's.
pub struct Input {
    source: Option<CFRetained<CGEventSource>>,
    /// Goes into the field for the data of the event's source. Events that reach an app by other
    /// ways of this process, such as the messages of `make_key`, do not carry it.
    mark: i64,
    /// The time stamp of the last event. Stamps only grow, so the tap knows from the stamp of one
    /// event that all before it arrived.
    pub posted: i64,
    count: i64,
    /// The host's word that it has stopped the goal, when a host gave one.
    stopped: Option<Stopped>,
    /// Events end here instead of in an app.
    #[cfg(test)]
    kept: Option<Vec<CFRetained<CGEvent>>>,
}

// SAFETY: the event source is owned by this value alone and is only used through `&mut self`.
unsafe impl Send for Input {}

impl Input {
    pub fn new(mark: i64) -> Self {
        Self {
            source: None,
            mark,
            posted: 0,
            count: 0,
            stopped: None,
            #[cfg(test)]
            kept: None,
        }
    }

    pub fn heed(&mut self, stopped: Option<Stopped>) {
        self.stopped = stopped;
    }

    pub fn stopped(&self) -> bool {
        self.stopped.as_ref().is_some_and(|stopped| stopped())
    }

    fn post(&mut self, pid: i32, event: Option<CFRetained<CGEvent>>) {
        // The stamp of an event is the time since the Mac started, as apps expect; two events
        // never share one.
        let mut now = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: writes the time to a valid out pointer.
        unsafe { libc::clock_gettime(libc::CLOCK_UPTIME_RAW, &mut now) };
        self.posted = (now.tv_sec * 1_000_000_000 + now.tv_nsec).max(self.posted + 1);
        self.count += 1;
        CGEvent::set_timestamp(event.as_deref(), self.posted.unsigned_abs());
        CGEvent::set_integer_value_field(
            event.as_deref(),
            CGEventField::EventSourceUserData,
            self.mark,
        );
        #[cfg(test)]
        if let Some(kept) = &mut self.kept {
            kept.extend(event);
            return;
        }
        CGEvent::post_to_pid(pid, event.as_deref());
    }

    fn source(&mut self) -> Option<CFRetained<CGEventSource>> {
        if self.source.is_none() {
            // A private state keeps the modifier keys the person holds out of our events.
            self.source = CGEventSource::new(CGEventSourceStateID::Private);
        }
        self.source.clone()
    }

    fn press(&mut self, pid: i32, code: u16, flags: CGEventFlags, text: &str) {
        let source = self.source();
        let units: Vec<u16> = text.encode_utf16().collect();
        for down in [true, false] {
            let event = CGEvent::new_keyboard_event(source.as_deref(), code, down);
            CGEvent::set_flags(event.as_deref(), flags);
            if !units.is_empty() {
                // SAFETY: the pointer and the length describe one live buffer.
                unsafe {
                    CGEvent::keyboard_set_unicode_string(
                        event.as_deref(),
                        units.len() as _,
                        units.as_ptr(),
                    )
                };
            }
            self.post(pid, event);
        }
    }

    pub fn chord(&mut self, pid: i32, chord: Chord, _: &Permit) {
        self.press(pid, chord.code, chord.flags, "");
    }

    /// Types text. `into_text` says that a text control has the keyboard: it takes several
    /// characters per event, while anything else, such as a calculator's keypad, expects one key
    /// at a time. After every `PACE` presses it asks `go_on`, with the stamp of the last event,
    /// whether to type the rest. Before every event it asks the host's question. Returns how many
    /// characters it typed.
    pub fn text(
        &mut self,
        pid: i32,
        text: &str,
        into_text: bool,
        _: &Permit,
        go_on: &mut dyn FnMut(i64) -> bool,
    ) -> usize {
        // macOS cuts the text of one event after 20 UTF-16 units.
        const UNITS: usize = 20;
        const PACE: i64 = 8;
        let mut chunk = String::new();
        let mut asked = self.count;
        for (typed, c) in text.chars().enumerate() {
            let key = match c {
                '\n' | '\r' => Some(36),
                '\t' => Some(48),
                _ => None,
            };
            let full = chunk.encode_utf16().count() + c.len_utf16() > UNITS;
            if !chunk.is_empty() && (key.is_some() || full || !into_text && !joins(c)) {
                self.chunk(pid, &std::mem::take(&mut chunk));
            }
            if chunk.is_empty() && self.stopped() {
                return typed;
            }
            if chunk.is_empty() && self.count - asked >= 2 * PACE {
                asked = self.count;
                if !go_on(self.posted) {
                    return typed;
                }
            }
            match key {
                Some(code) => self.press(pid, code, CGEventFlags::empty(), ""),
                None => chunk.push(c),
            }
        }
        if !chunk.is_empty() {
            self.chunk(pid, &chunk);
        }
        text.chars().count()
    }

    fn chunk(&mut self, pid: i32, chunk: &str) {
        let mut chars = chunk.chars();
        let key = chars
            .next()
            .filter(|_| chars.next().is_none())
            .and_then(key_code);
        let (code, shift) = key.unwrap_or((0, false));
        self.press(
            pid,
            code,
            if shift {
                CGEventFlags::MaskShift
            } else {
                CGEventFlags::empty()
            },
            chunk,
        );
    }

    fn at_window(&self, event: Option<&CGEvent>, point: CGPoint, window: u32, frame: CGRect) {
        // Field 51 is the window number that NSEvent reads; the public ones are for hit testing.
        for field in [
            CGEventField(51),
            CGEventField::MouseEventWindowUnderMousePointer,
            CGEventField::MouseEventWindowUnderMousePointerThatCanHandleThisEvent,
        ] {
            CGEvent::set_integer_value_field(event, field, i64::from(window));
        }
        CGEvent::set_location(event, point);
        if let (Some(event), Some(set)) = (event, private().set_window_location) {
            let inside = CGPoint {
                x: point.x - frame.origin.x,
                y: point.y - frame.origin.y,
            };
            // SAFETY: a valid event and a plain point. An event posted to a process skips the step
            // where the window server fills this in.
            unsafe { set(event, inside) };
        }
    }

    /// Clicks a point of a window. The pointer on the screen does not move.
    pub fn click(&mut self, pid: i32, point: CGPoint, window: u32, frame: CGRect, _: &Permit) {
        let source = self.source();
        for kind in [CGEventType::LeftMouseDown, CGEventType::LeftMouseUp] {
            let event =
                CGEvent::new_mouse_event(source.as_deref(), kind, point, CGMouseButton::Left);
            CGEvent::set_integer_value_field(
                event.as_deref(),
                CGEventField::MouseEventClickState,
                1,
            );
            self.at_window(event.as_deref(), point, window, frame);
            self.post(pid, event);
        }
    }

    pub fn scroll(
        &mut self,
        pid: i32,
        point: CGPoint,
        window: u32,
        frame: CGRect,
        down: i32,
        right: i32,
        _: &Permit,
    ) {
        let source = self.source();
        let event = CGEvent::new_scroll_wheel_event2(
            source.as_deref(),
            CGScrollEventUnit::Pixel,
            2,
            -down,
            -right,
            0,
        );
        self.at_window(event.as_deref(), point, window, frame);
        self.post(pid, event);
    }
}

/// Characters that belong to the one before them, as in an emoji made of several.
fn joins(c: char) -> bool {
    matches!(c, '\u{200d}' | '\u{fe00}'..='\u{fe0f}' | '\u{300}'..='\u{36f}' | '\u{1f3fb}'..='\u{1f3ff}')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::macos::chord;

    /// Every kind of event the engine makes, as it would post them.
    fn events(mark: i64) -> (Vec<CFRetained<CGEvent>>, i64) {
        let mut input = Input {
            kept: Some(Vec::new()),
            ..Input::new(mark)
        };
        let (point, frame) = (CGPoint { x: 40.0, y: 30.0 }, CGRect::default());
        let permit = Permit::for_test();
        input.chord(1, chord::parse("escape").unwrap(), &permit);
        input.chord(1, chord::parse("escape").unwrap(), &permit);
        assert_eq!(input.text(1, "a1\n", false, &permit, &mut |_| true), 3);
        input.click(1, point, 7, frame, &permit);
        input.scroll(1, point, 7, frame, 80, 0, &permit);
        (input.kept.take().unwrap(), input.posted)
    }

    #[test]
    fn a_host_that_stops_the_goal_ends_a_text_between_two_keys() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let mut input = Input {
            kept: Some(Vec::new()),
            ..Input::new(OWN_MARK)
        };
        let asked = Arc::new(AtomicUsize::new(0));
        let count = asked.clone();
        // The host stops the goal when it is asked for the fourth time: three keys are out.
        input.heed(Some(Arc::new(move || {
            count.fetch_add(1, Ordering::SeqCst) >= 3
        })));
        assert_eq!(
            input.text(1, "123456", false, &Permit::for_test(), &mut |_| true),
            3
        );
        assert_eq!(input.kept.take().unwrap().len(), 3 * 2);
        input.heed(None);
        assert_eq!(
            input.text(1, "123456", false, &Permit::for_test(), &mut |_| true),
            6
        );
    }

    #[test]
    fn every_event_carries_the_mark_of_its_host_and_a_stamp_of_its_own() {
        let mark = i64::from_be_bytes(*b"a-host!!");
        let (events, posted) = events(mark);
        assert_eq!(events.len(), 4 + 6 + 2 + 1);
        let escape =
            CGEvent::integer_value_field(Some(&events[0]), CGEventField::KeyboardEventKeycode);
        assert_eq!(
            (escape, CGEvent::r#type(Some(&events[0]))),
            (53, CGEventType::KeyDown)
        );
        let stamps: Vec<u64> = events
            .iter()
            .map(|event| CGEvent::timestamp(Some(event)))
            .collect();
        assert!(
            stamps.windows(2).all(|pair| pair[0] < pair[1]),
            "{stamps:?}"
        );
        assert_eq!(stamps.last().copied(), Some(posted.unsigned_abs()));
        for event in &events {
            assert_eq!(
                CGEvent::integer_value_field(Some(event), CGEventField::EventSourceUserData),
                mark
            );
        }
    }
}
