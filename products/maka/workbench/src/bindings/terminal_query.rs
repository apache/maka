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

//! Terminal grid selection, search, and clickable link / file-path hit-testing.

use super::terminal_osc::is_allowed_osc8_uri;
use maka_process::terminal::display::View;
use nsh_core::prelude::*;
use regex::Regex;
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct GridPos {
    pub line: usize,
    pub col: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SelectionMode {
    Char,
    Word,
    Line,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct GridSelection {
    pub anchor: GridPos,
    pub end: GridPos,
    pub mode: SelectionMode,
}

impl GridSelection {
    pub(super) fn ordered(self) -> (GridPos, GridPos) {
        if self.anchor <= self.end {
            (self.anchor, self.end)
        } else {
            (self.end, self.anchor)
        }
    }

    pub(super) fn is_empty(self) -> bool {
        self.mode == SelectionMode::Char && self.anchor == self.end
    }

    /// Inclusive-start, exclusive-end column range selected on `line`.
    pub(super) fn line_range(self, line: usize, cols: u16) -> Option<(u16, u16)> {
        if self.is_empty() || cols == 0 {
            return None;
        }
        let (start, end) = self.ordered();
        if line < start.line || line > end.line {
            return None;
        }
        let sc = if line == start.line { start.col } else { 0 };
        let ec = if line == end.line {
            end.col.min(cols)
        } else {
            cols
        };
        (ec > sc).then_some((sc, ec))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SearchMatch {
    pub line: usize,
    pub start_col: u16,
    pub end_col: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PropEnum)]
pub(super) enum TerminalLinkKind {
    Url,
    File,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TerminalLink {
    pub kind: TerminalLinkKind,
    pub target: String,
    pub line: Option<u32>,
    pub column: Option<u32>,
    pub spans: Vec<(usize, u16, u16)>,
}

struct CellEntry {
    col: u16,
    width: u16,
    byte_start: usize,
    byte_end: usize,
}

struct LineText {
    text: String,
    cells: Vec<CellEntry>,
}

fn read_line(view: View<'_>, line: usize) -> LineText {
    let mut text = String::new();
    let mut cells = Vec::new();
    let mut scratch = String::new();
    view.visit_line_cells(line, &mut scratch, |col, width, grapheme, _| {
        let byte_start = text.len();
        text.push_str(grapheme);
        let byte_end = text.len();
        cells.push(CellEntry {
            col,
            width,
            byte_start,
            byte_end,
        });
    });
    LineText { text, cells }
}

fn byte_to_col(cells: &[CellEntry], byte: usize, is_end: bool) -> u16 {
    for cell in cells {
        if is_end {
            if byte <= cell.byte_end {
                return if byte <= cell.byte_start {
                    cell.col
                } else {
                    cell.col.saturating_add(cell.width)
                };
            }
        } else if byte < cell.byte_end {
            return cell.col;
        }
    }
    cells.last().map_or(0, |c| c.col.saturating_add(c.width))
}

pub(super) fn extract_selection(view: View<'_>, sel: GridSelection) -> String {
    if sel.is_empty() {
        return String::new();
    }
    let line_count = view.line_count();
    let cols = view.size().cols();
    if line_count == 0 || cols == 0 {
        return String::new();
    }
    let (start, end) = sel.ordered();
    let last_line = end.line.min(line_count - 1);
    let mut out = String::new();
    for line in start.line..=last_line {
        let Some((sc, ec)) = sel.line_range(line, cols) else {
            continue;
        };
        let mut piece = String::new();
        let mut scratch = String::new();
        view.visit_line_cells(line, &mut scratch, |col, width, grapheme, _| {
            let col_end = col.saturating_add(width);
            if col_end > sc && col < ec {
                piece.push_str(grapheme);
            }
        });
        let wrapped = view.line_wrapped(line);
        if !wrapped {
            while piece.ends_with(' ') {
                piece.pop();
            }
        }
        out.push_str(&piece);
        if line < last_line && !wrapped {
            out.push('\n');
        }
    }
    out
}

pub(super) fn word_range_at(view: View<'_>, line: usize, col: u16) -> (GridPos, GridPos) {
    let cols = view.size().cols();
    if line >= view.line_count() || cols == 0 {
        return (GridPos { line, col }, GridPos { line, col });
    }
    let lt = read_line(view, line);
    if lt.cells.is_empty() {
        return (GridPos { line, col }, GridPos { line, col });
    }
    let idx = lt
        .cells
        .iter()
        .position(|c| col >= c.col && col < c.col.saturating_add(c.width))
        .unwrap_or_else(|| lt.cells.len() - 1);
    let class = |i: usize| -> u8 {
        let s = &lt.text[lt.cells[i].byte_start..lt.cells[i].byte_end];
        let Some(ch) = s.chars().next() else {
            return 0;
        };
        if ch.is_whitespace() {
            0
        } else if is_word_char(ch) {
            1
        } else {
            2
        }
    };
    let target = class(idx);
    let mut left = idx;
    while left > 0 && class(left - 1) == target {
        left -= 1;
    }
    let mut right = idx;
    while right + 1 < lt.cells.len() && class(right + 1) == target {
        right += 1;
    }
    (
        GridPos {
            line,
            col: lt.cells[left].col,
        },
        GridPos {
            line,
            col: lt.cells[right].col.saturating_add(lt.cells[right].width),
        },
    )
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric()
        || matches!(
            ch,
            '_' | '-' | '.' | '/' | '\\' | ':' | '~' | '@' | '+' | '%'
        )
}

pub(super) fn logical_line_range(view: View<'_>, line: usize) -> (GridPos, GridPos) {
    let line_count = view.line_count();
    let cols = view.size().cols();
    if line_count == 0 || cols == 0 {
        return (GridPos { line: 0, col: 0 }, GridPos { line: 0, col: 0 });
    }
    let line = line.min(line_count - 1);
    let mut start = line;
    while start > 0 && view.line_wrapped(start - 1) {
        start -= 1;
    }
    let mut end = line;
    while end + 1 < line_count && view.line_wrapped(end) {
        end += 1;
    }
    (
        GridPos {
            line: start,
            col: 0,
        },
        GridPos {
            line: end,
            col: cols,
        },
    )
}

// Treat both Greek lowercase sigmas alike without losing the grid's per-cell offsets.
fn search_lowercase(ch: char) -> std::char::ToLowercase {
    (if ch == 'ς' { 'σ' } else { ch }).to_lowercase()
}

pub(super) fn search_grid(view: View<'_>, query: &str, case_sensitive: bool) -> Vec<SearchMatch> {
    if query.is_empty() {
        return Vec::new();
    }
    let needle = if case_sensitive {
        query.to_owned()
    } else {
        query.chars().flat_map(search_lowercase).collect()
    };
    if needle.is_empty() {
        return Vec::new();
    }
    let line_count = view.line_count();
    let mut matches = Vec::new();
    for line in 0..line_count {
        let lt = read_line(view, line);
        if lt.text.trim().is_empty() {
            continue;
        }
        if case_sensitive {
            let mut from = 0usize;
            while let Some(pos) = lt.text[from..].find(&needle) {
                let start_b = from + pos;
                let end_b = start_b + needle.len();
                let sc = byte_to_col(&lt.cells, start_b, false);
                let ec = byte_to_col(&lt.cells, end_b, true);
                if ec > sc {
                    matches.push(SearchMatch {
                        line,
                        start_col: sc,
                        end_col: ec,
                    });
                }
                from = start_b + lt.text[start_b..].chars().next().map_or(1, char::len_utf8);
                if from >= lt.text.len() {
                    break;
                }
            }
        } else {
            let mut lowered = String::with_capacity(lt.text.len());
            let mut lower_cells: Vec<CellEntry> = Vec::with_capacity(lt.cells.len());
            for c in &lt.cells {
                let b0 = lowered.len();
                for ch in lt.text[c.byte_start..c.byte_end].chars() {
                    for lc in search_lowercase(ch) {
                        lowered.push(lc);
                    }
                }
                let b1 = lowered.len();
                lower_cells.push(CellEntry {
                    col: c.col,
                    width: c.width,
                    byte_start: b0,
                    byte_end: b1,
                });
            }
            let mut from = 0usize;
            while let Some(pos) = lowered[from..].find(&needle) {
                let start_b = from + pos;
                let end_b = start_b + needle.len();
                let sc = byte_to_col(&lower_cells, start_b, false);
                let ec = byte_to_col(&lower_cells, end_b, true);
                if ec > sc {
                    matches.push(SearchMatch {
                        line,
                        start_col: sc,
                        end_col: ec,
                    });
                }
                from = start_b + lowered[start_b..].chars().next().map_or(1, char::len_utf8);
                if from >= lowered.len() {
                    break;
                }
            }
        }
    }
    matches
}

pub(super) fn link_at(view: View<'_>, line: usize, col: u16) -> Option<TerminalLink> {
    let line_count = view.line_count();
    let cols = view.size().cols();
    if line >= line_count || cols == 0 {
        return None;
    }

    let (logical_start, logical_end) = logical_line_range(view, line);
    if let Some((uri, spans)) = view.hyperlink_span_at(
        line,
        col,
        logical_start.line,
        logical_end.line,
        is_allowed_osc8_uri,
    ) {
        return Some(uri_link(uri, spans));
    }

    let mut joined = String::new();
    let mut row_map: Vec<(usize, u16, u16, usize, usize)> = Vec::new();
    let mut target_byte: Option<usize> = None;
    for l in logical_start.line..=logical_end.line {
        let lt = read_line(view, l);
        let base = joined.len();
        for c in &lt.cells {
            let b0 = base + c.byte_start;
            let b1 = base + c.byte_end;
            if l == line && col >= c.col && col < c.col.saturating_add(c.width) {
                target_byte = Some(b0);
            }
            row_map.push((l, c.col, c.col.saturating_add(c.width), b0, b1));
        }
        joined.push_str(&lt.text);
    }
    let at = target_byte?;

    if let Some((start_b, end_b, url)) = find_url(&joined, at) {
        let spans = spans_for_bytes(&row_map, start_b, end_b);
        if !spans.is_empty() {
            return Some(uri_link(url, spans));
        }
    }

    let (start, target) = find_file_path(&joined, at)?;
    let spans = spans_for_bytes(&row_map, start, start + target.len);
    (!spans.is_empty()).then(|| target.into_link(spans))
}

fn uri_link(uri: String, spans: Vec<(usize, u16, u16)>) -> TerminalLink {
    if uri
        .as_bytes()
        .get(..7)
        .is_some_and(|s| s.eq_ignore_ascii_case(b"file://"))
        && let Some(path) = file_uri_to_path(&uri)
    {
        return parse_file_target(&path, PathSyntax::Literal).into_link(spans);
    }
    TerminalLink {
        kind: TerminalLinkKind::Url,
        target: uri,
        line: None,
        column: None,
        spans,
    }
}

fn spans_for_bytes(
    row_map: &[(usize, u16, u16, usize, usize)],
    start_b: usize,
    end_b: usize,
) -> Vec<(usize, u16, u16)> {
    let mut spans: Vec<(usize, u16, u16)> = Vec::new();
    for &(line, sc, ec, b0, b1) in row_map {
        if b1 <= start_b || b0 >= end_b {
            continue;
        }
        if let Some(last) = spans.last_mut()
            && last.0 == line
            && last.2 == sc
        {
            last.2 = ec;
        } else {
            spans.push((line, sc, ec));
        }
    }
    spans
}

fn is_cjk(c: char) -> bool {
    matches!(c, '\u{3000}'..='\u{9fff}' | '\u{ff00}'..='\u{ffef}')
}

fn is_cjk_path_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '\u{3099}' | '\u{309a}')
}

fn trim_url_punctuation(url: &str) -> &str {
    // Count each delimiter pair at most once, even on a long wrapped line.
    let mut parens = None;
    let mut brackets = None;
    url.trim_end_matches(|close| {
        let (open, excess) = match close {
            ')' => ('(', &mut parens),
            ']' => ('[', &mut brackets),
            _ => return matches!(close, '.' | ',' | ';' | ':' | '}' | '!' | '?'),
        };
        let remaining = excess.get_or_insert_with(|| {
            url.matches(close)
                .count()
                .saturating_sub(url.matches(open).count())
        });
        if *remaining == 0 {
            return false;
        }
        *remaining -= 1;
        true
    })
}

fn find_url(text: &str, at: usize) -> Option<(usize, usize, String)> {
    const SCHEMES: [&str; 5] = ["https://", "http://", "ftp://", "mailto:", "file://"];
    let mut best = None;
    for scheme in SCHEMES {
        let mut from = 0;
        while let Some(i) = text[from..].find(scheme) {
            let start = from + i;
            let end = text[start..]
                .find(|c: char| {
                    c.is_whitespace()
                        || matches!(
                            c,
                            '<' | '>'
                                | '"'
                                | '\''
                                | '`'
                                | '|'
                                | '\u{201c}'
                                | '\u{201d}'
                                | '\u{2018}'
                                | '\u{2019}'
                        )
                        || (is_cjk(c) && (scheme != "file://" || !is_cjk_path_char(c)))
                })
                .map_or(text.len(), |e| start + e);
            let url = trim_url_punctuation(&text[start..end]);
            if at >= start && at < start + url.len() && url.len() > scheme.len() {
                best = Some((start, start + url.len(), url.to_owned()));
            }
            from = end.max(start + 1);
            if from >= text.len() {
                break;
            }
        }
    }
    best
}

fn is_paren_location_comma(text: &str, comma_idx: usize) -> bool {
    let before = &text[..comma_idx];
    let after = &text[comma_idx + 1..];
    let left_digits = before.bytes().rev().take_while(u8::is_ascii_digit).count();
    if left_digits == 0 || !before[..before.len() - left_digits].ends_with('(') {
        return false;
    }
    let right_digits = after.bytes().take_while(u8::is_ascii_digit).count();
    right_digits > 0 && after[right_digits..].starts_with(')')
}

fn quoted_file_range(text: &str, at: usize) -> Option<(usize, usize)> {
    let (mut single, mut double, mut backtick) = (None, None, None);
    for (idx, c) in text.char_indices() {
        let open = match c {
            '\'' if text[..idx].ends_with(char::is_alphanumeric)
                && text[idx + 1..].starts_with(char::is_alphanumeric) =>
            {
                continue;
            }
            '\'' => &mut single,
            '"' => &mut double,
            '`' => &mut backtick,
            _ => continue,
        };
        if let Some(start) = open.take() {
            if (start..idx).contains(&at) {
                return Some((start, idx));
            }
        } else {
            *open = Some(idx + 1);
        }
    }
    None
}

fn looks_like_quoted_path(path: &str) -> bool {
    let Some((root, rest)) = path.split_once(['/', '\\']) else {
        return false;
    };
    let Some((prefix, _)) = rest.split_once(char::is_whitespace) else {
        return false;
    };
    let file = rest.rsplit(['/', '\\']).next().unwrap_or_default();
    !root.contains(char::is_whitespace)
        && !root.contains('=')
        && !rest.contains(':')
        && !path.contains([',', ';', '|', '<', '>', '{', '}', '"', '\'', '`', '*', '?'])
        && !has_file_extension(prefix)
        && !rest
            .split_whitespace()
            .any(|word| word.starts_with('-') && word.len() > 1)
        && (!file.contains(char::is_whitespace) || has_file_extension(file))
}

fn is_path_bracket(text: &str, idx: usize) -> bool {
    let name = |c: char| c.is_alphanumeric() || matches!(c, '.' | '_' | '-');
    let start = text[..idx]
        .trim_end_matches(|c| name(c) || matches!(c, '[' | ']'))
        .len();
    let part = &text[start..];
    let body = part.trim_start_matches('[');
    let tail = body.trim_start_matches(name);
    let suffix = tail.trim_start_matches(']');
    let depth = tail.len() - suffix.len();
    (1..=2).contains(&depth)
        && part.len() - body.len() >= depth
        && tail.len() < body.len()
        && (text.len() - body.len() - depth..text.len() - suffix.len()).contains(&idx)
        && (suffix.starts_with(['/', '\\'])
            || suffix
                .strip_prefix('.')
                .is_some_and(|ext| ext.starts_with(char::is_alphanumeric)))
}

fn file_delimiter(text: &str, idx: usize, c: char) -> bool {
    match c {
        ',' => !is_paren_location_comma(text, idx),
        '[' | ']' => !is_path_bracket(text, idx),
        '"' | '\'' | '`' | '<' | '>' | '{' | '}' | '|' | ';' | '*' | '?' => true,
        _ => c.is_whitespace() || (is_cjk(c) && !is_cjk_path_char(c)),
    }
}

fn unquoted_file_range(text: &str, at: usize) -> (usize, usize) {
    let mut start = at;
    for (idx, c) in text[..at].char_indices().rev() {
        if file_delimiter(text, idx, c) {
            break;
        }
        start = idx;
    }
    let mut end = at;
    for (offset, c) in text[at..].char_indices() {
        if file_delimiter(text, at + offset, c) {
            break;
        }
        end += c.len_utf8();
    }
    let mut raw = &text[start..end];
    while let Some(first) = raw.chars().next() {
        if matches!(first, '(' | ':' | '!') || raw.starts_with("):") {
            start += first.len_utf8();
            raw = &raw[first.len_utf8()..];
        } else {
            break;
        }
    }
    while let Some(last) = raw.chars().next_back() {
        if matches!(last, '.' | ':' | '!' | '?') {
            raw = &raw[..raw.len() - last.len_utf8()];
        } else if last == ')' && !raw.contains('(') {
            raw = &raw[..raw.len() - 1];
        } else {
            break;
        }
    }
    (start, start + raw.len())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PathSyntax {
    Literal,
    Terminal,
}

struct FileTarget<'a> {
    path: &'a str,
    location: Option<(u32, Option<u32>)>,
    len: usize,
}

impl FileTarget<'_> {
    fn into_link(self, spans: Vec<(usize, u16, u16)>) -> TerminalLink {
        TerminalLink {
            kind: TerminalLinkKind::File,
            target: self.path.to_owned(),
            line: self.location.map(|(line, _)| line),
            column: self.location.and_then(|(_, column)| column),
            spans,
        }
    }
}

fn location_number(field: &str) -> Option<u32> {
    if !field.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    field.parse().ok().filter(|&n| n > 0)
}

fn timestamp_in_path(raw: &str, clock: regex::Match<'_>) -> bool {
    static DATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"[0-9]{4}[-._]?(?:0[1-9]|1[0-2])[-._]?(?:0[1-9]|[12][0-9]|3[01])[Tt_.-]$")
            .expect("valid date regex")
    });
    let before = &raw[..clock.start()];
    if DATE.is_match(before) {
        return true;
    }
    if !before.is_empty() && !before.ends_with(['/', '\\', '_', '-']) {
        return false;
    }
    let mut fields = raw[clock.end()..].split(':');
    let suffix = fields.next().unwrap_or_default();
    if fields
        .next()
        .is_some_and(|line| location_number(line).is_none())
    {
        return false;
    }
    if suffix.is_empty() {
        return clock.as_str().contains(['+', '-']);
    }
    let Some(extension) = suffix.strip_prefix('.') else {
        return false;
    };
    extension.bytes().any(|b| b.is_ascii_alphabetic())
        && extension
            .split(['.', '_', '-'])
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric()))
}

