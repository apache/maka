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

use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};
use std::collections::VecDeque;

// Yield the input lock between read slices; this is not a queue limit.
pub(super) const READ_BATCH: usize = 128;

#[derive(Default)]
pub(super) struct Inbox {
    events: VecDeque<Event>,
    pub resize: Option<(u16, u16)>,
    pub graphics: super::graphics::Probe,
    pub cancel_pointer: bool,
    pub error: Option<String>,
    pub quit: bool,
    pub pixel_probe: super::pixels::Probe,
    pub pixels: Option<super::pixels::Inbox>,
    pub trace: Option<super::frame_trace::Trace>,
}

impl Inbox {
    pub fn push_terminal(&mut self, event: termina::Event) {
        if matches!(event, termina::Event::MouseLeave) {
            self.lose_pointer();
        } else if let Some(event) = super::adapter::event(event) {
            self.push(event);
        }
    }

    pub fn push(&mut self, event: Event) {
        if let Event::Key(key) = event
            && key.kind != KeyEventKind::Release
            && key.modifiers.contains(KeyModifiers::CONTROL)
            && key.code == KeyCode::Char('q')
        {
            self.quit = true;
            return;
        }
        if let Event::Resize(columns, rows) = event {
            self.graphics.resize();
            self.resize = Some((columns, rows));
            // Coordinates read before resize no longer describe the viewport.
            self.lose_pointer();
            return;
        }
        if self.error.is_none() {
            self.events.push_back(event);
        }
    }

    fn lose_pointer(&mut self) {
        self.cancel_pointer = true;
        self.events
            .retain(|event| !matches!(event, Event::Mouse(_)));
    }

    pub fn pop_batch(&mut self) -> Vec<Event> {
        self.events.drain(..).collect()
    }
}
