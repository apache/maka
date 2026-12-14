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

use super::geometry::PixelSizeQuery;
use std::{
    num::NonZeroU32,
    time::{Duration, Instant},
};
use termina::{
    Event, WindowSize,
    escape::{
        csi::{
            Csi, DecModeSetting, DecPrivateMode, DecPrivateModeCode, GraphicsAttributeResponse,
            Mode,
        },
        dcs::Dcs,
    },
};

const TIMEOUT: Duration = Duration::from_millis(250);

#[derive(Clone, Copy)]
pub(super) struct Slots {
    pub query: u32,
    pub query_temp: u32,
    pub first: u32,
    pub second: u32,
    pub tile_base: u32,
}

impl Slots {
    pub fn owns_image(self, image_id: u32) -> bool {
        image_id == self.first
            || image_id == self.second
            || (image_id >= self.tile_base
                && image_id < self.tile_base + nsh_terminal::kitty::MAX_TILE_SLOTS)
    }
}

impl Default for Slots {
    fn default() -> Self {
        let random = uuid::Uuid::new_v4();
        let span = 4 + nsh_terminal::kitty::MAX_TILE_SLOTS;
        let base = u32::from_le_bytes(random.as_bytes()[..4].try_into().unwrap())
            .clamp(1, u32::MAX - span);
        Self {
            query: base,
            query_temp: base + 1,
            first: base + 2,
            second: base + 3,
            tile_base: base + 4,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Protocol {
    Kitty,
    Sixel,
    Iterm2,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PixelOrigin {
    Zero,
    One,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum MouseCoordinates {
    Cells,
    Pixels(PixelOrigin),
}

/// The terminal's optional XTSMGRAPHICS maximum, independent of its viewport.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum SixelGeometry {
    #[default]
    Unknown,
    Unbounded,
    Finite {
        width: NonZeroU32,
        height: NonZeroU32,
    },
    Unavailable(u16),
}

impl SixelGeometry {
    fn response(reply: &GraphicsAttributeResponse) -> Option<Self> {
        if reply.item != 2 {
            return None;
        }
        if reply.status != 0 {
            return reply
                .values
                .is_empty()
                .then_some(Self::Unavailable(reply.status));
        }
        match reply.values.as_slice() {
            [0, 0] => Some(Self::Unbounded),
            [width, height] => Some(Self::Finite {
                width: NonZeroU32::new(*width)?,
                height: NonZeroU32::new(*height)?,
            }),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Capabilities {
    pub size: WindowSize,
    pub ui_scale: f32,
    pub mouse: MouseCoordinates,
    // None during startup, before any image protocol has replied positively.
    pub protocol: Option<Protocol>,
    #[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
    pub synchronized: bool,
    pub sixel_geometry: SixelGeometry,
    #[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
    pub kitty_transport: nsh_terminal::kitty::KittyTransport,
    pub is_otty: bool,
    #[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
    pub sixel_incremental: bool,
}

impl Capabilities {
    pub fn pixel_size(self) -> Option<nsh_terminal::Size<nsh_terminal::DevicePixels>> {
        let width = self.size.pixel_width?;
        let height = self.size.pixel_height?;
        (width != 0 && height != 0).then(|| {
            nsh_terminal::size(
                nsh_terminal::DevicePixels(i32::from(width)),
                nsh_terminal::DevicePixels(i32::from(height)),
            )
        })
    }

    pub fn viewport(self) -> Option<nsh_terminal::Size<nsh_terminal::DevicePixels>> {
        if self.size.cols == 0 || self.size.rows == 0 {
            return None;
        }
        let mut viewport = self.pixel_size()?;
        if self.protocol == Some(Protocol::Sixel)
            && let SixelGeometry::Finite { width, height } = self.sixel_geometry
        {
            // Keep the actual terminal geometry for pointer conversion. The
            // crop applies only to the device target, not to its logical density.
            viewport.width.0 = (viewport.width.0 as u32).min(width.get()) as i32;
            viewport.height.0 = (viewport.height.0 as u32).min(height.get()) as i32;
        }
        Some(viewport)
    }

    /// Follow the user's terminal font size, independent of OS or image protocol.
    /// An ordinary 16-device-pixel cell is one logical UI unit of density;
    /// Retina/font zoom increases resolution without shrinking the interface.
    pub fn scale_factor(self) -> f32 {
        self.ui_scale
            * self
                .size
                .pixel_height
                .filter(|height| *height > 0)
                .filter(|_| self.size.rows > 0)
                .map_or(1.0, |height| {
                    f32::from(height) / f32::from(self.size.rows) / 16.0
                })
    }

    pub fn logical_viewport(self) -> Option<nsh_terminal::Size<nsh_terminal::Pixels>> {
        let viewport = self.viewport()?;
        let scale = self.scale_factor();
        Some(nsh_terminal::size(
            nsh_terminal::px(viewport.width.0 as f32 / scale),
            nsh_terminal::px(viewport.height.0 as f32 / scale),
        ))
    }

    pub fn contains(self, position: nsh_terminal::Point<nsh_terminal::Pixels>) -> bool {
        self.logical_viewport().is_some_and(|viewport| {
            position.x >= nsh_terminal::px(0.0)
                && position.y >= nsh_terminal::px(0.0)
                && f32::from(position.x) < f32::from(viewport.width)
                && f32::from(position.y) < f32::from(viewport.height)
        })
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    pub fn sixel_allows_incremental(self) -> bool {
        self.sixel_incremental && self.viewport() == self.pixel_size()
    }
}

#[derive(Default)]
pub(crate) struct Probe {
    pub(super) slots: Slots,
    deadline: Option<Instant>,
    kitty: Option<(bool, Instant)>,
    kitty_temp: Option<(bool, Instant)>,
    temp_probe_files: Option<nsh_terminal::kitty::TempFiles>,
    mouse: Option<(bool, Instant)>,
    identity: Option<(Option<PixelOrigin>, bool, bool, Instant)>,
    sixel: Option<(bool, Instant)>,
    sixel_mode: Option<(DecModeSetting, Instant)>,
    inline: Option<(Features, Instant)>,
    synchronized: Option<(bool, Instant)>,
    pub(crate) sixel_geometry: SixelGeometry,
    pub(super) measurement: PixelSizeQuery,
    cancelled: bool,
}

impl Probe {
    /// Errors remain fatal for both session-owned slots after their write
    /// receipts. An image id alone cannot identify which reuse failed.
    pub fn check_graphics_response(&self, event: &Event) -> Result<(), String> {
        if let Event::KittyGraphicsResponse(reply) = event
            && self.slots.owns_image(reply.image_id)
            && let Err(error) = &reply.result
        {
            return Err(format!("terminal rejected the pixel frame: {error}"));
        }
        Ok(())
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        self.deadline
    }

    pub fn query(&mut self) -> Result<Vec<u8>, String> {
        if !self.measurement.begin(1)? {
            return Err("terminal geometry query is already in flight".into());
        }
        let mut bytes = Vec::new();
        // Send the temp-file probe before the direct query so any Kitty terminal
        // answers t=t in FIFO order before self.kitty settles.
        if let Ok((temp_query, guard)) =
            nsh_terminal::kitty::capability_query_temp_file(self.slots.query_temp)
        {
            self.temp_probe_files = Some(guard);
            bytes.extend(temp_query);
        }
        bytes.extend(
            nsh_terminal::kitty::capability_query(self.slots.query)
                .map_err(|error| error.to_string())?,
        );
        // DA1 is already requested by the character image probe. Mouse
        // precision, identity, static Sixel mode and synchronization remain
        // independent facts, irrespective of the selected image transport.
        bytes.extend_from_slice(
            b"\x1b[?1016$p\x1b[?80$p\x1b[?2026$p\x1b[>q\x1b]1337;Capabilities\x1b\\\x1b[14t\x1b[?2;4;0S",
        );
        Ok(bytes)
    }

    pub fn flushed(&mut self, at: Instant) {
        let deadline = at + TIMEOUT;
        self.deadline = Some(deadline);
        self.kitty = self.kitty.filter(|(_, at)| *at <= deadline);
        self.kitty_temp = self.kitty_temp.filter(|(_, at)| *at <= deadline);
        self.mouse = self.mouse.filter(|(_, at)| *at <= deadline);
        self.identity = self.identity.filter(|(_, _, _, at)| *at <= deadline);
        self.sixel = self.sixel.filter(|(_, at)| *at <= deadline);
        self.sixel_mode = self.sixel_mode.filter(|(_, at)| *at <= deadline);
        self.inline = self.inline.filter(|(_, at)| *at <= deadline);
        self.synchronized = self.synchronized.filter(|(_, at)| *at <= deadline);
        self.measurement.flushed(at);
    }

    pub fn observe(&mut self, event: &Event, now: Instant) {
        self.measurement.observe(event, now);
        // This optional maximum neither delays discovery nor expires with it.
        // Only one max query is issued; current/max replies have no action id.
        if self.sixel_geometry == SixelGeometry::Unknown
            && let Event::Csi(Csi::GraphicsAttributes(reply)) = event
            && let Some(geometry) = SixelGeometry::response(reply)
        {
            self.sixel_geometry = geometry;
        }
        if self.cancelled || self.deadline.is_some_and(|deadline| now > deadline) {
            return;
        }
        match event {
            Event::KittyGraphicsResponse(reply)
                if reply.image_id == self.slots.query && reply.placement_id.is_none() =>
            {
                self.kitty.get_or_insert((reply.result.is_ok(), now));
            }
            Event::KittyGraphicsResponse(reply)
                if reply.image_id == self.slots.query_temp && reply.placement_id.is_none() =>
            {
                self.kitty_temp.get_or_insert((reply.result.is_ok(), now));
                self.temp_probe_files = None;
            }
            Event::Csi(Csi::Mode(Mode::ReportDecPrivateMode {
                mode: DecPrivateMode::Code(mode),
                setting,
            })) => match mode {
                DecPrivateModeCode::SGRPixelsMouse => {
                    self.mouse.get_or_insert((supported(*setting), now));
                }
                DecPrivateModeCode::SixelDisplayMode => {
                    self.sixel_mode.get_or_insert((*setting, now));
                }
                DecPrivateModeCode::SynchronizedOutput => {
                    self.synchronized.get_or_insert((supported(*setting), now));
                }
                _ => {}
            },
            Event::Csi(Csi::PrimaryDeviceAttributes(attributes)) => {
                self.sixel
                    .get_or_insert((attributes.attributes.contains(&4), now));
            }
            Event::Dcs(Dcs::TerminalNameAndVersion(identity)) => {
                let is_otty = identity.starts_with("otty(");
                let is_xterm = identity.starts_with("XTerm(");
                self.identity
                    .get_or_insert((pixel_origin(identity), is_otty, is_xterm, now));
            }
            Event::Iterm2Capabilities(features) => {
                self.inline.get_or_insert((Features::parse(features), now));
            }
            Event::WindowResized(_) => self.cancelled = true,
            _ => {}
        }
    }

    pub fn needs_static_sixel(&self) -> bool {
        matches!(self.sixel_mode, Some((DecModeSetting::Reset, _)))
    }

    pub fn clear_temp_probe(&mut self) {
        self.temp_probe_files = None;
    }

    /// Image support, real geometry and pointer coordinates are independent.
    /// Unknown 1016 origins keep real cell precision; never infer the origin
    /// from the image protocol or an environment-variable terminal name.
    pub fn decision(&self, now: Instant, mut size: WindowSize) -> Option<Option<Capabilities>> {
        if self.cancelled {
            return Some(None);
        }
        let deadline = self.deadline?;
        let kitty = self.kitty.is_some_and(|(supported, _)| supported);
        if now < deadline
            && !(kitty
                && self.mouse.is_some()
                && self.identity.is_some()
                && self.measurement.pixels_before(deadline).is_some())
        {
            return None;
        }
        let features = self
            .inline
            .map(|(features, _)| features)
            .unwrap_or_default();
        let protocol = if kitty {
            Protocol::Kitty
        } else if features.file {
            Protocol::Iterm2
        } else if (features.sixel || self.sixel.is_some_and(|(supported, _)| supported))
            && self.sixel_mode.is_some_and(|(mode, _)| supported(mode))
        {
            Protocol::Sixel
        } else {
            return Some(None);
        };
        if let Some((width, height)) = self.measurement.pixels_before(deadline) {
            size.pixel_width = Some(width);
            size.pixel_height = Some(height);
        }
        let mouse = if self.mouse.is_some_and(|(supported, _)| supported) {
            self.identity
                .and_then(|(origin, _, _, _)| origin)
                .map(MouseCoordinates::Pixels)
                .unwrap_or(MouseCoordinates::Cells)
        } else {
            MouseCoordinates::Cells
        };
        let kitty_transport = if protocol == Protocol::Kitty
            && self.kitty_temp.is_some_and(|(supported, _)| supported)
        {
            nsh_terminal::kitty::KittyTransport::TempFile
        } else {
            nsh_terminal::kitty::KittyTransport::Direct
        };
        let is_otty = self.identity.is_some_and(|(_, otty, _, _)| otty);
        let is_xterm = self.identity.is_some_and(|(_, _, xterm, _)| xterm);
        // Incremental Sixel patches require toggling DECSDM (?80l/?80h) so cursor
        // addressing is honored, and must be disabled on xterm (16-graphic cap
        // evicts the lowest-row full-screen base image after 16 patches).
        let sixel_incremental = protocol == Protocol::Sixel
            && !is_xterm
            && matches!(
                self.sixel_mode,
                Some((DecModeSetting::Set | DecModeSetting::Reset, _))
            );
        let capabilities = Capabilities {
            size,
            mouse,
            protocol: Some(protocol),
            synchronized: features.synchronized
                || self.synchronized.is_some_and(|(supported, _)| supported),
            sixel_geometry: self.sixel_geometry,
            ui_scale: 1.0,
            kitty_transport,
            is_otty,
            sixel_incremental,
        };
        if protocol == Protocol::Sixel && capabilities.pixel_size() != capabilities.viewport() {
            // No app exists yet: use the original Unicode path instead of
            // starting a native scene larger than the reported image device.
            return Some(None);
        }
        Some(capabilities.viewport().map(|_| capabilities))
    }
}

fn supported(setting: DecModeSetting) -> bool {
    matches!(
        setting,
        DecModeSetting::Set | DecModeSetting::Reset | DecModeSetting::PermanentlySet
    )
}

fn pixel_origin(identity: &str) -> Option<PixelOrigin> {
    // These are actual XTVERSION replies, not image-protocol fingerprints.
    // Kitty/Ghostty emit zero-based pixels; xterm and iTerm2 add one.
    if identity
        .strip_prefix("kitty(")
        .and_then(|v| v.strip_suffix(')'))
        .is_some_and(|v| !v.is_empty())
        || identity
            .strip_prefix("ghostty ")
            .is_some_and(|v| !v.is_empty())
    {
        Some(PixelOrigin::Zero)
    } else if identity
        .strip_prefix("XTerm(")
        .and_then(|v| v.strip_suffix(')'))
        .is_some_and(|v| !v.is_empty() && v.bytes().all(|byte| byte.is_ascii_digit()))
        || identity
            .strip_prefix("iTerm2 ")
            .is_some_and(|v| !v.is_empty())
    {
        Some(PixelOrigin::One)
    } else {
        None
    }
}

#[derive(Clone, Copy, Default)]
struct Features {
    file: bool,
    sixel: bool,
    synchronized: bool,
}

impl Features {
    fn parse(raw: &str) -> Self {
        let prefix = raw
            .as_bytes()
            .split(|byte| !byte.is_ascii_alphanumeric())
            .next()
            .unwrap_or_default();
        let mut features = Self::default();
        let mut bare_f = 0;
        let mut remaining = prefix;
        while let Some(first) = remaining.first() {
            if !first.is_ascii_uppercase() {
                break;
            }
            let end = remaining[1..]
                .iter()
                .position(|byte| byte.is_ascii_uppercase())
                .map_or(remaining.len(), |at| at + 1);
            match &remaining[..end] {
                b"F" => bare_f += 1,
                b"Sx" => features.sixel = true,
                b"Sy" => features.synchronized = true,
                _ => {}
            }
            remaining = &remaining[end..];
        }
        // iTerm2 654bb137 VT100Output.m encodes focusReporting and file
        // separately with the same F. Two bare tokens prove both in that
        // emitter; a single F is ambiguous and never authorizes File.
        features.file = bare_f >= 2;
        features
    }
}
