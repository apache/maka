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

use super::{InterruptState, PhysicalStop};
use anyhow::Result;
#[cfg(target_os = "macos")]
use objc2_core_graphics::{
    CGEventField as Field, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement,
    CGEventType as Event, CGPreflightListenEventAccess,
};
#[cfg(target_os = "macos")]
use platform_macos::input::native_focus::tap::{Disposition, Tap};
#[cfg(windows)]
use platform_windows::interruption::{
    InterruptionSink, PhysicalInput, WindowsInterruptionMonitor as Tap,
};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

// CUA's HeldState::post stamps both HID and PID events with this private tag.
#[cfg(target_os = "macos")]
const CUA_TAG: i64 = i64::from_be_bytes(*b"maka-cua");
#[cfg(target_os = "macos")]
const PERMISSION: &str = "macOS physical stop requires Input Monitoring or Accessibility permission in System Settings > Privacy & Security";

pub struct PhysicalStopMonitor {
    tap: Option<Tap>,
    state: Arc<InterruptState>,
}

impl PhysicalStopMonitor {
    pub fn start(cancel: CancellationToken) -> Result<Self> {
        let state = Arc::new(InterruptState::new(cancel));
        #[cfg(target_os = "macos")]
        let tap = listen(state.clone())?;
        #[cfg(windows)]
        let tap = Tap::start(state.clone()).map_err(anyhow::Error::msg)?;
        Ok(Self {
            tap: Some(tap),
            state,
        })
    }

    pub fn reason(&self) -> Option<PhysicalStop> {
        self.state.get()
    }

    pub fn close(mut self) -> Result<Option<PhysicalStop>> {
        self.stop()?;
        Ok(self.reason())
    }

    fn stop(&mut self) -> Result<()> {
        if let Some(tap) = self.tap.take() {
            #[cfg(target_os = "macos")]
            {
                let mut tap = tap;
                tap.stop_and_join()?;
            }
            #[cfg(windows)]
            tap.close().map_err(anyhow::Error::msg)?;
        }
        Ok(())
    }
}

impl Drop for PhysicalStopMonitor {
    fn drop(&mut self) {
        if let Err(error) = self.stop() {
            tracing::error!("Physical stop cleanup failed: {error}");
        }
    }
}

#[cfg(windows)]
impl InterruptionSink for InterruptState {
    fn notify(&self, input: PhysicalInput) -> Result<(), String> {
        self.record(match input {
            PhysicalInput::Escape => PhysicalStop::Escape,
            PhysicalInput::Activity => PhysicalStop::Activity,
        });
        Ok(())
    }
}

#[cfg(target_os = "macos")]
fn listen(listener: Arc<InterruptState>) -> Result<Tap> {
    anyhow::ensure!(CGPreflightListenEventAccess(), PERMISSION);
    let mask = [
        Event::KeyDown,
        Event::FlagsChanged,
        Event::LeftMouseDown,
        Event::RightMouseDown,
        Event::OtherMouseDown,
        Event::MouseMoved,
        Event::LeftMouseDragged,
        Event::RightMouseDragged,
        Event::OtherMouseDragged,
        Event::ScrollWheel,
    ]
    .into_iter()
    .fold(0, |mask, kind| mask | (1u64 << kind.0));
    let mut motion = [0, 0];
    Tap::global(
        CGEventTapLocation::SessionEventTap.0,
        CGEventTapPlacement::HeadInsertEventTap.0,
        CGEventTapOptions::ListenOnly.0,
        mask,
        move |event| {
            if let Some(reason) = classify(&mut motion, Event(event.event_type()), |field| {
                event.integer_value_field(field.0)
            }) {
                listener.record(reason);
            }
            Disposition::Keep
        },
    )
    .map_err(|e| anyhow::anyhow!("CGEventTap: {e}. {PERMISSION}"))
}

#[cfg(target_os = "macos")]
fn classify(
    motion: &mut [i64; 2],
    kind: Event,
    field: impl Fn(Field) -> i64,
) -> Option<PhysicalStop> {
    if field(Field::EventSourceUserData) == CUA_TAG || field(Field::EventSourceUnixProcessID) != 0 {
        return None;
    }
    if kind == Event::KeyDown && field(Field::KeyboardEventKeycode) == 53 {
        return Some(PhysicalStop::Escape);
    }
    if kind == Event::MouseMoved {
        motion[0] += field(Field::MouseEventDeltaX);
        motion[1] += field(Field::MouseEventDeltaY);
        if motion[0].abs() <= 2 && motion[1].abs() <= 2 {
            return None;
        }
    }
    Some(PhysicalStop::Activity)
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn injected_input_and_jitter_do_not_stop_a_foreground_operation() {
        let mut motion = [0, 0];
        let mut input = |kind, tag, pid, dx| {
            classify(&mut motion, kind, |field| match field {
                Field::EventSourceUserData => tag,
                Field::EventSourceUnixProcessID => pid,
                Field::KeyboardEventKeycode => 53,
                Field::MouseEventDeltaX => dx,
                _ => 0,
            })
        };
        for kind in [
            Event::MouseMoved,
            Event::LeftMouseDown,
            Event::KeyDown,
            Event::ScrollWheel,
        ] {
            assert_eq!(input(kind, i64::from_be_bytes(*b"maka-cua"), 0, 80), None);
            assert_eq!(input(kind, 0, 999, 80), None);
        }
        for dx in [1, -1, 2] {
            assert_eq!(input(Event::MouseMoved, 0, 0, dx), None);
        }
        assert_eq!(
            input(Event::MouseMoved, 0, 0, 1),
            Some(PhysicalStop::Activity)
        );
        for kind in [
            Event::LeftMouseDown,
            Event::ScrollWheel,
            Event::FlagsChanged,
        ] {
            assert_eq!(input(kind, 0, 0, 0), Some(PhysicalStop::Activity));
        }
        assert_eq!(input(Event::KeyDown, 0, 0, 0), Some(PhysicalStop::Escape));
    }
}
