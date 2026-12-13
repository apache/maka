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

use super::probe::{Capabilities, Protocol, SixelGeometry};
use nsh_terminal::{CandidateFrame, FrameToken};
use std::{collections::VecDeque, time::Instant};
use termina::{
    Event, WindowSize,
    event::{KeyCode, KeyEventKind, Modifiers, MouseEventKind},
};

pub(super) struct Input {
    pub event: Event,
    pub geometry: u64,
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    pub queued_at: Option<Instant>,
}

#[derive(Clone)]
pub(in crate::terminal) struct Offer {
    pub token: FrameToken,
    pub geometry: u64,
}

#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
pub(super) struct Candidate {
    pub frame: CandidateFrame,
    pub geometry: u64,
}

#[cfg_attr(
    not(any(test, target_os = "macos", target_os = "windows")),
    allow(dead_code)
)]
pub(super) enum WireFrame {
    Kitty(nsh_terminal::kitty::KittyFrame),
    Inline(nsh_terminal::inline::InlineFrame),
}

impl WireFrame {
    pub fn token(&self) -> FrameToken {
        match self {
            Self::Kitty(frame) => frame.token(),
            Self::Inline(frame) => frame.token(),
        }
    }
}

pub(super) struct Encoded {
    pub frame: WireFrame,
    pub geometry: u64,
}

#[cfg(any(test, target_os = "macos", target_os = "windows"))]
#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
pub(super) enum Completion {
    Finished,
    Superseded {
        token: FrameToken,
        replacement: FrameToken,
    },
}

/// Native snapshot transfer and codec work keep their slots until completion.
/// Complete snapshots can supersede another completed snapshot before writing.
struct FrameJob {
    geometry: u64,
    work: FrameWork,
}

#[cfg_attr(
    not(any(test, target_os = "macos", target_os = "windows")),
    allow(dead_code)
)]
enum FrameWork {
    Reserved,
    Rendered(Candidate),
    Encoding(FrameToken),
    Ready(Encoded),
}

impl FrameWork {
    fn token(&self) -> Option<FrameToken> {
        match self {
            Self::Reserved => None,
            Self::Rendered(candidate) => Some(candidate.frame.token()),
            Self::Encoding(token) => Some(token.clone()),
            Self::Ready(encoded) => Some(encoded.frame.token()),
        }
    }
}

/// Send-only physical input and output state; native contacts stay on the UI owner.
pub(crate) struct Inbox {
    pub capabilities: Capabilities,
    events: VecDeque<Input>,
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    tracing: bool,
    /// Last current-viewport writer receipt; also rejects late older snapshots.
    pub published: Option<FrameToken>,
    frames: VecDeque<FrameJob>,
    #[cfg(any(test, target_os = "macos", target_os = "windows"))]
    frame_capacity: usize,
    /// Last full-viewport Kitty image slot acknowledged by the terminal.
    pub last_fully_written_image: Option<u32>,
    /// Active Kitty overlay tile bitmask for the current viewport geometry.
    pub active_kitty_tiles: nsh_terminal::kitty::TileMask,
    /// The terminal geometry of the last whole image transaction's flush.
    pub last_fully_written_geometry: Option<u64>,
    /// Sequence of the last flushed frame for the current viewport geometry.
    pub last_fully_written_sequence: Option<u64>,
    #[cfg(any(test, target_os = "macos", target_os = "windows"))]
    damage_history: VecDeque<(u64, nsh_terminal::FrameDamage)>,
    /// Sole writer transaction, retained until the native owner consumes its receipt.
    pub(super) in_flight: Option<Offer>,
    pub(super) ready: Option<Offer>,
    pub geometry: u64,
    pub resize: Option<WindowSize>,
    pub cancel_pointer: bool,
    pub wake: Option<std::thread::Thread>,
    pub effects: Option<Vec<u8>>,
    pub(in crate::terminal) text_input: super::text_input::Wire,
    pub(super) cursor: super::cursor::Cursor,
    pub restore_sixel_mode: bool,
    pub(super) kitty: super::kitty::Transfer,
}

