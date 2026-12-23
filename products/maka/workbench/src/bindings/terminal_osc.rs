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

//! Streaming OSC 0/2/7/8/133 and Bell scanner over raw PTY bytes.

const MAX_OSC_PAYLOAD: usize = 8 * 1024;
const MAX_PROMPT_LINES: usize = 512;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum OscEvent {
    Title(String),
    Cwd(String),
    Hyperlink(Option<String>),
    PromptStart,
    PromptEnd,
    CommandStart,
    CommandEnd(Option<i32>),
    Bell,
}

#[derive(Clone, Debug, Default)]
pub(super) struct OscMetadata {
    pub title: String,
    pub cwd: String,
    pub command_running: bool,
    pub last_exit_code: Option<i32>,
    pub command_done_seq: u64,
    pub bell_seq: u64,
    pub prompt_lines: Vec<usize>,
}

impl OscMetadata {
    pub(super) fn clear_positions(&mut self) {
        self.prompt_lines.clear();
    }

    pub(super) fn record_prompt(&mut self, abs_line: usize) {
        if self.prompt_lines.last().copied() != Some(abs_line) {
            self.prompt_lines.push(abs_line);
            if self.prompt_lines.len() > MAX_PROMPT_LINES {
                let excess = self.prompt_lines.len() - MAX_PROMPT_LINES;
                self.prompt_lines.drain(..excess);
            }
        }
    }

