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

use crossterm::event as ct;
use termina::event as tm;

/// Keep NSH's ordinary input contract while protocol replies stay with the reader.
/// Exhaustive matches make a new ordinary Termina event a compile-time decision.
pub(super) fn event(event: termina::Event) -> Option<ct::Event> {
    Some(match event {
        termina::Event::Key(key) => ct::Event::Key(ct::KeyEvent {
            code: key_code(key.code),
            modifiers: modifiers(key.modifiers),
            kind: match key.kind {
                tm::KeyEventKind::Press => ct::KeyEventKind::Press,
                tm::KeyEventKind::Release => ct::KeyEventKind::Release,
                tm::KeyEventKind::Repeat => ct::KeyEventKind::Repeat,
            },
            state: key_state(key.state, key.modifiers),
        }),
        termina::Event::Mouse(mouse) => ct::Event::Mouse(ct::MouseEvent {
            kind: match mouse.kind {
                tm::MouseEventKind::Down(button) => ct::MouseEventKind::Down(mouse_button(button)),
                tm::MouseEventKind::Up(button) => ct::MouseEventKind::Up(mouse_button(button)),
                tm::MouseEventKind::Drag(button) => ct::MouseEventKind::Drag(mouse_button(button)),
                tm::MouseEventKind::Moved => ct::MouseEventKind::Moved,
                tm::MouseEventKind::ScrollDown => ct::MouseEventKind::ScrollDown,
                tm::MouseEventKind::ScrollUp => ct::MouseEventKind::ScrollUp,
                tm::MouseEventKind::ScrollLeft => ct::MouseEventKind::ScrollLeft,
                tm::MouseEventKind::ScrollRight => ct::MouseEventKind::ScrollRight,
            },
            column: mouse.column,
            row: mouse.row,
            modifiers: modifiers(mouse.modifiers),
        }),
        termina::Event::SgrMouse(mouse) => {
            // Character input uses one-based SGR 1006 cells. Pixel input
            // keeps its signed wire coordinates outside this adapter.
            let column = u16::try_from(mouse.x).ok()?.saturating_sub(1);
            let row = u16::try_from(mouse.y).ok()?.saturating_sub(1);
            return self::event(termina::Event::Mouse(tm::MouseEvent {
                kind: mouse.kind,
                column,
                row,
                modifiers: mouse.modifiers,
            }));
        }
        termina::Event::WindowResized(size) => ct::Event::Resize(size.cols, size.rows),
        termina::Event::FocusIn => ct::Event::FocusGained,
        termina::Event::FocusOut => ct::Event::FocusLost,
        termina::Event::Paste(text) => ct::Event::Paste(text),
        termina::Event::Csi(_)
        | termina::Event::Osc(_)
        | termina::Event::Dcs(_)
        | termina::Event::Iterm2Capabilities(_)
        | termina::Event::KittyGraphicsResponse(_)
        | termina::Event::MouseLeave => return None,
    })
}

fn modifiers(modifiers: tm::Modifiers) -> ct::KeyModifiers {
    let mut result = ct::KeyModifiers::NONE;
    for (source, target) in [
        (tm::Modifiers::SHIFT, ct::KeyModifiers::SHIFT),
        (tm::Modifiers::ALT, ct::KeyModifiers::ALT),
        (tm::Modifiers::CONTROL, ct::KeyModifiers::CONTROL),
        (tm::Modifiers::SUPER, ct::KeyModifiers::SUPER),
        (tm::Modifiers::HYPER, ct::KeyModifiers::HYPER),
        (tm::Modifiers::META, ct::KeyModifiers::META),
    ] {
        if modifiers.contains(source) {
            result |= target;
        }
    }
    result
}

fn key_state(state: tm::KeyEventState, modifiers: tm::Modifiers) -> ct::KeyEventState {
    let mut result = ct::KeyEventState::NONE;
    if state.contains(tm::KeyEventState::KEYPAD) {
        result |= ct::KeyEventState::KEYPAD;
    }
    // Termina can carry locks in either field; Crossterm represents them only as key state.
    if state.contains(tm::KeyEventState::CAPS_LOCK) || modifiers.contains(tm::Modifiers::CAPS_LOCK)
    {
        result |= ct::KeyEventState::CAPS_LOCK;
    }
    if state.contains(tm::KeyEventState::NUM_LOCK) || modifiers.contains(tm::Modifiers::NUM_LOCK) {
        result |= ct::KeyEventState::NUM_LOCK;
    }
    result
}

fn mouse_button(button: tm::MouseButton) -> ct::MouseButton {
    match button {
        tm::MouseButton::Left => ct::MouseButton::Left,
        tm::MouseButton::Right => ct::MouseButton::Right,
        tm::MouseButton::Middle => ct::MouseButton::Middle,
    }
}