impl Inbox {
    pub fn new(capabilities: Capabilities, _tracing: bool) -> Self {
        Self {
            kitty: super::kitty::Transfer::default(),
            capabilities,
            events: VecDeque::new(),
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            tracing: _tracing,
            published: None,
            frames: VecDeque::new(),
            // A five-process whole-frame codec scout exceeded 120 encodes/s.
            // Keep that finite candidate width; GUI/writer throughput is separate.
            // Smaller hosts use the same hardware width as the native executor.
            // Capacity gates native captures; it never rejects input or application data.
            #[cfg(any(test, target_os = "macos", target_os = "windows"))]
            frame_capacity: std::thread::available_parallelism()
                .map(usize::from)
                .unwrap_or(1)
                .saturating_sub(1)
                .clamp(1, 5),
            last_fully_written_image: None,
            active_kitty_tiles: nsh_terminal::kitty::TileMask::EMPTY,
            last_fully_written_geometry: None,
            last_fully_written_sequence: None,
            #[cfg(any(test, target_os = "macos", target_os = "windows"))]
            damage_history: VecDeque::new(),
            in_flight: None,
            ready: None,
            geometry: 1,
            resize: None,
            cancel_pointer: false,
            wake: None,
            effects: None,
            text_input: super::text_input::Wire::default(),
            cursor: super::cursor::Cursor::default(),
            restore_sixel_mode: false,
        }
    }

    /// Admission is checked before drawing, so the native dirty bit coalesces
    /// changes while these finite readback/codec/result slots are occupied.
    #[cfg(any(test, target_os = "macos", target_os = "windows"))]
    pub(super) fn can_submit(&self) -> bool {
        let protocol = self.capabilities.protocol;
        let capacity = match protocol {
            Some(Protocol::Sixel) => self.frame_capacity,
            // One codec owner and one native capture lookahead/completed-result position.
            Some(Protocol::Kitty) => 2,
            _ => 1,
        };
        if self.resize.is_some()
            || self.capabilities.viewport().is_none()
            || self.frames.len() >= capacity
            || (protocol == Some(Protocol::Iterm2) && self.in_flight.is_some())
            || self
                .frames
                .iter()
                .any(|job| matches!(job.work, FrameWork::Reserved))
            || (protocol == Some(Protocol::Kitty)
                && self
                    .frames
                    .iter()
                    .any(|job| matches!(job.work, FrameWork::Rendered(_))))
        {
            return false;
        }
        // The first complete flush establishes opaque replacement eligibility
        // for this geometry. Do not encode a speculative initial parallel burst.
        self.last_fully_written_geometry == Some(self.geometry)
            || (self.in_flight.is_none()
                && !self.frames.iter().any(|job| job.geometry == self.geometry))
    }

