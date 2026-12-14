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

use nsh_platform_tui::{ImageProtocol, ProtocolType};
use termina::{
    Event,
    escape::csi::{Csi, Window},
};

/// Neither reply carries a request identifier. A resized negotiation must
/// consume both original replies before another query can measure the new cells.
pub(super) const QUERY: &[u8] = b"\x1b[c\x1b[16t";

pub(super) struct Probe(State);

enum State {
    Disabled,
    Pending(Replies),
    Draining(Replies),
    NeedQuery,
    Complete,
}

#[derive(Default)]
struct Replies {
    flushed: bool,
    sixel: Option<bool>,
    cell: Option<(u16, u16)>,
}

impl Default for Probe {
    fn default() -> Self {
        Self(State::Pending(Replies::default()))
    }
}

impl Probe {
    pub fn disabled() -> Self {
        Self(State::Disabled)
    }

    pub fn flushed(&mut self) {
        if let State::Pending(replies) | State::Draining(replies) = &mut self.0 {
            replies.flushed = true;
        }
    }

    pub fn resize(&mut self) {
        let state = std::mem::replace(&mut self.0, State::NeedQuery);
        self.0 = match state {
            State::Disabled => State::Disabled,
            State::Pending(replies) | State::Draining(replies) => State::Draining(replies),
            State::NeedQuery | State::Complete => State::NeedQuery,
        };
    }

    /// Called only by the sole output owner while its previous frame is complete.
    pub fn query(&mut self) -> Option<&'static [u8]> {
        if !matches!(self.0, State::NeedQuery) {
            return None;
        }
        self.0 = State::Pending(Replies::default());
        Some(QUERY)
    }

    pub fn observe(&mut self, event: &Event) {
        let (State::Pending(replies) | State::Draining(replies)) = &mut self.0 else {
            return;
        };
        match event {
            Event::Csi(Csi::PrimaryDeviceAttributes(attributes)) => {
                replies
                    .sixel
                    .get_or_insert(attributes.attributes.contains(&4));
            }
            Event::Csi(Csi::Window(window)) => {
                if let Window::ReportCellSizePixelsResponse {
                    width: Some(width),
                    height: Some(height),
                } = window.as_ref()
                    && let (Ok(width), Ok(height)) = (u16::try_from(*width), u16::try_from(*height))
                    && width != 0
                    && height != 0
                {
                    replies.cell.get_or_insert((width, height));
                }
            }
            _ => {}
        }
    }

    pub fn take_ready(&mut self) -> Option<ImageProtocol> {
        let (replies, stale) = match &self.0 {
            State::Pending(replies) => (replies, false),
            State::Draining(replies) => (replies, true),
            _ => return None,
        };
        if !replies.flushed {
            return None;
        }
        if let Some(supported) = replies.sixel
            && let Some((width, height)) = replies.cell
        {
            let protocol = (!stale && supported)
                .then(|| ImageProtocol::new(ProtocolType::Sixel, width, height).ok())
                .flatten();
            self.0 = if stale {
                State::NeedQuery
            } else {
                State::Complete
            };
            return protocol;
        }
        None
    }
}