fn key_code(code: tm::KeyCode) -> ct::KeyCode {
    match code {
        tm::KeyCode::Char(character) => ct::KeyCode::Char(character),
        tm::KeyCode::Enter => ct::KeyCode::Enter,
        tm::KeyCode::Backspace => ct::KeyCode::Backspace,
        tm::KeyCode::Tab => ct::KeyCode::Tab,
        tm::KeyCode::Escape => ct::KeyCode::Esc,
        tm::KeyCode::Left => ct::KeyCode::Left,
        tm::KeyCode::Right => ct::KeyCode::Right,
        tm::KeyCode::Up => ct::KeyCode::Up,
        tm::KeyCode::Down => ct::KeyCode::Down,
        tm::KeyCode::Home => ct::KeyCode::Home,
        tm::KeyCode::End => ct::KeyCode::End,
        tm::KeyCode::BackTab => ct::KeyCode::BackTab,
        tm::KeyCode::PageUp => ct::KeyCode::PageUp,
        tm::KeyCode::PageDown => ct::KeyCode::PageDown,
        tm::KeyCode::Insert => ct::KeyCode::Insert,
        tm::KeyCode::Delete => ct::KeyCode::Delete,
        tm::KeyCode::KeypadBegin => ct::KeyCode::KeypadBegin,
        tm::KeyCode::CapsLock => ct::KeyCode::CapsLock,
        tm::KeyCode::ScrollLock => ct::KeyCode::ScrollLock,
        tm::KeyCode::NumLock => ct::KeyCode::NumLock,
        tm::KeyCode::PrintScreen => ct::KeyCode::PrintScreen,
        tm::KeyCode::Pause => ct::KeyCode::Pause,
        tm::KeyCode::Menu => ct::KeyCode::Menu,
        tm::KeyCode::Null => ct::KeyCode::Null,
        tm::KeyCode::Function(number) => ct::KeyCode::F(number),
        tm::KeyCode::Modifier(modifier) => ct::KeyCode::Modifier(match modifier {
            tm::ModifierKeyCode::LeftShift => ct::ModifierKeyCode::LeftShift,
            tm::ModifierKeyCode::LeftControl => ct::ModifierKeyCode::LeftControl,
            tm::ModifierKeyCode::LeftAlt => ct::ModifierKeyCode::LeftAlt,
            tm::ModifierKeyCode::LeftSuper => ct::ModifierKeyCode::LeftSuper,
            tm::ModifierKeyCode::LeftHyper => ct::ModifierKeyCode::LeftHyper,
            tm::ModifierKeyCode::LeftMeta => ct::ModifierKeyCode::LeftMeta,
            tm::ModifierKeyCode::RightShift => ct::ModifierKeyCode::RightShift,
            tm::ModifierKeyCode::RightControl => ct::ModifierKeyCode::RightControl,
            tm::ModifierKeyCode::RightAlt => ct::ModifierKeyCode::RightAlt,
            tm::ModifierKeyCode::RightSuper => ct::ModifierKeyCode::RightSuper,
            tm::ModifierKeyCode::RightHyper => ct::ModifierKeyCode::RightHyper,
            tm::ModifierKeyCode::RightMeta => ct::ModifierKeyCode::RightMeta,
            tm::ModifierKeyCode::IsoLevel3Shift => ct::ModifierKeyCode::IsoLevel3Shift,
            tm::ModifierKeyCode::IsoLevel5Shift => ct::ModifierKeyCode::IsoLevel5Shift,
        }),
        tm::KeyCode::Media(media) => ct::KeyCode::Media(match media {
            tm::MediaKeyCode::Play => ct::MediaKeyCode::Play,
            tm::MediaKeyCode::Pause => ct::MediaKeyCode::Pause,
            tm::MediaKeyCode::PlayPause => ct::MediaKeyCode::PlayPause,
            tm::MediaKeyCode::Reverse => ct::MediaKeyCode::Reverse,
            tm::MediaKeyCode::Stop => ct::MediaKeyCode::Stop,
            tm::MediaKeyCode::FastForward => ct::MediaKeyCode::FastForward,
            tm::MediaKeyCode::Rewind => ct::MediaKeyCode::Rewind,
            tm::MediaKeyCode::TrackNext => ct::MediaKeyCode::TrackNext,
            tm::MediaKeyCode::TrackPrevious => ct::MediaKeyCode::TrackPrevious,
            tm::MediaKeyCode::Record => ct::MediaKeyCode::Record,
            tm::MediaKeyCode::LowerVolume => ct::MediaKeyCode::LowerVolume,
            tm::MediaKeyCode::RaiseVolume => ct::MediaKeyCode::RaiseVolume,
            tm::MediaKeyCode::MuteVolume => ct::MediaKeyCode::MuteVolume,
        }),
    }
}