    #[cfg(any(test, target_os = "macos", target_os = "windows"))]
    pub(super) fn reserve_frame(&mut self) -> bool {
        if !self.can_submit() {
            return false;
        }
        self.frames.push_back(FrameJob {
            geometry: self.geometry,
            work: FrameWork::Reserved,
        });
        true
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    pub(super) fn prepared(&mut self, frame: nsh_terminal::PreparedFrame, geometry: u64) -> bool {
        let Some(job) = self
            .frames
            .iter_mut()
            .find(|job| job.geometry == geometry && matches!(job.work, FrameWork::Reserved))
        else {
            return false;
        };
        let candidate = frame.into_candidate();
        if geometry == self.geometry {
            const MAX_DAMAGE_HISTORY: usize = 64;
            if self.damage_history.len() >= MAX_DAMAGE_HISTORY {
                // Bound memory/scan time under writer backpressure; incomplete
                // history falls back cleanly to FrameDamage::Full.
                self.damage_history.clear();
            }
            self.damage_history
                .push_back((candidate.token().sequence(), candidate.damage().clone()));
        }
        job.work = FrameWork::Rendered(Candidate {
            frame: candidate,
            geometry,
        });
        true
    }

    #[cfg(any(test, target_os = "macos", target_os = "windows"))]
    pub(super) fn release_reservation(&mut self) {
        // A pump can produce no draw, or fail before producing a ticket.
        self.frames
            .retain(|job| !matches!(job.work, FrameWork::Reserved));
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    pub(super) fn oldest_frame(&self) -> Option<u64> {
        self.frames
            .front()?
            .work
            .token()
            .map(|token| token.sequence())
    }

    #[cfg(any(test, target_os = "macos", target_os = "windows"))]
    pub(super) fn take_candidate(&mut self) -> Option<(Candidate, nsh_terminal::FrameDamage)> {
        if self.capabilities.protocol == Some(Protocol::Kitty)
            && self
                .frames
                .iter()
                .any(|job| matches!(job.work, FrameWork::Encoding(_)))
        {
            return None;
        }
        let job = self
            .frames
            .iter_mut()
            .find(|job| matches!(job.work, FrameWork::Rendered(_)))?;
        let token = job.work.token().expect("rendered native frame");
        let FrameWork::Rendered(candidate) =
            std::mem::replace(&mut job.work, FrameWork::Encoding(token))
        else {
            unreachable!()
        };
        let base_seq = if let Some(offer) = &self.in_flight
            && offer.geometry == candidate.geometry
        {
            Some(offer.token.sequence())
        } else if self.last_fully_written_geometry == Some(candidate.geometry) {
            self.last_fully_written_sequence
        } else {
            None
        };
        let effective_damage = match base_seq {
            None => nsh_terminal::FrameDamage::Full,
            Some(base) => {
                let target = candidate.frame.token().sequence();
                let mut expected = base + 1;
                let mut acc = nsh_terminal::FrameDamage::Rects(Vec::new());
                let mut ok = target >= expected;
                if ok {
                    for (seq, dmg) in &self.damage_history {
                        if *seq <= base {
                            continue;
                        }
                        if *seq > target {
                            break;
                        }
                        if *seq != expected {
                            ok = false;
                            break;
                        }
                        acc.merge(dmg);
                        expected += 1;
                    }
                    if expected != target + 1 {
                        ok = false;
                    }
                }
                if ok {
                    acc
                } else {
                    nsh_terminal::FrameDamage::Full
                }
            }
        };
        Some((candidate, effective_damage))
    }

    /// A worker can only finish its own immutable token. Stale and cancelled
    /// jobs release capacity here, after their codec actually returned.
    #[cfg(any(test, target_os = "macos", target_os = "windows"))]
    pub(super) fn finished(&mut self, token: &FrameToken, encoded: Option<Encoded>) -> Completion {
        let Some(index) = self
            .frames
            .iter()
            .position(|job| matches!(&job.work, FrameWork::Encoding(active) if active == token))
        else {
            return Completion::Finished;
        };
        let Some(encoded) = encoded.filter(|encoded| encoded.geometry == self.geometry) else {
            self.frames.remove(index);
            return Completion::Finished;
        };
        if matches!(
            self.capabilities.protocol,
            Some(Protocol::Sixel | Protocol::Kitty)
        ) {
            let replacement = self
                .frames
                .iter()
                .filter_map(|job| match &job.work {
                    FrameWork::Ready(ready) if job.geometry == self.geometry => {
                        Some(ready.frame.token())
                    }
                    _ => None,
                })
                .chain(
                    self.in_flight
                        .iter()
                        .filter(|offer| offer.geometry == self.geometry)
                        .map(|offer| offer.token.clone()),
                )
                .chain(self.published.iter().cloned())
                .filter(|ready| ready.sequence() > token.sequence())
                .max_by_key(FrameToken::sequence);
            if let Some(replacement) = replacement {
                self.frames.remove(index);
                return Completion::Superseded {
                    token: token.clone(),
                    replacement,
                };
            }
            // At most one complete snapshot waits for the sole writer. Active
            // workers remain in their own slots even when a newer draw is ready.
            let previous = self
                .frames
                .iter()
                .position(|job| matches!(job.work, FrameWork::Ready(_)));
            self.frames[index].work = FrameWork::Ready(encoded);
            if let Some(previous) = previous {
                let retired = self.frames.remove(previous).unwrap();
                return Completion::Superseded {
                    token: retired.work.token().unwrap(),
                    replacement: token.clone(),
                };
            }
        } else {
            self.frames[index].work = FrameWork::Ready(encoded);
        }
        Completion::Finished
    }

    /// An idle writer takes the latest independent snapshot. Kitty binds image
    /// slots only after this claim; every handoff waits for the native receipt.
    pub(super) fn take_encoded(&mut self) -> Option<Encoded> {
        if self.in_flight.is_some() {
            return None;
        }
        let index = if matches!(
            self.capabilities.protocol,
            Some(Protocol::Sixel | Protocol::Kitty)
        ) {
            self.frames
                .iter()
                .position(|job| matches!(job.work, FrameWork::Ready(_)))?
        } else {
            self.frames
                .front()
                .filter(|job| matches!(job.work, FrameWork::Ready(_)))?;
            0
        };
        let FrameWork::Ready(encoded) = self.frames.remove(index)?.work else {
            unreachable!()
        };
        self.in_flight = Some(Offer {
            token: encoded.frame.token(),
            geometry: encoded.geometry,
        });
        Some(encoded)
    }

    pub(super) fn presented(&mut self, token: &FrameToken) {
        if self
            .in_flight
            .as_ref()
            .is_some_and(|offer| &offer.token == token)
        {
            self.in_flight = None;
        }
    }

    /// Actual unfinished presentation work, sampled only by the existing trace.
    /// Inspecting it neither cancels a worker nor releases its capacity.
    pub(super) fn pending_frames(&self) -> impl Iterator<Item = Offer> + '_ {
        self.frames
            .iter()
            .filter_map(|job| {
                job.work.token().map(|token| Offer {
                    token,
                    geometry: job.geometry,
                })
            })
            .chain(self.in_flight.iter().cloned())
    }

    pub(in crate::terminal) fn completed_frames(&self) -> impl Iterator<Item = Offer> + '_ {
        self.frames.iter().filter_map(|job| match &job.work {
            FrameWork::Ready(encoded) => Some(Offer {
                token: encoded.frame.token(),
                geometry: encoded.geometry,
            }),
            _ => None,
        })
    }

