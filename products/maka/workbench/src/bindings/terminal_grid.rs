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

//! Presentation of one original Host PTY stream. No PTY, IO or control authority.
use super::terminal_osc::{OscEvent, OscMetadata, OscScanner};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use maka_plugin_core::terminal::{
    TerminalSize,
    display::{Assembly, Display, Part},
};
use maka_process::terminal::{Screen, display::View};
use maka_workspace_api::terminal::OutputEvent as Output;
use nsh_core::JsonValue;
use nsh_core::prelude::*;
use serde_json::json;

/// Native styled cells for a single terminal; the Host retains process ownership.
#[class]
pub struct TerminalGrid {
    content: Content,
    after: u64,
    transfer: Option<Assembly>,
    osc: OscScanner,
    meta: OscMetadata,
    rev: u64,
}

impl TerminalGrid {
    pub(super) fn view(&self) -> View<'_> {
        match &self.content {
            Content::Live(live) => View::Live(&live.screen),
            Content::Settled(display) => View::Settled(display),
        }
    }

    pub(super) fn rev(&self) -> u64 {
        self.rev
    }

    pub(super) fn prompt_lines(&self) -> &[usize] {
        &self.meta.prompt_lines
    }

    pub(super) fn clear_local(&mut self) {
        if let Content::Live(live) = &mut self.content {
            live.screen.clear_display_and_history();
            self.meta.clear_positions();
            self.rev = self.rev.wrapping_add(1);
        }
    }

    fn apply_osc_bytes(&mut self, bytes: &[u8]) -> Result<(), String> {
        let Content::Live(live) = &mut self.content else {
            return Ok(());
        };
        let mut write_err: Option<String> = None;
        let osc = &mut self.osc;
        let meta = &mut self.meta;
        osc.scan_segments(bytes, |slice, event| {
            if write_err.is_some() {
                return;
            }
            if let Err(err) = live.write(slice, false) {
                write_err = Some(err);
                return;
            }
            match live.screen.history_shift() {
                Some(dropped) => meta.shift_lines(dropped),
                None => meta.clear_positions(),
            }
            let Some(event) = event else {
                return;
            };
            let view = View::Live(&live.screen);
            let abs_line = view.history_size() + usize::from(view.cursor().y);
            match event {
                OscEvent::Title(title) => meta.title = title,
                OscEvent::Cwd(cwd) => meta.cwd = cwd,
                OscEvent::Hyperlink(_) => {}
                OscEvent::PromptStart => {
                    meta.command_running = false;
                    meta.record_prompt(abs_line);
                }
                OscEvent::PromptEnd => {}
                OscEvent::CommandStart => {
                    meta.command_running = true;
                }
                OscEvent::CommandEnd(code) => {
                    meta.command_running = false;
                    meta.last_exit_code = code;
                    meta.command_done_seq = meta.command_done_seq.wrapping_add(1);
                }
                OscEvent::Bell => {
                    meta.bell_seq = meta.bell_seq.wrapping_add(1);
                }
            }
        });
        if let Some(err) = write_err {
            return Err(err);
        }
        Ok(())
    }

    fn apply_response(&self, status: Status) -> JsonValue {
        json!({
            "after": self.after,
            "status": status.name(),
            "title": self.meta.title,
            "cwd": self.meta.cwd,
            "commandRunning": self.meta.command_running,
            "lastExitCode": self.meta.last_exit_code,
            "commandDoneSeq": self.meta.command_done_seq,
            "bellSeq": self.meta.bell_seq,
        })
    }
}

