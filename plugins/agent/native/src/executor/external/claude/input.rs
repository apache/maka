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

//! Native screen-reader input. Terminal observations acknowledge input, never model completion.
use super::*;
use std::time::Duration;
use tokio::{
    io::{AsyncWrite, AsyncWriteExt},
    sync::watch,
};

#[derive(Clone, Default)]
pub(super) struct Screen {
    end: u64,
    bytes: Vec<u8>,
}
impl Screen {
    fn push_byte(&mut self, byte: u8) {
        self.bytes.push(byte);
        self.end += 1;
    }
    fn end_line(&mut self) {
        if !self.bytes.is_empty() && !self.bytes.ends_with(b"\n") {
            self.push_byte(b'\n');
        }
    }
    fn after(&self, mark: u64) -> String {
        let start = self.end - self.bytes.len() as u64;
        let at = mark.saturating_sub(start).min(self.bytes.len() as u64) as usize;
        String::from_utf8_lossy(&self.bytes[at..]).into_owned()
    }
}
#[derive(Default)]
enum Escape {
    #[default]
    Text,
    Start,
    Csi {
        first: Option<u16>,
        second: Option<u16>,
        sep_count: u8,
        /// Sequence has private markers (`0x3c..=0x3f`), colon subparameters (`:`),
        /// or intermediate bytes (`0x20..=0x2f`) and must be consumed silently.
        ignored: bool,
    },
    Osc,
    OscEnd,
}
#[derive(Default)]
pub(super) struct Decoder {
    escape: Escape,
    /// Rows between the cursor and the row the observation ends on. Claude moves
    /// up either to erase and redraw its last rows, or to add to a row it drew
    /// earlier and come back; the observation is linear and keeps only the redraw.
    above: u16,
    /// Last explicit 1-based terminal row observed from cursor-positioning CSI
    /// sequences (emitted by Windows ConPTY instead of raw `\n` between rows).
    row: Option<u16>,
}
impl Decoder {
    pub fn push(&mut self, screen: &mut Screen, bytes: &[u8]) {
        for &byte in bytes {
            match self.escape {
                Escape::Text => match byte {
                    27 => self.escape = Escape::Start,
                    b'\r' => {}
                    b'\n' => {
                        if let Some(r) = self.row {
                            self.row = Some(r.saturating_add(1));
                        }
                        if self.above > 0 {
                            self.above -= 1;
                        } else {
                            screen.push_byte(b'\n');
                        }
                    }
                    b'\t' | 32..=255 if self.above == 0 => screen.push_byte(byte),
                    _ => {}
                },
                Escape::Start => {
                    self.escape = match byte {
                        b'[' => Escape::Csi {
                            first: None,
                            second: None,
                            sep_count: 0,
                            ignored: false,
                        },
                        b']' => Escape::Osc,
                        _ => Escape::Text,
                    }
                }
                Escape::Csi {
                    mut first,
                    mut second,
                    mut sep_count,
                    mut ignored,
                } => {
                    if byte.is_ascii_digit() {
                        if !ignored {
                            let digit = u16::from(byte - b'0');
                            match sep_count {
                                0 => {
                                    first = Some(
                                        first.unwrap_or(0).saturating_mul(10).saturating_add(digit),
                                    );
                                }
                                1 => {
                                    second = Some(
                                        second
                                            .unwrap_or(0)
                                            .saturating_mul(10)
                                            .saturating_add(digit),
                                    );
                                }
                                _ => {}
                            }
                        }
                        self.escape = Escape::Csi {
                            first,
                            second,
                            sep_count,
                            ignored,
                        };
                    } else if byte == b';' {
                        sep_count = sep_count.saturating_add(1);
                        self.escape = Escape::Csi {
                            first,
                            second,
                            sep_count,
                            ignored,
                        };
                    } else if byte == b':'
                        || (0x3c..=0x3f).contains(&byte)
                        || (0x20..=0x2f).contains(&byte)
                    {
                        // Private parameter markers, ECMA-48 colon subparameters (e.g.
                        // `CSI 38:2::r:g:b m`), and intermediate bytes (e.g. `CSI 2 q` /
                        // `CSI 1 A`) must be consumed through the final byte without
                        // invoking standard cursor/erase handlers.
                        ignored = true;
                        self.escape = Escape::Csi {
                            first,
                            second,
                            sep_count,
                            ignored,
                        };
                    } else if (0x40..=0x7e).contains(&byte) {
                        if !ignored {
                            match (byte, first, second, sep_count) {
                                (b'A', count, _, 0) => {
                                    let n = count.unwrap_or(1).max(1);
                                    self.above = self.above.saturating_add(n);
                                    if let Some(r) = self.row {
                                        self.row = Some(r.saturating_sub(n).max(1));
                                    }
                                }
                                (b'B', count, _, 0) => {
                                    let n = count.unwrap_or(1).max(1);
                                    if n > self.above {
                                        screen.end_line();
                                    }
                                    self.above = self.above.saturating_sub(n);
                                    if let Some(r) = self.row {
                                        self.row = Some(r.saturating_add(n));
                                    }
                                }
                                (b'E', count, _, 0) => {
                                    let n = count.unwrap_or(1).max(1);
                                    self.above = self.above.saturating_sub(n);
                                    if self.above == 0 {
                                        screen.end_line();
                                    }
                                    if let Some(r) = self.row {
                                        self.row = Some(r.saturating_add(n));
                                    }
                                }
                                (b'F', count, _, 0) => {
                                    let n = count.unwrap_or(1).max(1);
                                    self.above = self.above.saturating_add(n);
                                    if let Some(r) = self.row {
                                        self.row = Some(r.saturating_sub(n).max(1));
                                    }
                                }
                                // ConPTY also uses `CSI G` / `CSI 1G` (CHA) to restart the current
                                // row from column 1 during redraws.
                                (b'G', col_param, _, 0) => {
                                    if self.above == 0 && col_param.unwrap_or(1).max(1) == 1 {
                                        screen.end_line();
                                    }
                                }
                                // Windows ConPTY positions rows with CUP/HVP (`CSI row;col H`/`f`)
                                // rather than emitting raw `\n` bytes between rows. Break the line
                                // when changing rows or restarting the same row at column 1, while
                                // preserving same-row inline cursor updates (`col > 1`).
                                (b'H' | b'f', row_param, col_param, 0 | 1) => {
                                    let row = row_param.unwrap_or(1).max(1);
                                    let col = col_param.unwrap_or(1).max(1);
                                    self.above = 0;
                                    if self.row != Some(row) || col == 1 {
                                        screen.end_line();
                                    }
                                    self.row = Some(row);
                                }
                                (b'd', row_param, _, 0) => {
                                    let row = row_param.unwrap_or(1).max(1);
                                    self.above = 0;
                                    if self.row != Some(row) {
                                        screen.end_line();
                                    }
                                    self.row = Some(row);
                                }
                                // Full-line (2K) and forward/full-screen (J/0J/2J/3J) erases start a
                                // redraw; partial in-place erases (K/0K/1K/1J) leave rows below intact.
                                (b'K', Some(2), _, 0) | (b'J', None | Some(0 | 2 | 3), _, 0) => {
                                    self.above = 0;
                                    screen.end_line();
                                }
                                _ => {}
                            }
                        }
                        self.escape = Escape::Text;
                    } else {
                        self.escape = Escape::Text;
                    }
                }
                Escape::Osc => match byte {
                    7 => self.escape = Escape::Text,
                    27 => self.escape = Escape::OscEnd,
                    _ => {}
                },
                Escape::OscEnd => {
                    self.escape = if byte == b'\\' {
                        Escape::Text
                    } else {
                        Escape::Osc
                    }
                }
            }
        }
        // Only a rolling terminal observation, not a prompt, attachment, or transcript limit.
        // One MiB is hundreds of screens at this PTY's 120×40 viewport.
        if screen.bytes.len() > 1024 * 1024 {
            screen.bytes.drain(..screen.bytes.len() - 1024 * 1024);
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TrustScreenProblem {
    UnknownHeading,
    MissingPath,
    MissingSelector,
    UnexpectedSelector,
    ConflictingPaths,
}

impl TrustScreenProblem {
    fn detail(self) -> &'static str {
        match self {
            Self::UnknownHeading => "no documented folder-trust heading",
            Self::MissingPath => "missing workspace path line",
            Self::MissingSelector => "missing path selector",
            Self::UnexpectedSelector => "unexpected path selector",
            Self::ConflictingPaths => "conflicting workspace paths",
        }
    }
}

fn selector_path(line: &str) -> Option<&str> {
    let rest = line.strip_prefix('>').or_else(|| line.strip_prefix('❯'))?;
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let path = rest.trim();
    (!path.is_empty()).then_some(path)
}

/// Path on Claude's folder-trust screen. Only the two documented layouts are
/// recognized, and conflicting or malformed candidates fail closed so the
/// screen is never answered automatically on a guess.
fn trust_screen_path(text: &str) -> Result<&str, TrustScreenProblem> {
    let mut candidates = Vec::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let heading = line.trim_start();
        let selector = match heading.trim_end() {
            "Permission Required: Accessing workspace:" => false,
            "Permission Required: Trust this folder?" => true,
            _ => continue,
        };
        let line = lines
            .find(|line| !line.trim().is_empty())
            .ok_or(TrustScreenProblem::MissingPath)?
            .trim();
        if line.starts_with("Permission Required:") {
            return Err(TrustScreenProblem::MissingPath);
        }
        let path = if selector {
            selector_path(line).ok_or(TrustScreenProblem::MissingSelector)?
        } else if line.starts_with('>') || line.starts_with('❯') {
            return Err(TrustScreenProblem::UnexpectedSelector);
        } else {
            line
        };
        candidates.push(path);
    }
    let Some(first) = candidates.first().copied() else {
        return Err(TrustScreenProblem::UnknownHeading);
    };
    if candidates.iter().any(|path| *path != first) {
        return Err(TrustScreenProblem::ConflictingPaths);
    }
    Ok(first)
}

pub(super) fn text(prompt: &str) -> String {
    let mut out = String::with_capacity(prompt.len());
    let mut chars = prompt.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push('\n');
            }
            '\n' | '\t' => out.push(c),
            c if c.is_control() => {
                use std::fmt::Write;
                write!(out, "\\u{{{:x}}}", c as u32).expect("write to String");
            }
            c => out.push(c),
        }
    }
    out
}
pub(super) async fn write(io: &mut (impl AsyncWrite + Unpin), bytes: &[u8]) -> Result<(), Error> {
    io.write_all(bytes)
        .await
        .map_err(|error| Error::Provider(format!("Claude PTY input failed: {error}")))?;
    io.flush()
        .await
        .map_err(|error| Error::Provider(format!("Claude PTY input flush failed: {error}")))
}
async fn paste(io: &mut (impl AsyncWrite + Unpin), text: &str) -> Result<(), Error> {
    write(io, b"\x1b[200~").await?;
    write(io, text.as_bytes()).await?;
    write(io, b"\x1b[201~").await
}
async fn changed(screen: &mut watch::Receiver<Screen>) -> Result<(), Error> {
    screen
        .changed()
        .await
        .map_err(|_| Error::Provider("Claude closed before interactive input was accepted".into()))
}
enum Startup<'a> {
    Wait,
    Ready,
    Answer(&'a [u8]),
}
fn startup<'a>(text: &str, cwd: &str) -> Result<Startup<'a>, Error> {
    let lower = text.to_lowercase();
    if lower.contains("select login method") || lower.contains("log in with your claude account") {
        return Err(Error::Invalid("Claude native login is required".into()));
    }
    if lower.contains("yes, i trust this folder") && lower.contains("enter y/n:") {
        let shown = trust_screen_path(text).map_err(|problem| {
            Error::Invalid(format!(
                "Claude folder-trust screen not recognized: {}",
                problem.detail()
            ))
        })?;
        if !same_workspace_path(shown, cwd) {
            return Err(Error::Invalid(
                "Claude requested trust outside this invocation's workspace".into(),
            ));
        }
        return Ok(Startup::Answer(b"y\r"));
    }
    // Claude Code 2.1.352's theme picker requires a numbered choice before Enter;
    // option 1 is the current theme, while bare Enter draws "Nothing was chosen".
    if (lower.contains("choose the text style") || lower.contains("nothing was chosen"))
        && lower.contains("select with numbers")
        && lower.contains("enter to submit")
    {
        return Ok(Startup::Answer(b"1\r"));
    }
    if lower.contains("choose the text style") && lower.contains("enter") {
        return Ok(Startup::Answer(b"\r"));
    }
    if lower.contains("security notes:") && lower.contains("press enter") {
        return Ok(Startup::Answer(b"\r"));
    }
    if lower.contains("terminal setup?") && lower.contains("esc to skip") {
        return Ok(Startup::Answer(b"\x1b"));
    }
    // Claude Code 2.1.352 asks whether to use the ANTHROPIC_API_KEY from the launch environment.
    if lower.contains("detected a custom api key")
        && lower.contains("do you want to use this api key")
        && lower.contains("y. yes")
        && lower.contains("enter y/n:")
    {
        return Ok(Startup::Answer(b"y\r"));
    }
    if lower.contains("bypass permissions mode") && lower.contains("yes, i accept") {
        // Native highest-permission mode was explicitly selected in the captured runtime configuration.
        if lower.contains("y. yes, i accept") && lower.contains("enter y/n:") {
            return Ok(Startup::Answer(b"y\r"));
        }
        if lower.contains("2. yes, i accept") && lower.contains("enter") {
            return Ok(Startup::Answer(b"2\r"));
        }
    }
    if text.lines().last().is_some_and(|line| line.trim() == "$") {
        return Ok(Startup::Ready);
    }
    Ok(Startup::Wait)
}
/// Claude Code 2.1.352 discards keys typed right after a confirm dialog draws;
/// answer only once the screen has been quiet this long, and never wait longer
/// than `SETTLE_LIMIT` on a still-changing screen.
const SETTLE: Duration = Duration::from_millis(200);
const SETTLE_LIMIT: Duration = Duration::from_secs(2);
async fn settle(screen: &mut watch::Receiver<Screen>) -> Result<(), Error> {
    let deadline = tokio::time::Instant::now() + SETTLE_LIMIT;
    loop {
        let Some(remaining) = deadline.checked_duration_since(tokio::time::Instant::now()) else {
            return Ok(());
        };
        match tokio::time::timeout(SETTLE.min(remaining), changed(screen)).await {
            Err(_) => return Ok(()),
            Ok(result) => result?,
        }
    }
}
async fn await_ready(
    io: &mut (impl AsyncWrite + Unpin),
    screen: &mut watch::Receiver<Screen>,
    cwd: &str,
) -> Result<(), Error> {
    let mut mark = 0;
    loop {
        let text = screen.borrow().after(mark);
        match startup(&text, cwd)? {
            Startup::Ready => return Ok(()),
            Startup::Answer(key) => {
                settle(screen).await?;
                let (text, end) = {
                    let s = screen.borrow();
                    (s.after(mark), s.end)
                };
                match startup(&text, cwd)? {
                    Startup::Answer(settled) if settled == key => {
                        mark = end;
                        write(io, key).await?;
                    }
                    _ => continue,
                }
            }
            Startup::Wait => changed(screen).await?,
        }
    }
}
pub(super) async fn submit(
    io: &mut (impl AsyncWrite + Unpin),
    screen: &mut watch::Receiver<Screen>,
    cwd: &str,
    prompt: &str,
    images: &[Value],
    bridge: &mcp::Bridge,
    start: &mut Start,
) -> Result<Submitted, Error> {
    tokio::time::timeout(runtime::SETUP_TIMEOUT, await_ready(&mut *io, screen, cwd))
        .await
        .map_err(|_| {
            let screen = screen.borrow();
            let tail = screen.after(screen.end.saturating_sub(4096));
            Error::Provider(format!(
                "Claude interactive startup timed out. Recent terminal output:\n{}",
                tail.trim()
            ))
        })??;
    // The prompt can draw before MCP discovery ends.
    let discovery = bridge.discovery_attempt()?;
    tokio::time::timeout(runtime::SETUP_TIMEOUT, discovery.wait_discovered())
        .await
        .map_err(|_| Error::Provider("Claude Host MCP discovery timed out".into()))?;
    bridge.admit()?;
    send(io, screen, prompt, images, start).await
}