    #[cfg(any(test, target_os = "macos", target_os = "windows"))]
    pub(in crate::terminal) fn set_ui_scale(&mut self, scale: f32) -> Result<(), String> {
        if !scale.is_finite() || scale <= 0.0 {
            return Err("interface scale must be a finite positive number".into());
        }
        let capabilities = Capabilities {
            ui_scale: scale,
            ..self.capabilities
        };
        let density = capabilities.scale_factor();
        if !density.is_finite()
            || density <= 0.0
            || capabilities.logical_viewport().is_some_and(|viewport| {
                !f32::from(viewport.width).is_finite()
                    || f32::from(viewport.width) <= 0.0
                    || !f32::from(viewport.height).is_finite()
                    || f32::from(viewport.height) <= 0.0
            })
        {
            return Err("interface scale exceeds the renderer's numeric range".into());
        }
        if self.capabilities.ui_scale != scale {
            self.capabilities = capabilities;
            self.invalidate_geometry()?;
        }
        Ok(())
    }

    pub fn push(&mut self, event: Event) -> Result<bool, String> {
        self.kitty.observe(&event, Instant::now())?;
        if self.text_input.consume(&event) {
            return Ok(false);
        }
        if let Event::Key(key) = &event
            && key.kind != KeyEventKind::Release
            && key.modifiers.contains(Modifiers::CONTROL)
            && key.code == KeyCode::Char('q')
        {
            return Ok(true);
        }
        if let Event::WindowResized(size) = event {
            self.capabilities.size = size;
            self.invalidate_geometry()?;
            return Ok(false);
        }
        if !matches!(
            &event,
            Event::Osc(termina::escape::osc::Osc::NshTextInput(_))
        ) && matches!(
            event,
            Event::Csi(_)
                | Event::Osc(_)
                | Event::Dcs(_)
                | Event::Iterm2Capabilities(_)
                | Event::KittyGraphicsResponse(_)
        ) {
            return Ok(false);
        }
        if matches!(event, Event::MouseLeave | Event::FocusOut) {
            self.lose_pointer();
        }
        let mouse = match &event {
            Event::SgrMouse(mouse) => Some(mouse.kind),
            Event::Mouse(mouse) => Some(mouse.kind),
            _ => None,
        };
        if let Some(kind) = mouse
            && !super::mapping::mouse_position(&event, self.capabilities)
                .is_some_and(|position| self.capabilities.contains(position))
        {
            match kind {
                MouseEventKind::Down(_)
                | MouseEventKind::ScrollUp
                | MouseEventKind::ScrollDown
                | MouseEventKind::ScrollLeft
                | MouseEventKind::ScrollRight => return Ok(false),
                MouseEventKind::Moved => {
                    // Leaving the native canvas ends the current contact just
                    // like a physical leave, independently of output progress.
                    self.lose_pointer();
                    return Ok(false);
                }
                MouseEventKind::Drag(_) | MouseEventKind::Up(_) => {}
            }
        }
        if matches!(event, Event::MouseLeave) {
            return Ok(false);
        }
        let input = Input {
            event,
            geometry: self.geometry,
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            queued_at: self.tracing.then(Instant::now),
        };
        if let Some(previous) = self.events.back_mut()
            && previous.geometry == input.geometry
            && match (&previous.event, &input.event) {
                (Event::SgrMouse(old), Event::SgrMouse(new)) => {
                    old.kind == MouseEventKind::Moved
                        && new.kind == MouseEventKind::Moved
                        && old.modifiers == new.modifiers
                }
                (Event::Mouse(old), Event::Mouse(new)) => {
                    old.kind == MouseEventKind::Moved
                        && new.kind == MouseEventKind::Moved
                        && old.modifiers == new.modifiers
                }
                _ => false,
            }
        {
            *previous = input;
        } else {
            self.events.push_back(input);
        }
        Ok(false)
    }

