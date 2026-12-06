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

use super::probe::{Capabilities, MouseCoordinates, PixelOrigin};
#[cfg(any(test, target_os = "macos", target_os = "windows"))]
use nsh_terminal::PlatformInput;
use nsh_terminal::{point, px};
#[cfg(any(test, target_os = "macos", target_os = "windows"))]
use std::time::{Duration, Instant};
use termina::Event;

#[cfg(any(test, target_os = "macos", target_os = "windows"))]
use termina::event::{KeyCode, KeyEventKind, Modifiers, MouseButton, MouseEventKind};

#[cfg(any(test, target_os = "macos", target_os = "windows"))]
#[derive(Default)]
pub(super) struct Mapping {
    last_click: Option<(
        MouseButton,
        nsh_terminal::Point<nsh_terminal::Pixels>,
        Instant,
        usize,
    )>,
    clicks: usize,
}

#[cfg(any(test, target_os = "macos", target_os = "windows"))]
impl Mapping {
    pub fn input(&mut self, event: &Event, caps: Capabilities) -> Option<PlatformInput> {
        match event {
            Event::Key(event) => {
                let mut modifiers = modifiers(event.modifiers);
                let (key, key_char) = match event.code {
                    KeyCode::Char(character) => (
                        if character == ' ' {
                            "space".into()
                        } else {
                            character.to_lowercase().collect()
                        },
                        (!modifiers.control && !modifiers.alt && !modifiers.platform)
                            .then(|| character.to_string()),
                    ),
                    KeyCode::BackTab => {
                        modifiers.shift = true;
                        ("tab".into(), None)
                    }
                    KeyCode::Function(n) => (format!("f{n}"), None),
                    KeyCode::Enter => ("enter".into(), None),
                    KeyCode::Backspace => ("backspace".into(), None),
                    KeyCode::Tab => ("tab".into(), None),
                    KeyCode::Escape => ("escape".into(), None),
                    KeyCode::Left => ("left".into(), None),
                    KeyCode::Right => ("right".into(), None),
                    KeyCode::Up => ("up".into(), None),
                    KeyCode::Down => ("down".into(), None),
                    KeyCode::Home => ("home".into(), None),
                    KeyCode::End => ("end".into(), None),
                    KeyCode::PageUp => ("pageup".into(), None),
                    KeyCode::PageDown => ("pagedown".into(), None),
                    KeyCode::Insert => ("insert".into(), None),
                    KeyCode::Delete => ("delete".into(), None),
                    KeyCode::KeypadBegin => ("clear".into(), None),
                    KeyCode::CapsLock
                    | KeyCode::ScrollLock
                    | KeyCode::NumLock
                    | KeyCode::PrintScreen
                    | KeyCode::Pause
                    | KeyCode::Menu
                    | KeyCode::Null
                    | KeyCode::Modifier(_)
                    | KeyCode::Media(_) => return None,
                };
                let keystroke = {
                    let mut value = nsh_terminal::Keystroke::default();
                    value.modifiers = modifiers;
                    value.key = key;
                    value.key_char = key_char;
                    value
                };
                Some(match event.kind {
                    KeyEventKind::Release => PlatformInput::KeyUp({
                        let mut value = nsh_terminal::KeyUpEvent::default();
                        value.keystroke = keystroke;
                        value
                    }),
                    KeyEventKind::Press | KeyEventKind::Repeat => PlatformInput::KeyDown({
                        let mut value = nsh_terminal::KeyDownEvent::default();
                        value.keystroke = keystroke;
                        value.is_held = event.kind == KeyEventKind::Repeat;
                        value.prefer_character_input = false;
                        value
                    }),
                })
            }
            Event::SgrMouse(mouse) => {
                let position = mouse_position(event, caps)?;
                Some(self.mouse(mouse.kind, mouse.modifiers, position))
            }
            Event::Mouse(mouse) => {
                let position = mouse_position(event, caps)?;
                Some(self.mouse(mouse.kind, mouse.modifiers, position))
            }
            Event::MouseLeave => None,
            Event::WindowResized(_)
            | Event::FocusIn
            | Event::FocusOut
            | Event::Paste(_)
            | Event::Csi(_)
            | Event::Osc(_)
            | Event::Dcs(_)
            | Event::Iterm2Capabilities(_)
            | Event::KittyGraphicsResponse(_) => None,
        }
    }