/// What `send` put into the composer: the image markers, then the prompt.
pub(super) struct Submitted {
    pub markers: String,
    pub prompt: String,
    pub images: usize,
}
// Enter keeps Claude's native busy-input semantics; it is not the send-now shortcut.
pub(super) async fn send(
    io: &mut (impl AsyncWrite + Unpin),
    screen: &mut watch::Receiver<Screen>,
    prompt: &str,
    images: &[Value],
    start: &mut Start,
) -> Result<Submitted, Error> {
    let mut markers = Vec::with_capacity(images.len());
    for (index, image) in images.iter().enumerate() {
        let path = runtime::string(image, "/path")?;
        let mark = screen.borrow().end;
        paste(io, path).await?;
        let accepted = async {
            loop {
                // AX redraws may repeat older labels. Use the latest label, never the
                // first match in scrollback, and require a new attachment in this composer.
                if let Some(marker) = image_marker(&screen.borrow().after(mark))
                    && !markers.iter().any(|seen| seen == &marker)
                {
                    return Ok::<_, Error>(marker);
                }
                changed(screen).await?;
            }
        };
        let marker = tokio::time::timeout(runtime::SETUP_TIMEOUT, accepted)
            .await
            .map_err(|_| Error::Provider(format!("Claude did not accept image {}", index + 1)))??;
        markers.push(marker);
    }
    let mark = screen.borrow().end;
    paste(io, prompt).await?;
    let echoed = async {
        loop {
            let observation = screen.borrow().after(mark);
            if shows(composer(&observation), prompt) {
                return Ok::<_, Error>(());
            }
            changed(screen).await?;
        }
    };
    let budget = runtime::SETUP_TIMEOUT + Duration::from_secs(prompt.len() as u64 / (32 * 1024));
    tokio::time::timeout(budget, echoed)
        .await
        .map_err(|_| Error::Provider("Claude did not acknowledge the pasted prompt".into()))??;
    *start = Start::Submitted;
    // Enter is sent only after every attachment and the text have been acknowledged.
    write(io, b"\r").await?;
    Ok(Submitted {
        markers: markers.join(" "),
        prompt: prompt.into(),
        images: images.len(),
    })
}