    pub fn set_sixel_geometry(&mut self, geometry: SixelGeometry) -> Result<(), String> {
        if self.capabilities.sixel_geometry == geometry {
            return Ok(());
        }
        let viewport = self.capabilities.viewport();
        self.capabilities.sixel_geometry = geometry;
        if viewport != self.capabilities.viewport() {
            self.invalidate_geometry()?;
        }
        Ok(())
    }

    /// Records a complete writer receipt, independently of whether resize has
    /// changed this frame's viewport. Only the native worker can publish.
    pub(super) fn written(
        &mut self,
        offer: Offer,
        full_image: Option<u32>,
        tiles_mask: nsh_terminal::kitty::TileMask,
    ) {
        self.last_fully_written_geometry = Some(offer.geometry);
        self.last_fully_written_sequence = Some(offer.token.sequence());
        if let Some(image) = full_image {
            self.last_fully_written_image = Some(image);
            self.active_kitty_tiles = nsh_terminal::kitty::TileMask::EMPTY;
        } else {
            self.active_kitty_tiles.merge(tiles_mask);
        }
        #[cfg(any(test, target_os = "macos", target_os = "windows"))]
        while self
            .damage_history
            .front()
            .is_some_and(|(seq, _)| *seq <= offer.token.sequence())
        {
            self.damage_history.pop_front();
        }
        self.ready = Some(offer);
        if let Some(wake) = &self.wake {
            wake.unpark();
        }
    }