fn location_colons(raw: &str) -> impl Iterator<Item = usize> + '_ {
    static CLOCK_OR_COLON: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?x)
            (?:[01][0-9]|2[0-3]):[0-5][0-9]:[0-5][0-9]
            (?:[Zz]|(?:\.[0-9]+)?[+-](?:[01][0-9]|2[0-3]):[0-5][0-9])?
            | :",
        )
        .expect("valid clock regex")
    });
    CLOCK_OR_COLON
        .find_iter(raw)
        .filter(move |m| m.as_str() == ":" || !timestamp_in_path(raw, *m))
        .flat_map(|m| {
            m.as_str()
                .match_indices(':')
                .map(move |(i, _)| m.start() + i)
        })
}

fn paren_location(raw: &str) -> Option<FileTarget<'_>> {
    let (path, location) = raw.strip_suffix(')')?.rsplit_once('(')?;
    if path.is_empty() {
        return None;
    }
    let (line, column) = match location.split_once(',') {
        Some((line, col)) => (line, Some(location_number(col)?)),
        None => (location, None),
    };
    Some(FileTarget {
        path,
        location: Some((location_number(line)?, column)),
        len: raw.len(),
    })
}

fn parse_file_target(raw: &str, syntax: PathSyntax) -> FileTarget<'_> {
    let target = paren_location(raw).unwrap_or(FileTarget {
        path: raw,
        location: None,
        len: raw.len(),
    });
    if !target.path.contains(':') {
        return target;
    }
    for i in location_colons(target.path) {
        let mut fields = raw[i + 1..].split(':');
        let first = fields.next().unwrap_or_default();
        let Some(line) = location_number(first) else {
            continue;
        };
        let mut len = i + 1 + first.len();
        let column = fields.next().and_then(|field| {
            let col = location_number(field)?;
            len += 1 + field.len();
            Some(col)
        });
        if i > 0 && (len == raw.len() || syntax == PathSyntax::Terminal) {
            return FileTarget {
                path: &raw[..i],
                location: Some((line, column)),
                len,
            };
        }
    }
    target
}