    pub(super) fn shift_lines(&mut self, dropped: usize) {
        if dropped == 0 {
            return;
        }
        self.prompt_lines.retain_mut(|line| {
            if *line < dropped {
                false
            } else {
                *line -= dropped;
                true
            }
        });
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum State {
    #[default]
    Ground,
    Esc,
    Osc,
    OscEsc,
    OscOverflow,
    OscOverflowEsc,
}

#[derive(Default)]
pub(super) struct OscScanner {
    state: State,
    buf: Vec<u8>,
}

impl OscScanner {
    /// Scan `bytes`, invoking `on_segment(slice, maybe_event)` so callers can
    /// advance the terminal screen up to each OSC boundary before sampling cursor
    /// coordinates for OSC 8 / OSC 133.
    pub(super) fn scan_segments(
        &mut self,
        bytes: &[u8],
        mut on_segment: impl FnMut(&[u8], Option<OscEvent>),
    ) {
        let mut seg_start = 0usize;
        for (i, &b) in bytes.iter().enumerate() {
            match self.state {
                State::Ground => match b {
                    0x1b => self.state = State::Esc,
                    0x07 => {
                        on_segment(&bytes[seg_start..=i], Some(OscEvent::Bell));
                        seg_start = i + 1;
                    }
                    _ => {}
                },
                State::Esc => match b {
                    b']' => {
                        self.state = State::Osc;
                        self.buf.clear();
                    }
                    0x1b => {}
                    _ => self.state = State::Ground,
                },
                State::Osc => match b {
                    0x07 => {
                        self.state = State::Ground;
                        let event = parse_osc(&self.buf);
                        self.buf.clear();
                        if event.is_some() {
                            on_segment(&bytes[seg_start..=i], event);
                            seg_start = i + 1;
                        }
                    }
                    0x1b => self.state = State::OscEsc,
                    _ => {
                        if self.buf.len() < MAX_OSC_PAYLOAD {
                            self.buf.push(b);
                        } else {
                            self.buf.clear();
                            self.state = State::OscOverflow;
                        }
                    }
                },
                State::OscEsc => match b {
                    b'\\' => {
                        self.state = State::Ground;
                        let event = parse_osc(&self.buf);
                        self.buf.clear();
                        if event.is_some() {
                            on_segment(&bytes[seg_start..=i], event);
                            seg_start = i + 1;
                        }
                    }
                    b']' => {
                        self.state = State::Osc;
                        self.buf.clear();
                    }
                    0x1b => {}
                    _ => {
                        self.buf.clear();
                        self.state = State::Ground;
                    }
                },
                State::OscOverflow => match b {
                    0x07 => self.state = State::Ground,
                    0x1b => self.state = State::OscOverflowEsc,
                    _ => {}
                },
                State::OscOverflowEsc => match b {
                    b'\\' => self.state = State::Ground,
                    b']' => {
                        self.state = State::Osc;
                        self.buf.clear();
                    }
                    0x1b => {}
                    _ => self.state = State::OscOverflow,
                },
            }
        }
        if seg_start < bytes.len() {
            on_segment(&bytes[seg_start..], None);
        }
    }
}

fn parse_osc(payload: &[u8]) -> Option<OscEvent> {
    let text = std::str::from_utf8(payload).ok()?;
    let (code, rest) = text.split_once(';')?;
    match code {
        "0" | "2" => Some(OscEvent::Title(rest.trim().to_owned())),
        "7" => parse_osc7_cwd(rest).map(OscEvent::Cwd),
        "9" => parse_osc9_cwd(rest).map(OscEvent::Cwd),
        "8" => {
            let (_params, uri) = rest.split_once(';')?;
            let uri = uri.trim();
            if uri.is_empty() || !is_allowed_osc8_uri(uri) {
                // Both an explicit close and an unsafe scheme close any active hyperlink.
                Some(OscEvent::Hyperlink(None))
            } else {
                Some(OscEvent::Hyperlink(Some(uri.to_owned())))
            }
        }
        "133" => parse_osc133(rest),
        _ => None,
    }
}

pub(super) fn is_allowed_osc8_uri(uri: &str) -> bool {
    let lower = uri.to_ascii_lowercase();
    lower.starts_with("https://")
        || lower.starts_with("http://")
        || lower.starts_with("file://")
        || lower.starts_with("mailto:")
}

fn parse_osc133(rest: &str) -> Option<OscEvent> {
    let mut parts = rest.split(';');
    let kind = parts.next()?.trim();
    match kind {
        "A" => Some(OscEvent::PromptStart),
        "B" => Some(OscEvent::PromptEnd),
        "C" => Some(OscEvent::CommandStart),
        "D" => {
            let code = parts.next().and_then(|s| s.trim().parse::<i32>().ok());
            Some(OscEvent::CommandEnd(code))
        }
        _ => None,
    }
}

fn parse_osc9_cwd(rest: &str) -> Option<String> {
    let (subcode, path) = rest.split_once(';')?;
    if subcode.trim() != "9" {
        return None;
    }
    let trimmed = path.trim();
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(trimmed)
        .trim();
    if unquoted.is_empty() {
        return None;
    }
    Some(unquoted.to_owned())
}

fn parse_osc7_cwd(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let prefix = trimmed.get(..7)?;
    if !prefix.eq_ignore_ascii_case("file://") {
        return None;
    }
    let without_scheme = &trimmed[7..];
    // Handle direct Windows drive form `file://C:/...` or `file://C:\...` emitted by some
    // Windows shells/prompts where the drive letter follows `file://` without a host segment.
    let bytes = without_scheme.as_bytes();
    let path_part = if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\')
    {
        without_scheme
    } else {
        let sep = without_scheme.find(['/', '\\'])?;
        &without_scheme[sep..]
    };
    let decoded = percent_decode(path_part)?;
    if decoded.is_empty() {
        return None;
    }
    // Windows drive paths in file:///C:/... or file://host/C:\... have a leading separator before C:.
    let decoded_bytes = decoded.as_bytes();
    if decoded_bytes.len() >= 3
        && matches!(decoded_bytes[0], b'/' | b'\\')
        && decoded_bytes[1].is_ascii_alphabetic()
        && decoded_bytes[2] == b':'
    {
        Some(decoded[1..].to_owned())
    } else {
        Some(decoded)
    }
}

fn percent_decode(input: &str) -> Option<String> {
    let mut out = Vec::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).ok()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect(chunks: &[&[u8]]) -> Vec<OscEvent> {
        let mut scanner = OscScanner::default();
        let mut events = Vec::new();
        for chunk in chunks {
            scanner.scan_segments(chunk, |_, ev| {
                if let Some(ev) = ev {
                    events.push(ev);
                }
            });
        }
        events
    }

    #[test]
    fn parses_title_cwd_links_shell_integration_and_bell() {
        let stream = concat!(
            "\x1b]0;cargo test\x07",
            "\x1b]7;file://MacBook.local/Users/m4n5ter/my%20repo\x1b\\",
            "\x1b]133;A\x07$ \x1b]133;B\x07ls\r\n",
            "\x1b]133;C\x07",
            "\x1b]8;id=1;https://example.com/docs\x07docs\x1b]8;;\x07\r\n",
            "\x1b]133;D;0\x07",
            "\x07"
        );
        let events = collect(&[stream.as_bytes()]);
        assert_eq!(
            events,
            vec![
                OscEvent::Title("cargo test".into()),
                OscEvent::Cwd("/Users/m4n5ter/my repo".into()),
                OscEvent::PromptStart,
                OscEvent::PromptEnd,
                OscEvent::CommandStart,
                OscEvent::Hyperlink(Some("https://example.com/docs".into())),
                OscEvent::Hyperlink(None),
                OscEvent::CommandEnd(Some(0)),
                OscEvent::Bell,
            ]
        );
    }

    #[test]
    fn handles_chunk_boundaries_and_overflow_without_dropping_following_osc() {
        let mut big = b"\x1b]0;".to_vec();
        big.resize(MAX_OSC_PAYLOAD + 64, b'x');
        big.push(0x07);
        big.extend_from_slice(b"\x1b]2;after");
        let events = collect(&[&big, b" split\x1b", b"\\\x1b]133;D;42\x07"]);
        assert_eq!(
            events,
            vec![
                OscEvent::Title("after split".into()),
                OscEvent::CommandEnd(Some(42)),
            ]
        );
    }

    #[test]
    fn decodes_windows_osc7_drive_path_and_rejects_javascript_osc8() {
        let events = collect(&[
            b"\x1b]7;file:///C:/Users/dev/maka\x07",
            b"\x1b]7;File://C:/Users/dev/my%20repo\x07",
            b"\x1b]7;file://C:\\Users\\dev\\maka\x07",
            b"\x1b]9;9;C:\\Users\\dev\\maka\x1b\\",
            b"\x1b]9;9;\"C:\\Users\\dev\\my repo\"\x07",
            b"\x1b]9;4;1;50\x07",
            b"\x1b]9;9;\x07",
            b"\x1b]8;;javascript:alert(1)\x07bad\x1b]8;;\x07",
        ]);
        assert_eq!(
            events,
            vec![
                OscEvent::Cwd("C:/Users/dev/maka".into()),
                OscEvent::Cwd("C:/Users/dev/my repo".into()),
                OscEvent::Cwd("C:\\Users\\dev\\maka".into()),
                OscEvent::Cwd("C:\\Users\\dev\\maka".into()),
                OscEvent::Cwd("C:\\Users\\dev\\my repo".into()),
                OscEvent::Hyperlink(None),
                OscEvent::Hyperlink(None),
            ]
        );
    }
}