    /// Revoke the old app's captures before replacing its native engine.
    /// Running jobs and a started writer retain ownership until completion.
    #[cfg(any(test, target_os = "macos", target_os = "windows"))]
    pub(super) fn reload(&mut self) -> Result<(), String> {
        self.invalidate_geometry()?;
        self.frames
            .retain(|job| matches!(job.work, FrameWork::Encoding(_)));
        Ok(())
    }

    fn invalidate_geometry(&mut self) -> Result<(), String> {
        self.geometry = self
            .geometry
            .checked_add(1)
            .ok_or("terminal geometry generation exhausted")?;
        self.resize = Some(self.capabilities.size);
        self.published = None;
        self.last_fully_written_sequence = None;
        // Keep active_kitty_tiles intact across geometry invalidations: the z=2
        // placements remain live in the terminal until a full frame deletes them.
        #[cfg(any(test, target_os = "macos", target_os = "windows"))]
        self.damage_history.clear();
        self.cursor = super::cursor::Cursor::default();
        self.frames
            .retain(|job| !matches!(job.work, FrameWork::Ready(_) | FrameWork::Rendered(_)));
        self.lose_pointer();
        Ok(())
    }

    fn lose_pointer(&mut self) {
        self.cancel_pointer = true;
        self.events.retain(|input| !pointer(&input.event));
    }

    #[cfg(any(test, target_os = "macos", target_os = "windows"))]
    pub(super) fn has_pending_input(&self) -> bool {
        !self.events.is_empty() && self.resize.is_none()
    }

    #[cfg(any(test, target_os = "macos", target_os = "windows"))]
    pub(super) fn pop(&mut self) -> Option<Input> {
        if !self.has_pending_input() {
            return None;
        }
        self.events.pop_front()
    }

    #[cfg(any(test, target_os = "macos", target_os = "windows"))]
    pub(super) fn queue_len(&self) -> usize {
        self.events.len()
    }

    pub(in crate::terminal) fn close_text_input(&mut self) -> Option<Vec<u8>> {
        let bytes = self.text_input.begin_close()?;
        self.events.clear();
        Some(bytes)
    }

    pub fn into_startup(self) -> (Vec<Event>, Option<WindowSize>) {
        (
            self.events.into_iter().map(|input| input.event).collect(),
            self.resize,
        )
    }
}

/// Classification only: diagnostics retain no typed characters or pasted text.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(super) fn trace_kind(event: &Event) -> &'static str {
    let mouse = match event {
        Event::SgrMouse(mouse) => Some(mouse.kind),
        Event::Mouse(mouse) => Some(mouse.kind),
        _ => None,
    };
    if let Some(kind) = mouse {
        return match kind {
            MouseEventKind::Down(_) => "mouse_down",
            MouseEventKind::Up(_) => "mouse_up",
            MouseEventKind::Drag(_) => "mouse_drag",
            MouseEventKind::Moved => "mouse_move",
            MouseEventKind::ScrollUp => "wheel_up",
            MouseEventKind::ScrollDown => "wheel_down",
            MouseEventKind::ScrollLeft => "wheel_left",
            MouseEventKind::ScrollRight => "wheel_right",
        };
    }
    match event {
        Event::Key(key) => match key.kind {
            KeyEventKind::Press => "key_press",
            KeyEventKind::Repeat => "key_repeat",
            KeyEventKind::Release => "key_release",
        },
        Event::Paste(_) => "paste",
        Event::FocusIn => "focus_in",
        Event::FocusOut => "focus_out",
        _ => "other",
    }
}

pub(super) fn pointer(event: &Event) -> bool {
    matches!(
        event,
        Event::SgrMouse(_) | Event::Mouse(_) | Event::MouseLeave
    )
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(super) fn released(event: &Event) -> bool {
    match event {
        Event::SgrMouse(mouse) => matches!(mouse.kind, MouseEventKind::Up(_)),
        Event::Mouse(mouse) => matches!(mouse.kind, MouseEventKind::Up(_)),
        _ => false,
    }
}