    fn mouse(
        &mut self,
        kind: MouseEventKind,
        mods: Modifiers,
        position: nsh_terminal::Point<nsh_terminal::Pixels>,
    ) -> PlatformInput {
        let modifiers = modifiers(mods);
        match kind {
            MouseEventKind::Down(button) => {
                let now = Instant::now();
                self.clicks = self
                    .last_click
                    .filter(|(last, at, time, _)| {
                        *last == button
                            && now.duration_since(*time) < Duration::from_millis(400)
                            && f32::from((at.x - position.x).abs()) <= 4.0
                            && f32::from((at.y - position.y).abs()) <= 4.0
                    })
                    .map_or(1, |(_, _, _, clicks)| clicks % 3 + 1);
                self.last_click = Some((button, position, now, self.clicks));
                PlatformInput::MouseDown({
                    let mut value = nsh_terminal::MouseDownEvent::default();
                    value.button = mouse_button(button);
                    value.position = position;
                    value.modifiers = modifiers;
                    value.click_count = self.clicks;
                    value.first_mouse = false;
                    value
                })
            }
            MouseEventKind::Up(button) => PlatformInput::MouseUp({
                let mut value = nsh_terminal::MouseUpEvent::default();
                value.button = mouse_button(button);
                value.position = position;
                value.modifiers = modifiers;
                value.click_count = self.clicks.max(1);
                value
            }),
            MouseEventKind::Drag(button) => PlatformInput::MouseMove({
                let mut value = nsh_terminal::MouseMoveEvent::default();
                value.position = position;
                value.pressed_button = Some(mouse_button(button));
                value.modifiers = modifiers;
                value
            }),
            MouseEventKind::Moved => PlatformInput::MouseMove({
                let mut value = nsh_terminal::MouseMoveEvent::default();
                value.position = position;
                value.pressed_button = None;
                value.modifiers = modifiers;
                value
            }),
            MouseEventKind::ScrollUp
            | MouseEventKind::ScrollDown
            | MouseEventKind::ScrollLeft
            | MouseEventKind::ScrollRight => {
                let (x, y) = match kind {
                    MouseEventKind::ScrollUp => (0.0, 3.0),
                    MouseEventKind::ScrollDown => (0.0, -3.0),
                    MouseEventKind::ScrollLeft => (3.0, 0.0),
                    MouseEventKind::ScrollRight => (-3.0, 0.0),
                    _ => unreachable!(),
                };
                PlatformInput::ScrollWheel({
                    let mut value = nsh_terminal::ScrollWheelEvent::default();
                    value.position = position;
                    value.modifiers = modifiers;
                    value.delta = nsh_terminal::ScrollDelta::Lines(point(x, y));
                    value.touch_phase = nsh_terminal::TouchPhase::Moved;
                    value
                })
            }
        }
    }
}

/// Shared by input admission and native dispatch, using actual terminal units.
pub(super) fn mouse_position(
    event: &Event,
    caps: Capabilities,
) -> Option<nsh_terminal::Point<nsh_terminal::Pixels>> {
    let position = match event {
        Event::SgrMouse(mouse) => {
            let position = match caps.mouse {
                MouseCoordinates::Pixels(origin) => {
                    let offset = match origin {
                        PixelOrigin::Zero => 0.0,
                        PixelOrigin::One => 1.0,
                    };
                    // Preserve negative release/drag coordinates outside the
                    // canvas. Wire zero is outside a one-based pixel grid.
                    point(px(mouse.x as f32 - offset), px(mouse.y as f32 - offset))
                }
                MouseCoordinates::Cells => {
                    let x = u16::try_from(mouse.x).ok()?.checked_sub(1)?;
                    let y = u16::try_from(mouse.y).ok()?.checked_sub(1)?;
                    cell_centre(x, y, caps)?
                }
            };
            Some(position)
        }
        Event::Mouse(mouse) => cell_centre(mouse.column, mouse.row, caps),
        _ => None,
    }?;
    Some(position / caps.scale_factor())
}

fn cell_centre(
    x: u16,
    y: u16,
    caps: Capabilities,
) -> Option<nsh_terminal::Point<nsh_terminal::Pixels>> {
    if caps.size.cols == 0 || caps.size.rows == 0 {
        return None;
    }
    Some(point(
        px((f32::from(x) + 0.5) * f32::from(caps.size.pixel_width?) / f32::from(caps.size.cols)),
        px((f32::from(y) + 0.5) * f32::from(caps.size.pixel_height?) / f32::from(caps.size.rows)),
    ))
}

#[cfg(any(test, target_os = "macos", target_os = "windows"))]
fn mouse_button(button: MouseButton) -> nsh_terminal::MouseButton {
    match button {
        MouseButton::Left => nsh_terminal::MouseButton::Left,
        MouseButton::Right => nsh_terminal::MouseButton::Right,
        MouseButton::Middle => nsh_terminal::MouseButton::Middle,
    }
}

#[cfg(any(test, target_os = "macos", target_os = "windows"))]
fn modifiers(modifiers: Modifiers) -> nsh_terminal::Modifiers {
    let mut value = nsh_terminal::Modifiers::default();
    value.control = modifiers.contains(Modifiers::CONTROL);
    value.alt = modifiers.contains(Modifiers::ALT);
    value.shift = modifiers.contains(Modifiers::SHIFT);
    value.platform = modifiers.intersects(Modifiers::SUPER | Modifiers::META);
    value
}