fn find_file_path(text: &str, at: usize) -> Option<(usize, FileTarget<'_>)> {
    if at >= text.len() {
        return None;
    }
    let parse = |(start, end): (usize, usize), syntax| {
        let target = parse_file_target(&text[start..end], syntax);
        let end = start + target.len;
        if !(start..end).contains(&at)
            || target.path.contains("://")
            || !looks_like_file_path(target.path)
            || (syntax == PathSyntax::Literal && !looks_like_quoted_path(target.path))
        {
            return None;
        }
        Some((start, target))
    };
    quoted_file_range(text, at)
        .and_then(|range| parse(range, PathSyntax::Literal))
        .or_else(|| parse(unquoted_file_range(text, at), PathSyntax::Terminal))
}

fn has_file_extension(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, ext)| {
        !ext.is_empty()
            && ext.len() <= 10
            && ext.chars().all(|c| c.is_ascii_alphanumeric())
            && ext.chars().any(|c| c.is_ascii_alphabetic())
    })
}

fn looks_like_file_path(path: &str) -> bool {
    if path.len() < 2 || path.starts_with('-') || path.ends_with(['/', '\\']) {
        return false;
    }
    if path
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '.' | ':' | '-'))
    {
        return false;
    }
    if path.starts_with('/')
        || path.starts_with("./")
        || path.starts_with("../")
        || path.starts_with("~/")
        || path.starts_with(".\\")
        || path.starts_with("..\\")
        || path.starts_with("~\\")
    {
        return path.len() > 2;
    }
    if has_file_extension(path) {
        return true;
    }
    let body = path.strip_prefix("\\\\").unwrap_or(path);
    let body_has_sep = body.contains('/') || body.contains('\\');
    body_has_sep
        && body
            .split(['/', '\\'])
            .all(|seg| !seg.is_empty() && !seg.contains('='))
}

