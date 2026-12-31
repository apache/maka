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
#[cfg(any(windows, test))]
use cua_driver_core::windows_interruption::{InterruptionSink, PhysicalInput};
#[cfg(target_os = "macos")]
use objc2_core_graphics::{
    CGEventField as Field, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement,
    CGEventType as Event, CGPreflightListenEventAccess,
};
#[cfg(target_os = "macos")]
use platform_macos::input::native_focus::tap::{Disposition, Tap};
#[cfg(windows)]
use platform_windows::interruption::WindowsInterruptionMonitor;
use std::sync::Arc;
#[cfg(any(windows, test))]
use std::{
    sync::{Weak, mpsc},
    thread,
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

// CUA's HeldState::post stamps both HID and PID events with this private tag.
#[cfg(target_os = "macos")]
pub const CUA_TAG: i64 = i64::from_be_bytes(*b"maka-cua");
#[cfg(target_os = "macos")]
const PERMISSION: &str = "macOS physical stop requires Input Monitoring or Accessibility permission in System Settings > Privacy & Security";

enum Listener {
    Foreground(InterruptState),
    Escapes(Arc<Notify>),
}

impl Listener {
    fn record(&self, reason: PhysicalStop) {
        match self {
            Self::Foreground(state) => state.record(reason),
            Self::Escapes(wake) if reason == PhysicalStop::Escape => wake.notify_one(),
            Self::Escapes(_) => {}
        }
    }
}

pub struct PhysicalStopMonitor {
    tap: Option<Tap>,
    state: Arc<Listener>,
}

impl PhysicalStopMonitor {
    pub fn start(cancel: CancellationToken) -> Result<Self> {
        Self::listen(Listener::Foreground(InterruptState::new(cancel)))
    }

    pub fn escapes(wake: Arc<Notify>) -> Result<Self> {
        Self::listen(Listener::Escapes(wake))
    }

    fn listen(listener: Listener) -> Result<Self> {
        let state = Arc::new(listener);
        #[cfg(target_os = "macos")]
        let tap = listen(state.clone())?;
        #[cfg(windows)]
        let tap = match state.as_ref() {
            Listener::Foreground(_) => Tap::Foreground(
                WindowsInterruptionMonitor::start(state.clone()).map_err(anyhow::Error::msg)?,
            ),
            Listener::Escapes(wake) => Tap::Escapes(WindowsEscapes::start(wake.clone(), |sink| {
                WindowsInterruptionMonitor::start(sink).map(|monitor| move || monitor.close())
            })?),
        };
        Ok(Self {
            tap: Some(tap),
            state,
        })
    }

    pub fn reason(&self) -> Option<PhysicalStop> {
        match self.state.as_ref() {
            Listener::Foreground(state) => state.get(),
            Listener::Escapes(_) => None,
        }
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
            match tap {
                Tap::Foreground(monitor) => monitor.close().map_err(anyhow::Error::msg)?,
                Tap::Escapes(monitor) => monitor.close()?,
            }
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
enum Tap {
    Foreground(WindowsInterruptionMonitor),
    Escapes(WindowsEscapes),
}

#[cfg(any(windows, test))]
struct EscapeSink(Weak<mpsc::Sender<()>>);

#[cfg(any(windows, test))]
impl InterruptionSink for EscapeSink {
    fn notify(&self, input: PhysicalInput) -> Result<(), String> {
        if input == PhysicalInput::Escape
            && let Some(tx) = self.0.upgrade()
        {
            tx.send(())
                .map_err(|_| "Escape monitor stopped".to_owned())?;
        }
        Ok(())
    }
}

#[cfg(any(windows, test))]
struct WindowsEscapes {
    active: Arc<mpsc::Sender<()>>,
    worker: thread::JoinHandle<Result<(), String>>,
}

#[cfg(any(windows, test))]
impl WindowsEscapes {
    fn start<C>(
        wake: Arc<Notify>,
        install: impl Fn(Arc<dyn InterruptionSink>) -> Result<C, String> + Send + 'static,
    ) -> Result<Self>
    where
        C: FnOnce() -> Result<(), String> + Send + 'static,
    {
        let (tx, rx) = mpsc::channel();
        let active = Arc::new(tx);
        let sink = Arc::new(EscapeSink(Arc::downgrade(&active)));
        let mut close = install(sink.clone()).map_err(anyhow::Error::msg)?;
        // CUA stops after one Escape. Its callback cannot join its own hook thread.
        let worker = thread::Builder::new()
            .name("maka-call-escape".into())
            .spawn(move || {
                while rx.recv().is_ok() {
                    wake.notify_one();
                    close()?;
                    if sink.0.strong_count() == 0 {
                        return Ok(());
                    }
                    close = install(sink.clone())?;
                }
                close()
            })?;
        Ok(Self { active, worker })
    }

    fn close(self) -> Result<()> {
        drop(self.active);
        self.worker
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            .map_err(anyhow::Error::msg)
    }
}

#[cfg(windows)]
impl InterruptionSink for Listener {
    fn notify(&self, input: PhysicalInput) -> Result<(), String> {
        self.record(match input {
            PhysicalInput::Escape => PhysicalStop::Escape,
            PhysicalInput::Activity => PhysicalStop::Activity,
        });
        Ok(())
    }
}

#[cfg(target_os = "macos")]
fn listen(listener: Arc<Listener>) -> Result<Tap> {
    anyhow::ensure!(CGPreflightListenEventAccess(), PERMISSION);
    let mask = if matches!(&*listener, Listener::Escapes(_)) {
        1u64 << Event::KeyDown.0
    } else {
        [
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
        .fold(0, |mask, kind| mask | (1u64 << kind.0))
    };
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn call_ignores_activity_and_accepts_repeated_escape_without_playback() {
        let wake = Arc::new(Notify::new());
        let listener = Listener::Escapes(wake.clone());
        for _ in 0..2 {
            listener.record(PhysicalStop::Activity);
            let mut next = Box::pin(wake.notified());
            assert!(futures_util::poll!(&mut next).is_pending());
            listener.record(PhysicalStop::Escape);
            assert!(futures_util::poll!(next).is_ready());
        }
    }

    #[tokio::test]
    async fn windows_rearms_one_shot_hooks_without_waiting_for_audio() {
        let wake = Arc::new(Notify::new());
        let (installed, hooks) = mpsc::channel();
        let (closed, joins) = mpsc::channel();
        let monitor = WindowsEscapes::start(wake.clone(), move |sink| {
            installed.send(sink).unwrap();
            let closed = closed.clone();
            Ok(move || {
                closed.send(()).unwrap();
                Ok(())
            })
        })
        .unwrap();
        let limit = std::time::Duration::from_secs(2);
        for _ in 0..2 {
            let hook = hooks.recv_timeout(limit).unwrap();
            hook.notify(PhysicalInput::Activity).unwrap();
            assert!(futures_util::poll!(Box::pin(wake.notified())).is_pending());
            hook.notify(PhysicalInput::Escape).unwrap();
            drop(hook);
            tokio::time::timeout(limit, wake.notified()).await.unwrap();
            joins.recv_timeout(limit).unwrap();
        }
        let _armed = hooks.recv_timeout(limit).unwrap();
        monitor.close().unwrap();
        joins.recv_timeout(limit).unwrap();
        assert!(matches!(
            hooks.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
    }

    #[cfg(target_os = "macos")]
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