enum Content {
    Live(Box<Live>),
    Settled(Box<Display>),
}
struct Live {
    screen: Screen,
    decoder: Decoder,
    initial_size: Option<TerminalSize>,
    status: Status,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Live,
    Closed,
    Unavailable,
}
impl Status {
    fn name(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Closed => "closed",
            Self::Unavailable => "unavailable",
        }
    }
}
impl Live {
    fn new(size: TerminalSize) -> Self {
        Self {
            screen: Screen::new(size),
            decoder: Decoder::default(),
            initial_size: None,
            status: Status::Live,
        }
    }
    fn geometry(&mut self, initial: TerminalSize, size: TerminalSize) -> Result<(), String> {
        if let Some(previous) = self.initial_size {
            if initial != previous {
                return Err("Terminal stream changed its original geometry; reset it first".into());
            }
        } else {
            // The original stream, rather than a presentation's provisional size,
            // supplies the geometry from which every retained record is replayed.
            self.screen = Screen::new(initial);
            self.initial_size = Some(initial);
        }
        if self.screen.size() != size {
            self.screen
                .resize(size)
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }
    fn write(&mut self, bytes: &[u8], eof: bool) -> Result<(), String> {
        let text = self.decoder.decode(bytes, eof);
        // The original Host parser owns replies to DA/CPR and other PTY queries.
        // A viewing client's emulator must never send its own generated replies.
        self.screen
            .write(&text)
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
}

#[class]
impl TerminalGrid {
    pub fn new(size: JsonValue) -> Result<Self, String> {
        let size: TerminalSize = serde_json::from_value(size).map_err(|error| error.to_string())?;
        Ok(Self {
            content: Content::Live(Box::new(Live::new(size))),
            after: 0,
            transfer: None,
            osc: OscScanner::default(),
            meta: OscMetadata::default(),
            rev: 0,
        })
    }

    /// Begin replaying a different original stream from sequence zero.
    pub fn reset(&mut self, size: JsonValue) -> Result<(), String> {
        let next_rev = self.rev.wrapping_add(1);
        *self = Self::new(size)?;
        self.rev = next_rev;
        Ok(())
    }

    /// Clear local display and scrollback history.
    pub fn clear(&mut self) {
        self.clear_local();
    }

    /// Apply the unwrapped original watchOutput event; duplicates never repeat text.
    pub fn apply(&mut self, event: JsonValue) -> Result<JsonValue, String> {
        let event: Output = serde_json::from_value(event).map_err(|error| error.to_string())?;
        if self.transfer.is_some() {
            return Err("A retained terminal display is being received".into());
        }
        let current_status = match &self.content {
            Content::Live(live) => live.status,
            Content::Settled(_) => {
                return Err(
                    "A retained display is not a parser checkpoint; reset before raw replay".into(),
                );
            }
        };
        let terminal_duplicate = match (&event, current_status) {
            (Output::Closed { after, .. }, Status::Closed) => *after == self.after,
            (Output::Unavailable { .. }, Status::Unavailable) => true,
            _ => false,
        };
        if terminal_duplicate {
            return Ok(self.apply_response(current_status));
        }
        if current_status != Status::Live {
            return Err("Terminal output ended; reset before starting another stream".into());
        }
        let closed = matches!(&event, Output::Closed { .. });
        match event {
            Output::Data {
                sequence,
                size,
                initial_size,
                data_base64,
            } => {
                validate_sequence(sequence, false)?;
                if sequence > self.after {
                    let bytes = STANDARD
                        .decode(data_base64)
                        .map_err(|_| "Invalid terminal output base64")?;
                    if bytes.is_empty() {
                        return Err("Empty terminal Data event".into());
                    }
                    if let Content::Live(live) = &mut self.content {
                        live.geometry(initial_size, size)?;
                    }
                    self.apply_osc_bytes(&bytes)?;
                    self.after = sequence;
                    self.rev = self.rev.wrapping_add(1);
                }
            }
            Output::Resize {
                sequence,
                size,
                initial_size,
            } => {
                validate_sequence(sequence, false)?;
                if sequence > self.after {
                    if let Content::Live(live) = &mut self.content {
                        live.geometry(initial_size, size)?;
                    }
                    self.after = sequence;
                    self.rev = self.rev.wrapping_add(1);
                }
            }
            Output::Pending {
                after,
                size,
                initial_size,
            }
            | Output::Closed {
                after,
                size,
                initial_size,
            } => {
                validate_sequence(after, true)?;
                if after != self.after {
                    return Err("Terminal output cursor does not match the applied stream".into());
                }
                if let Content::Live(live) = &mut self.content {
                    live.geometry(initial_size, size)?;
                    if closed {
                        live.write(&[], true)?;
                        live.status = Status::Closed;
                    }
                }
                self.rev = self.rev.wrapping_add(1);
            }
            Output::Unavailable { .. } => {
                if let Content::Live(live) = &mut self.content {
                    live.status = Status::Unavailable;
                }
            }
        }
        let status = match &self.content {
            Content::Live(live) => live.status,
            Content::Settled(_) => Status::Closed,
        };
        Ok(self.apply_response(status))
    }

    /// Receive the original readDisplay parts privately. Only a complete End
    /// replaces the old view. An installed display cannot resume raw parsing.
    pub fn display_part(&mut self, part: JsonValue) -> Result<bool, String> {
        let part: Part = match serde_json::from_value(part) {
            Ok(part) => part,
            Err(error) => {
                self.transfer = None;
                return Err(error.to_string());
            }
        };
        let result = match part {
            Part::Begin {
                metadata,
                scrollback_rows,
                last_alternate_size,
                ..
            } => {
                self.transfer = None;
                Assembly::begin(metadata, scrollback_rows, last_alternate_size).map(|assembly| {
                    self.transfer = Some(assembly);
                    false
                })
            }
            Part::Rows { parts } => self
                .transfer
                .as_mut()
                .ok_or("Terminal rows arrived without Begin")
                .and_then(|assembly| assembly.rows(parts))
                .map(|()| false),
            Part::End => self
                .transfer
                .take()
                .ok_or("Terminal End arrived without Begin")
                .and_then(Assembly::finish)
                .map(|display| {
                    self.content = Content::Settled(Box::new(display));
                    self.meta.clear_positions();
                    self.rev = self.rev.wrapping_add(1);
                    true
                }),
        };
        if result.is_err() {
            self.transfer = None;
        }
        result.map_err(str::to_owned)
    }

    /// Cancel an unfinished retained transfer without replacing the current view.
    pub fn discard_display(&mut self) {
        self.transfer = None;
    }
}

fn validate_sequence(value: u64, zero: bool) -> Result<(), String> {
    if value > 9_007_199_254_740_991 || (!zero && value == 0) {
        return Err("Invalid terminal output sequence".into());
    }
    Ok(())
}

/// Keep at most the incomplete UTF-8 suffix between original native records.
/// Malformed bytes and incomplete EOF use replacement, matching the Host decoder.
#[derive(Default)]
struct Decoder {
    pending: Vec<u8>,
}
impl Decoder {
    fn decode(&mut self, bytes: &[u8], eof: bool) -> String {
        self.pending.extend_from_slice(bytes);
        let mut text = String::new();
        let mut consumed = 0;
        while consumed < self.pending.len() {
            match std::str::from_utf8(&self.pending[consumed..]) {
                Ok(valid) => {
                    text.push_str(valid);
                    consumed = self.pending.len();
                }
                Err(error) => {
                    let end = consumed + error.valid_up_to();
                    text.push_str(std::str::from_utf8(&self.pending[consumed..end]).unwrap());
                    consumed = end;
                    match error.error_len() {
                        Some(length) => {
                            text.push('\u{fffd}');
                            consumed += length;
                        }
                        None if eof => {
                            text.push('\u{fffd}');
                            consumed = self.pending.len();
                        }
                        None => break,
                    }
                }
            }
        }
        self.pending.drain(..consumed);
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COLS: u16 = 1024;
    const ROWS: usize = 4;
    const PROMPT: &[u8] = b"\x1b]133;A\x07";

    fn send(grid: &mut TerminalGrid, bytes: &[u8]) {
        let size = json!({"cols": COLS, "rows": ROWS});
        grid.apply(json!({
            "kind": "data",
            "sequence": grid.after + 1,
            "size": size,
            "initialSize": size,
            "dataBase64": STANDARD.encode(bytes),
        }))
        .unwrap();
    }

    fn near_cap() -> TerminalGrid {
        let mut grid = TerminalGrid::new(json!({"cols": COLS, "rows": ROWS})).unwrap();
        let cap = maka_plugin_core::terminal::history_rows(COLS);
        send(&mut grid, PROMPT);
        send(&mut grid, &[b'\n'; ROWS - 1]);
        send(&mut grid, &vec![b'\n'; cap - 1]);
        send(&mut grid, PROMPT);
        assert_eq!(grid.view().history_size(), cap - 1);
        assert_eq!(grid.prompt_lines().len(), 2);
        grid
    }

    #[test]
    fn prompt_lines_follow_history_evictions_at_and_across_the_cap() {
        let mut grid = near_cap();
        let last = grid.prompt_lines()[1];
        send(&mut grid, b"\n");
        assert_eq!(grid.prompt_lines(), &[0, last]);
        send(&mut grid, b"\n");
        assert_eq!(grid.prompt_lines(), &[last - 1]);
        send(&mut grid, b"\n\n\n");
        assert_eq!(grid.prompt_lines(), &[last - 4]);

        let mut grid = near_cap();
        send(&mut grid, b"\n\n\n");
        assert_eq!(grid.prompt_lines(), &[last - 2]);

        let mut grid = near_cap();
        send(&mut grid, b"\x1b[H\n\n");
        assert_eq!(grid.prompt_lines(), &[0, last]);
        send(&mut grid, b"\n\n\n");
        assert_eq!(grid.prompt_lines(), &[last - 1]);
    }

    #[test]
    fn prompt_lines_ignore_alternate_output_and_track_wraps_and_scroll_regions() {
        let mut grid = near_cap();
        let last = grid.prompt_lines()[1];
        send(&mut grid, b"\x1b[?1049h\n\n\n\n\n\x1b[?1049l");
        assert_eq!(grid.prompt_lines(), &[0, last]);
        send(&mut grid, b"\x1b[2;4r\x1b[4;1H\n\n\n\x1b[r\x1b[4;1H");
        assert_eq!(grid.prompt_lines(), &[0, last]);
        send(&mut grid, &vec![b'x'; usize::from(COLS) * 2 + 1]);
        assert_eq!(grid.prompt_lines(), &[last - 1]);
        send(&mut grid, b"\x1b[2S");
        assert_eq!(grid.prompt_lines(), &[last - 3]);
        send(&mut grid, b"x\x1b[2J");
        assert_eq!(grid.prompt_lines(), &[last - 3 - ROWS]);
    }

    #[test]
    fn prompt_lines_do_not_survive_scrollback_clear_or_terminal_reset() {
        let mut grid = near_cap();
        send(&mut grid, b"\x1b[3J\n\n");
        assert!(grid.prompt_lines().is_empty());
        send(&mut grid, PROMPT);
        assert_eq!(grid.prompt_lines().len(), 1);
        send(&mut grid, b"\x1bc");
        assert!(grid.prompt_lines().is_empty());
    }
}