/// Whether the composer shows the pasted prompt. The terminal wraps a long line
/// wherever it reaches the last column, which in text without spaces is inside a
/// word, so only the characters that are not whitespace are compared.
fn shows(composer: &str, prompt: &str) -> bool {
    let visible = |text: &str| -> String { text.chars().filter(|c| !c.is_whitespace()).collect() };
    // Claude replaces large pastes by a numbered placeholder, preserving the actual text.
    composer.contains("[Pasted text") || visible(composer).contains(&visible(prompt))
}
fn image_marker(text: &str) -> Option<String> {
    // A complete AX prompt redraw supersedes any historical labels before it.
    let (_, after) = composer(text).rsplit_once("[Image #")?;
    let end = after.find(']')?;
    let number = &after[..end];
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(format!("[Image #{number}]"))
}
fn same_workspace_path(shown: &str, cwd: &str) -> bool {
    #[cfg(windows)]
    {
        let a = normalize_windows_workspace_path(shown);
        let b = normalize_windows_workspace_path(cwd);
        maka_sandbox::compare_paths(std::path::Path::new(&a), std::path::Path::new(&b)).is_eq()
    }
    #[cfg(not(windows))]
    {
        shown == cwd
    }
}

#[cfg(any(windows, test))]
fn normalize_windows_workspace_path(path: &str) -> String {
    let trimmed = path.trim();
    if let Some(rest) = trimmed.strip_prefix(r"\\?\") {
        let bytes = rest.as_bytes();
        let valid_drive = bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes[2] == b'\\'
            && !rest.contains('/');
        if valid_drive {
            return strip_windows_trailing_separators(rest.to_owned());
        }
        if bytes
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(br"UNC\"))
        {
            let tail = &rest[4..];
            if !tail.contains('/')
                && let Some((server, share_rest)) = tail.split_once('\\')
                && !server.is_empty()
                && !share_rest.is_empty()
                && !share_rest.starts_with('\\')
            {
                return strip_windows_trailing_separators(format!(r"\\{tail}"));
            }
        }
        // Keep malformed/device verbatim paths intact so they never alias a real workspace.
        return trimmed.to_owned();
    }
    strip_windows_trailing_separators(trimmed.replace('/', "\\"))
}

#[cfg(any(windows, test))]
fn strip_windows_trailing_separators(mut path: String) -> String {
    while path.len() > 3 && path.ends_with('\\') {
        path.pop();
    }
    path
}

fn composer(text: &str) -> &str {
    text.rsplit_once("\n$").map_or(text, |(_, latest)| latest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoder_handles_conpty_cup_vpa_cnl_cud_cha_and_ignores_colon_sgr_and_intermediates() {
        let mut decoder = Decoder::default();
        let mut screen = Screen::default();
        decoder.push(
            &mut screen,
            concat!(
                "\x1b[2J\x1b[1;1H\x1b[38:2::255:128:0mWelcome\x1b[4:3m\x1b[1 A\x1b[0m",
                "\x1b[3;1HPermission Required: Accessing workspace:",
                "\x1b[4;1HC:\\Users\\Alice\\Repo",
                "\x1b[6;1H\x1b[32mYes, I trust\x1b[6;13H this folder\x1b[0m",
                "\x1b[7dEnter y/n:",
            )
            .as_bytes(),
        );
        let text = screen.after(0);
        assert_eq!(
            text,
            "Welcome\nPermission Required: Accessing workspace:\nC:\\Users\\Alice\\Repo\nYes, I trust this folder\nEnter y/n:"
        );

        #[cfg(windows)]
        assert!(matches!(
            startup(&text, r"c:\users\alice\repo").unwrap(),
            Startup::Answer(b"y\r")
        ));
        assert!(startup(&text, r"C:\Users\Alice\Other").is_err());

        // ConPTY downward CUD (`CSI B`) past current row and CHA (`CSI 1G`) start fresh lines.
        let mark = screen.end;
        decoder.push(&mut screen, b"\x1b[9;1Hstatus\r\x1b[B$");
        assert!(matches!(
            startup(&screen.after(mark), r"C:\Users\Alice\Repo").unwrap(),
            Startup::Ready
        ));

        let prompt_mark = screen.end;
        decoder.push(&mut screen, b"\x1b[1G$ [Image #1] hello world");
        let obs = screen.after(prompt_mark);
        assert_eq!(image_marker(&obs).as_deref(), Some("[Image #1]"));
        assert!(shows(composer(&obs), "hello world"));

        // Unix CUU -> CUD return (`n <= above`) keeps skipping edited rows above without breaking lines.
        let mut unix_dec = Decoder::default();
        let mut unix_scr = Screen::default();
        unix_dec.push(&mut unix_scr, b"line1\nline2\x1b[1Aignored\x1b[1B tail");
        assert_eq!(unix_scr.after(0), "line1\nline2 tail");
    }

    #[test]
    fn startup_answers_both_claude_folder_trust_screen_layouts() {
        let cwd = if cfg!(windows) {
            r"C:\Users\Alice\Repo"
        } else {
            "/home/alice/repo"
        };
        let old = format!(
            "Permission Required: Accessing workspace:\n{cwd}\nQuick safety check: Is this a project you created or one you trust?\ny. Yes, I trust this folder\nn. No, exit\nEnter y/n:"
        );
        let new = format!(
            "Permission Required: Trust this folder?\n> {cwd}\nThis is your home folder, so Yes lasts for this session only.\nFiles here can run code without asking.\nLearn more: https://code.claude.com/docs/en/permissions\ny. Yes, I trust this folder\nn. No, exit\nEnter y/n:"
        );
        for screen in [old, new.clone(), new.replace("> ", "❯ ")] {
            assert!(matches!(
                startup(&screen, cwd).unwrap(),
                Startup::Answer(b"y\r")
            ));
        }

        let outside = format!(
            "Permission Required: Trust this folder?\n> {}elsewhere\ny. Yes, I trust this folder\nn. No, exit\nEnter y/n:",
            cwd
        );
        match startup(&outside, cwd) {
            Err(Error::Invalid(message)) => {
                assert_eq!(
                    message,
                    "Claude requested trust outside this invocation's workspace"
                );
            }
            _ => panic!("expected workspace-boundary error"),
        }

        let expect_not_recognized = |screen: &str, detail: &str| match startup(screen, cwd) {
            Err(Error::Invalid(message)) => {
                assert_eq!(
                    message,
                    format!("Claude folder-trust screen not recognized: {detail}")
                );
            }
            _ => panic!("expected unrecognized-screen error"),
        };

        let unknown_heading = format!(
            "Permission Required: Something else?\n> {cwd}\nSECRET-TERMINAL-CONTENT\ny. Yes, I trust this folder\nn. No, exit\nEnter y/n:"
        );
        expect_not_recognized(&unknown_heading, "no documented folder-trust heading");

        let suffixed_heading = format!(
            "Permission Required: Trust this folder? Extra\n> {cwd}\ny. Yes, I trust this folder\nn. No, exit\nEnter y/n:"
        );
        expect_not_recognized(&suffixed_heading, "no documented folder-trust heading");

        let bare_current = format!(
            "Permission Required: Trust this folder?\n{cwd}\ny. Yes, I trust this folder\nn. No, exit\nEnter y/n:"
        );
        expect_not_recognized(&bare_current, "missing path selector");

        let legacy_selector = format!(
            "Permission Required: Accessing workspace:\n> {cwd}\ny. Yes, I trust this folder\nn. No, exit\nEnter y/n:"
        );
        expect_not_recognized(&legacy_selector, "unexpected path selector");

        let conflicting = format!(
            "Permission Required: Accessing workspace:\n{cwd}\nPermission Required: Trust this folder?\n> {cwd}elsewhere\ny. Yes, I trust this folder\nn. No, exit\nEnter y/n:"
        );
        expect_not_recognized(&conflicting, "conflicting workspace paths");

        let missing_path = "Permission Required: Trust this folder?\nPermission Required: Other\ny. Yes, I trust this folder\nEnter y/n:";
        expect_not_recognized(missing_path, "missing workspace path line");

        let private_screen =
            "SECRET-TERMINAL-CONTENT\ny. Yes, I trust this folder\nn. No, exit\nEnter y/n:";
        match startup(private_screen, cwd) {
            Err(Error::Invalid(message)) => assert!(!message.contains("SECRET-TERMINAL-CONTENT")),
            _ => panic!("expected unrecognized-screen error"),
        }
    }

    #[test]
    fn windows_workspace_path_normalization_preserves_security_and_handles_valid_verbatim() {
        assert_eq!(
            normalize_windows_workspace_path(r"\\?\C:\Users\Alice\Repo\"),
            r"C:\Users\Alice\Repo"
        );
        assert_eq!(
            normalize_windows_workspace_path("C:/Users/Alice/Repo/"),
            r"C:\Users\Alice\Repo"
        );
        assert_eq!(
            normalize_windows_workspace_path(r"\\?\UNC\Server\Share\Repo\"),
            r"\\Server\Share\Repo"
        );
        // Malformed verbatim paths must not be stripped into valid workspace aliases.
        assert_eq!(
            normalize_windows_workspace_path(r"\\?\C:/Users/Alice/Repo"),
            r"\\?\C:/Users/Alice/Repo"
        );
        assert_eq!(
            normalize_windows_workspace_path(r"\\?\\\Server\Share\Repo"),
            r"\\?\\\Server\Share\Repo"
        );
        #[cfg(windows)]
        {
            assert!(same_workspace_path(
                r"\\?\C:\Users\Alice\Repo\",
                "c:/users/alice/repo"
            ));
            assert!(!same_workspace_path(
                r"\\?\C:/Users/Alice/Repo",
                r"C:\Users\Alice\Repo"
            ));
            // NTFS ordinal folding keeps Turkish dotted I distinct from i + combining dot.
            assert!(!same_workspace_path(
                "C:\\Users\\\u{0130}",
                "C:\\Users\\i\u{0307}"
            ));
        }
    }

    #[test]
    fn startup_answers_claude_code_2_1_352_theme_picker_and_api_key_prompt() {
        let cwd = if cfg!(windows) {
            r"C:\Users\Alice\Repo"
        } else {
            "/home/alice/repo"
        };
        let theme = "Welcome to Claude Code v2.1.352\nLet's get started.\nChoose the text style that looks best with your terminal\nTo change this later, run /theme\n1. current: Auto (match terminal)\n2. Dark mode\nSelect with numbers [1-7]. Then Enter to submit:\n 1   function greet() {\nctrl+t to disable highlighting\n";
        assert!(matches!(
            startup(theme, cwd).unwrap(),
            Startup::Answer(b"1\r")
        ));
        let rejected = "Nothing was chosen. Enter a number between 1 and 7.\nSelect with numbers [1-7]. Then Enter to submit:\n";
        assert!(matches!(
            startup(rejected, cwd).unwrap(),
            Startup::Answer(b"1\r")
        ));
        let legacy = "Choose the text style that looks best with your terminal\nDark mode\nLight mode\nEnter to confirm\n";
        assert!(matches!(
            startup(legacy, cwd).unwrap(),
            Startup::Answer(b"\r")
        ));
        let api_key = "Detected a custom API key in your environment\nANTHROPIC_API_KEY: sk-ant-...deadbeef\nDo you want to use this API key?\ny. Yes\nn. No (recommended)\nEnter y/n:\nenter to confirm · esc to cancel\n";
        assert!(matches!(
            startup(api_key, cwd).unwrap(),
            Startup::Answer(b"y\r")
        ));
    }

    struct Capture(Arc<std::sync::Mutex<Vec<u8>>>);
    impl AsyncWrite for Capture {
        fn poll_write(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
            buf: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            self.0.lock().unwrap().extend_from_slice(buf);
            std::task::Poll::Ready(Ok(buf.len()))
        }
        fn poll_flush(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
        fn poll_shutdown(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
    }

    #[tokio::test(start_paused = true)]
    async fn startup_waits_for_confirm_dialogs_to_settle_before_answering() {
        let cwd = if cfg!(windows) {
            r"C:\Users\Alice\Repo"
        } else {
            "/home/alice/repo"
        };
        let trust = format!(
            "Permission Required: Accessing workspace:\n{cwd}\nQuick safety check: Is this a project you created or one you trust?\ny. Yes, I trust this folder\nn. No, exit\nEnter y/n:\nenter to confirm · esc to cancel\n"
        );
        let output = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut io = Capture(output.clone());
        let mut decoder = Decoder::default();
        let (sender, mut screen) = watch::channel(Screen::default());
        sender.send_modify(|screen| decoder.push(screen, trust.as_bytes()));
        let ready = tokio::spawn(async move { await_ready(&mut io, &mut screen, cwd).await });
        tokio::task::yield_now().await;
        assert!(
            output.lock().unwrap().is_empty(),
            "answer written before the dialog settled"
        );
        // A redraw restarts the quiet window.
        sender.send_modify(|screen| decoder.push(screen, b"\x1b[2K\n"));
        tokio::time::advance(SETTLE / 2).await;
        tokio::task::yield_now().await;
        assert!(output.lock().unwrap().is_empty());
        tokio::time::advance(SETTLE).await;
        tokio::task::yield_now().await;
        assert_eq!(*output.lock().unwrap(), b"y\r");
        ready.abort();
    }
}