fn file_uri_to_path(uri: &str) -> Option<String> {
    url::Url::parse(uri)
        .ok()
        .and_then(|u| u.to_file_path().ok())
        .map(|p| p.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_plugin_core::terminal::TerminalSize;
    use maka_process::terminal::Screen;

    fn screen_with(text: &str, cols: u16, rows: u16) -> Screen {
        let mut s = Screen::new(TerminalSize::new(cols, rows).unwrap());
        s.write(text).unwrap();
        s
    }

    #[test]
    fn search_handles_ascii_and_cjk_columns() {
        let s = screen_with("hello 世界 cargo test\r\nCargo.toml", 40, 4);
        let matches = search_grid(View::Live(&s), "cargo", false);
        assert_eq!(matches.len(), 2);
        assert_eq!(
            matches[0],
            SearchMatch {
                line: 0,
                start_col: 11,
                end_col: 16
            }
        );
        assert_eq!(
            matches[1],
            SearchMatch {
                line: 1,
                start_col: 0,
                end_col: 5
            }
        );
    }
    #[test]
    fn case_insensitive_search_finds_copied_greek_capitals() {
        let s = screen_with("ΟΣ 世界 ος\r\nCARGO", 40, 4);
        let at = |line, start_col, end_col| SearchMatch {
            line,
            start_col,
            end_col,
        };
        let greek = vec![at(0, 0, 2), at(0, 8, 10)];
        assert_eq!(search_grid(View::Live(&s), "ΟΣ", false), greek);
        assert_eq!(search_grid(View::Live(&s), "οσ", false), greek);
        assert_eq!(search_grid(View::Live(&s), "ος", false), greek);
        assert_eq!(search_grid(View::Live(&s), "ΟΣ", true), vec![at(0, 0, 2)]);
        assert_eq!(search_grid(View::Live(&s), "ος", true), vec![at(0, 8, 10)]);
        assert_eq!(search_grid(View::Live(&s), "οσ", true), vec![]);
        assert_eq!(
            search_grid(View::Live(&s), "世界", false),
            vec![at(0, 3, 7)]
        );
        assert_eq!(
            search_grid(View::Live(&s), "cargo", false),
            vec![at(1, 0, 5)]
        );
        assert_eq!(search_grid(View::Live(&s), "cargo", true), vec![]);
    }

    #[test]
    fn selection_extracts_cjk_and_joins_wrapped_lines() {
        let s = screen_with("abcdefghij12345\r\n你好世界", 10, 4);
        let sel = GridSelection {
            anchor: GridPos { line: 0, col: 0 },
            end: GridPos { line: 2, col: 4 },
            mode: SelectionMode::Char,
        };
        assert_eq!(
            extract_selection(View::Live(&s), sel),
            "abcdefghij12345\n你好"
        );
    }

    #[test]
    fn word_and_line_selection_work_cleanly() {
        let s = screen_with("error at src/main.rs:42:10 here", 40, 4);
        let (a, b) = word_range_at(View::Live(&s), 0, 14);
        assert_eq!((a.col, b.col), (9, 26));
        assert_eq!(
            extract_selection(
                View::Live(&s),
                GridSelection {
                    anchor: a,
                    end: b,
                    mode: SelectionMode::Word
                }
            ),
            "src/main.rs:42:10"
        );
    }

    #[test]
    fn selection_skips_leading_wide_char_spacer_on_wrapped_cjk() {
        // On a 4-column terminal, "abc界" places a LEADING_WIDE_CHAR_SPACER at col 3
        // and wraps "界" onto row 1. Copying across the wrap must yield "abc界" with no space.
        let s = screen_with("abc界", 4, 3);
        let sel = GridSelection {
            anchor: GridPos { line: 0, col: 0 },
            end: GridPos { line: 1, col: 2 },
            mode: SelectionMode::Char,
        };
        assert_eq!(extract_selection(View::Live(&s), sel), "abc界");
    }

    #[test]
    fn link_hit_tests_osc8_urls_file_paths_and_erasure_lifecycle() {
        let mut s = screen_with(
            "see https://example.com/a(b). and src/app/Terminal.tsx:128:5 and \x1b]8;id=1;https://apache.org\x07click\x1b]8;;\x07",
            80,
            4,
        );
        let url_hit = link_at(View::Live(&s), 0, 10).unwrap();
        assert_eq!(url_hit.kind, TerminalLinkKind::Url);
        assert_eq!(url_hit.target, "https://example.com/a(b)");

        let file_hit = link_at(View::Live(&s), 0, 42).unwrap();
        assert_eq!(file_hit.kind, TerminalLinkKind::File);
        assert_eq!(file_hit.target, "src/app/Terminal.tsx");
        assert_eq!(file_hit.line, Some(128));
        assert_eq!(file_hit.column, Some(5));

        let osc8_hit = link_at(View::Live(&s), 0, 67).unwrap();
        assert_eq!(osc8_hit.kind, TerminalLinkKind::Url);
        assert_eq!(osc8_hit.target, "https://apache.org");
        assert_eq!(osc8_hit.spans, vec![(0, 65, 70)]);

        // Overwriting the line must clear the native cell hyperlink immediately.
        s.write("\x1b[1;1H\x1b[2Kplain text without links").unwrap();
        assert!(link_at(View::Live(&s), 0, 67).is_none());

        // Unsafe javascript: scheme closes any active link and is never clickable.
        s.write("\x1b[2;1H\x1b]8;;https://safe.test\x07ok\x1b]8;;javascript:alert(1)\x07bad\x1b]8;;\x07")
            .unwrap();
        assert_eq!(
            link_at(View::Live(&s), 1, 0).map(|l| l.target),
            Some("https://safe.test".into())
        );
        assert!(link_at(View::Live(&s), 1, 3).is_none());

        // Oversized OSC 8 id + uri (> 4096 bytes) are rejected at the handler boundary.
        let huge = format!(
            "\x1b[3;1H\x1b]8;;https://example.com/{}\x07huge\x1b]8;;\x07",
            "a".repeat(5000)
        );
        s.write(&huge).unwrap();
        assert!(link_at(View::Live(&s), 2, 1).is_none());

        let huge_id = format!(
            "\x1b[4;1H\x1b]8;id={};https://example.com\x07hugeid\x1b]8;;\x07",
            "x".repeat(4100)
        );
        s.write(&huge_id).unwrap();
        assert!(link_at(View::Live(&s), 3, 1).is_none());
    }

    #[test]
    fn url_hit_keeps_closing_bracket_of_ipv6_host() {
        let s = screen_with(
            "open http://[::1]\r\nopen http://[::1]:8080/\r\nsee [https://example.org]\r\n\x1b]8;;http://[::1]\x07click\x1b]8;;\x07",
            80,
            5,
        );
        for col in [8, 16] {
            let bare = link_at(View::Live(&s), 0, col).unwrap();
            assert_eq!(bare.target, "http://[::1]");
            assert_eq!(bare.spans, vec![(0, 5, 17)]);
        }
        let port = link_at(View::Live(&s), 1, 8).unwrap();
        assert_eq!(port.target, "http://[::1]:8080/");
        let wrapped = link_at(View::Live(&s), 2, 8).unwrap();
        assert_eq!(wrapped.target, "https://example.org");
        assert_eq!(wrapped.spans, vec![(2, 5, 24)]);
        let osc8 = link_at(View::Live(&s), 3, 1).unwrap();
        assert_eq!(osc8.target, "http://[::1]");
        let wrapped_host = screen_with("[http://[::1]].", 40, 1);
        let hit = link_at(View::Live(&wrapped_host), 0, 12).unwrap();
        assert_eq!(hit.target, "http://[::1]");
        assert_eq!(hit.spans, vec![(0, 1, 13)]);
        assert!(link_at(View::Live(&wrapped_host), 0, 13).is_none());

        let split = screen_with("open http://[::1].", 12, 2);
        let hit = link_at(View::Live(&split), 1, 4).unwrap();
        assert_eq!(hit.target, "http://[::1]");
        assert_eq!(hit.spans, vec![(0, 5, 12), (1, 0, 5)]);
        assert!(link_at(View::Live(&split), 1, 5).is_none());
        assert_eq!(
            find_url("https://x/a(b)[c]]).", 0).unwrap().2,
            "https://x/a(b)[c]"
        );
    }

    #[test]
    fn file_links_keep_the_same_path_and_location_across_every_cell() {
        let (file_uri, local_path) = if cfg!(windows) {
            ("file:///C:/项目/main.rs", r"C:\项目\main.rs")
        } else {
            ("file:///tmp/项目/main.rs", "/tmp/项目/main.rs")
        };
        let timestamp_cases = [
            "logs/report-2026-12-24T06:30:00.json",
            "logs/2026.12.24T06:30:00.json",
            "logs/2026.12.24T06:30:00+08:00.json",
            "logs/2026-12-24T06:30:45.123-03:30",
            "logs/report_06:30:45.txt",
            "logs/report_06:30:45+08:00",
            "logs/report_06:30:45-07:45",
            "logs/report_06:30:45.123-03:30",
            "logs/report_06:30:45.123+08:00.log",
        ]
        .into_iter()
        .flat_map(|path| {
            [
                ("", path, "", ""),
                ("", path, ":17", ""),
                ("", path, ":12:3", ""),
                ("", path, "(12,3)", ""),
                ("", path, ":12", ":matched"),
                ("", path, ":17", ":matched text"),
                ("", path, ":17:1", ":marker"),
                ("", path, ":12:3", ":matched text"),
            ]
        });
        let (kana_uri, kana_path) = if cfg!(windows) {
            (
                "file:///C:/カ\u{3099}イト\u{3099}.md",
                "C:\\カ\u{3099}イト\u{3099}.md",
            )
        } else {
            (
                "file:///tmp/カ\u{3099}イト\u{3099}.md",
                "/tmp/カ\u{3099}イト\u{3099}.md",
            )
        };
        for (prefix, path, location, suffix) in [
            ("", file_uri, ":12:3", "。"),
            ("", kana_uri, ":12:3", "。"),
            ("", "src/ハ\u{309a}ス.md", ":12", "。"),
            ("", "src/main.rs", ":12", ":fn main() {"),
            ("", "src/main.rs", ":12", ":other.rs:17"),
            ("", "src/main.rs", ":12:3", ":2026.json:17"),
            ("", "logs/session.log1", ":17", ":2026.json:25"),
            ("", "logs/session.log1", ":17:1", ":2026.json:25"),
            ("", "logs/session.out12", ":17", ":30.json:25"),
            ("", "logs/session.log.12", ":17", ":30.json:25"),
            ("", "src/main.rs", ":17", ":+1:change"),
            ("", "logs/2026.12.24T06:30:00.log1", ":17", ":2026.json:25"),
            ("", "logs/2026.12.24T06:30:45/Makefile", ":17", ":target"),
            ("", "logs/2026.12.24T06:30:45", "", ""),
            ("", "logs/2026.12.24T06:30:45", ":17", ":2026.json:25"),
            ("", "logs/report_06:30:45.log.1", "", ""),
            ("", "logs/report_06:30:45.log.1.gz", ":12:3", ":matched"),
            ("", "logs/file_02", ":12:33", ""),
            ("", "logs/file_02", ":12:33", ":marker"),
            ("", "logs/file_02", ":12", ":33Z"),
            ("", "logs/file-02", ":12", ":33/config"),
            ("", r"C:\logs\file-02", ":12", r":33\config"),
            ("", "logs/file_02", ":12", ":33+1"),
            ("", "logs/file_02", ":12", ":33+24:00"),
            ("", "logs/file_02", ":12", ":33+08:60"),
            ("", "logs/file_02", ":12", ":33+08:00/config"),
            ("", "logs/file_02", ":12", ":33-03:30:error"),
            ("", "logs/file-02", ":12", ":33-text"),
            ("", "logs/file_02", ":12", ":33.14"),
            ("", "logs/file_02", ":12", ":33.json/config"),
            ("", "logs/file_02", ":12", ":33.json:error"),
            ("", "logs/build-12345678-02", ":12", ":33Z"),
            ("", "logs/build-20261239-02", ":12", ":33Z"),
            ("", "logs/report_06:30:45.7z", ":12", ":matched"),
            ("", "logs/file_02", ":12:3", ":33Z"),
            ("", "logs/undated_02", ":12:1", ":33.json"),
            ("", "logs/file_02", ":12:3", ":matched"),
            ("", "src/Makefile", ":12", ":target"),
            ("", "src/Makefile", ":12:3", ":other.rs:17"),
            ("", "src/main.rs", ":12", ": fn main() {"),
            ("", r"C:\src\main.ts", ":12:3", ":const value = 1;"),
            ("", "src/name:part.rs", ":12:3", ""),
            ("错误：", r"C:\src\中文\main.ts", ":12:3", "。"),
            ("", r"C:\src\demo\报告.txt", ":12:3", ""),
            ("", r"C:\src\[id]\main.ts", ":12:3", ""),
            ("[", "src/[...slug]/page.ts", ":12:3", "]."),
            ("\"see ", "src/app.ts", ":12:3", "\""),
            ("", "src/[id].tsx", ":12:3", ""),
            ("", "[id]/page.ts", ":12:3", ""),
            ("at \"", r"C:\src\a bc\main.ts", ":12:3", "\" end"),
            ("'", r"\\server\共享\my docs\main.cpp", "(12,3)", "'"),
            ("", "app/[[...slug]]/page.tsx", ":12:3", ""),
            ("\"", r"C:\src\file - 2025.txt", ":12:3", "\""),
            ("\"", "src/Makefile", "", " not found\""),
            ("\"", "src/a.ts", "", " src/b.ts\""),
            ("\"", "src/app.ts", ":12:3", ": unexpected token\""),
            ("\"", "src/main.rs", "", " not found\""),
            ("`", "./scripts/build.sh", "", " --release`"),
            ("\"", "src/a.ts", "", ", src/b.ts\""),
            ("\"src/a.ts, ", "src/b.ts", "", "\""),
            ("\"", "src/app.ts", "", " --flag=1\""),
            ("\"", "src/app.ts", "", " in dir/\""),
            ("[\"hi\",'", r"C:\my dir\a.ts", "", "',\"ok\"]"),
            ("\"see '", r"C:\my dir\a.ts", "", "' now\""),
            ("err(\"x\"):", "src/a.ts", "", " at(\"y\")"),
            ("prefix=\"a\",", "src/a.ts", "", " and note=\"b\""),
            ("[a b]", "/c.ts", "", ""),
            ("stray]", "/c.ts", "", ""),
            ("\"", "/usr/bin/cc", "", " -c src/main.c\""),
            ("\"/usr/bin/cc -c ", "src/main.c", "", "\""),
            ("\"don't\" '", r"C:\my dir\a.ts", "", "'"),
            ("[", "[id]/page.ts", ":12:3", "]"),
            ("[", "[[...slug]]/page.ts", ":12:3", "]"),
        ]
        .into_iter()
        .chain(timestamp_cases)
        {
            let text = format!("{prefix}{path}{location}{suffix}");
            let screen = screen_with(&text, 80, 2);
            let line = read_line(View::Live(&screen), 0);
            let start = byte_to_col(&line.cells, prefix.len(), false);
            let end = byte_to_col(
                &line.cells,
                prefix.len() + path.len() + location.len(),
                true,
            );
            assert!(start < end);
            if start > 0 {
                assert!(
                    link_at(View::Live(&screen), 0, start - 1).is_none(),
                    "before {text}"
                );
            }
            assert!(
                link_at(View::Live(&screen), 0, end).is_none(),
                "after {text}"
            );
            let expected = match location {
                "" => (None, None),
                ":12" => (Some(12), None),
                ":12:1" => (Some(12), Some(1)),
                ":12:33" => (Some(12), Some(33)),
                ":17" => (Some(17), None),
                ":17:1" => (Some(17), Some(1)),
                ":12:3" | "(12,3)" => (Some(12), Some(3)),
                _ => panic!("unexpected test location: {location}"),
            };
            let target = if path == file_uri {
                local_path
            } else if path == kana_uri {
                kana_path
            } else {
                path
            };
            for col in start..end {
                let hit = link_at(View::Live(&screen), 0, col)
                    .unwrap_or_else(|| panic!("missing link at {col} in {text}"));
                assert_eq!(hit.kind, TerminalLinkKind::File);
                assert_eq!(hit.target, target, "column {col} in {text}");
                assert_eq!((hit.line, hit.column), expected, "column {col} in {text}");
                assert_eq!(hit.spans, [(0, start, end)]);
            }
        }
    }

    #[test]
    fn windows_paths_word_selection_and_msvc_paren_locations_work() {
        let s = screen_with(
            "C:\\repo\\src\\main.cpp(42,10): err C:\\Users\\dev\\Makefile \\\\srv\\share\\Makefile C:\\Users\\dev\\ src/a.ts,src/b.ts",
            120,
            2,
        );
        // Double-click inside a Windows path selects across backslashes.
        let (a, b) = word_range_at(View::Live(&s), 0, 5);
        assert_eq!(
            extract_selection(
                View::Live(&s),
                GridSelection {
                    anchor: a,
                    end: b,
                    mode: SelectionMode::Word,
                }
            ),
            "C:\\repo\\src\\main.cpp"
        );

        // MSVC / MSBuild / tsc file(line,col) keeps comma inside (line,col) from any column.
        for col in [2u16, 15, 22, 23, 25] {
            let hit = link_at(View::Live(&s), 0, col).unwrap();
            assert_eq!(hit.kind, TerminalLinkKind::File);
            assert_eq!(hit.target, "C:\\repo\\src\\main.cpp");
            assert_eq!(hit.line, Some(42));
            assert_eq!(hit.column, Some(10));
        }

        // Extensionless Windows and UNC file paths are detected.
        let win_makefile = link_at(View::Live(&s), 0, 42).unwrap();
        assert_eq!(win_makefile.kind, TerminalLinkKind::File);
        assert_eq!(win_makefile.target, "C:\\Users\\dev\\Makefile");

        let unc_makefile = link_at(View::Live(&s), 0, 62).unwrap();
        assert_eq!(unc_makefile.kind, TerminalLinkKind::File);
        assert_eq!(unc_makefile.target, "\\\\srv\\share\\Makefile");

        // Directory path with trailing backslash is not misclassified as a file.
        assert!(link_at(View::Live(&s), 0, 82).is_none());

        // Incomplete UNC path missing share segment is rejected.
        assert!(!looks_like_file_path("\\\\onlyhost"));

        // Ordinary comma-separated paths still split cleanly.
        let first = link_at(View::Live(&s), 0, 95).unwrap();
        assert_eq!(first.target, "src/a.ts");
        let second = link_at(View::Live(&s), 0, 105).unwrap();
        assert_eq!(second.target, "src/b.ts");
    }
}
