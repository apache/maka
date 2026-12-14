//! Where the text can fold: by indentation, as VS Code's indentation-based
//! folding. A line followed by lines indented deeper starts a fold that
//! hides them; blank lines inside join it, those after its last line stay
//! out, and the line that ends the block at the start line's indentation
//! (a closing bracket, `end`, `else:`) stays visible.
//!
//! Gutter rendering only asks whether a line starts a fold ([`can_fold`]),
//! which checks the line and the next non-blank line in O(1) without scanning
//! the file. Toggling or recursively folding a block ([`fold_starting_at`],
//! [`fold_for`], [`fold_ranges_in`]) scans only that block; [`fold_ranges`]
//! scans the whole text only for whole-file operations (`foldAll`,
//! `foldLevel`).

use std::ops::RangeInclusive;

use super::buffer::Buffer;

/// A range of lines that can fold: line `start` stays visible (it shows the
/// fold), lines `start + 1..=end` hide.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FoldRange {
    /// The line that shows the fold.
    pub(crate) start: usize,
    /// The last line it hides (after `start`).
    pub(crate) end: usize,
}

impl FoldRange {
    /// Whether folded it hides `line`.
    #[cfg(test)]
    pub(crate) fn hides(&self, line: usize) -> bool {
        self.start < line && line <= self.end
    }

    /// Whether `line` is one of its lines, the visible first one included.
    #[cfg(test)]
    pub(crate) fn contains(&self, line: usize) -> bool {
        self.start <= line && line <= self.end
    }
}

/// Whether a fold can start on `line` (non-blank, followed by a non-blank
/// line indented deeper): matches whether [`fold_ranges`] contains a range
/// starting at `line`, without scanning past the next non-blank line.
pub(crate) fn can_fold(buffer: &Buffer, line: usize, tab_size: u32) -> bool {
    let tab_size = tab_size.max(1) as usize;
    let mut iter = ForwardIndents::new(buffer, line, tab_size);
    let Some((_, Some(depth))) = iter.next() else {
        return false;
    };
    for (_, indent) in iter {
        if let Some(indent) = indent {
            return indent > depth;
        }
    }
    false
}

/// The fold starting on `line`, if one can: matches searching [`fold_ranges`]
/// for `start == line`, scanning only until the block ends.
pub(crate) fn fold_starting_at(buffer: &Buffer, line: usize, tab_size: u32) -> Option<FoldRange> {
    let tab_size = tab_size.max(1) as usize;
    let mut iter = ForwardIndents::new(buffer, line, tab_size);
    let Some((_, Some(depth))) = iter.next() else {
        return None;
    };
    let mut end = line;
    for (k, indent) in iter {
        let Some(indent) = indent else {
            continue;
        };
        if indent <= depth {
            break;
        }
        end = k;
    }
    (end > line).then_some(FoldRange { start: line, end })
}

/// The fold starting on `line`, else the innermost fold containing `line`:
/// matches `fold_set::fold_for(&fold_ranges(buffer, tab_size), line)`,
/// scanning only around `line`.
pub(crate) fn fold_for(buffer: &Buffer, line: usize, tab_size: u32) -> Option<FoldRange> {
    if line >= buffer.line_count() {
        return None;
    }
    let tab_size = tab_size.max(1) as usize;
    let mut iter = ForwardIndents::new(buffer, line, tab_size);
    let (_, first) = iter.next()?;
    let target = match first {
        Some(depth) => {
            // Check whether a fold starts on `line` in the same forward pass.
            let mut end = line;
            for (k, indent) in iter {
                let Some(indent) = indent else {
                    continue;
                };
                if indent <= depth {
                    break;
                }
                end = k;
            }
            if end > line {
                return Some(FoldRange { start: line, end });
            }
            depth
        }
        None => {
            // A blank line lies inside a fold only if the next non-blank line
            // after it is still indented deeper than that fold's start.
            iter.find_map(|(_, indent)| indent)?
        }
    };
    if target == 0 || line == 0 {
        return None;
    }
    // The largest non-blank line before `line` with indentation strictly less
    // than `target` is guaranteed to stay open past `line` (every non-blank
    // line between it and `line` has indentation >= `target` > its own), and
    // no later line before `line` can stay open past `line`.
    for k in (0..line).rev() {
        if let Some(depth) = line_indent(buffer, k, tab_size)
            && depth < target
        {
            return fold_starting_at(buffer, k, tab_size as u32);
        }
    }
    None
}

/// Where folds can start within `lines` (inclusive): sorted by `start`, then
/// outer folds before inner ones. When `lines` is a complete fold block
/// (`outer.start..=outer.end`), this matches `fold_set::within(&fold_ranges(..), outer)`.
pub(crate) fn fold_ranges_in(
    buffer: &Buffer,
    lines: RangeInclusive<usize>,
    tab_size: u32,
) -> Vec<FoldRange> {
    let count = buffer.line_count();
    if count == 0 || lines.is_empty() || *lines.start() >= count {
        return Vec::new();
    }
    let start_line = *lines.start();
    let end_line = (*lines.end()).min(count - 1);
    let tab_size = tab_size.max(1) as usize;
    let mut ranges = Vec::new();
    // The lines whose blocks are open, their indentation growing.
    let mut open: Vec<(usize, usize)> = Vec::new();
    let mut last_non_blank = None;
    for (line, indent) in ForwardIndents::new(buffer, start_line, tab_size) {
        if line > end_line {
            break;
        }
        let Some(indent) = indent else {
            continue;
        };
        while let Some(&(start, depth)) = open.last() {
            if depth < indent {
                break;
            }
            open.pop();
            push(&mut ranges, start, last_non_blank);
        }
        open.push((line, indent));
        last_non_blank = Some(line);
    }
    while let Some((start, _)) = open.pop() {
        push(&mut ranges, start, last_non_blank);
    }
    crate::sort::sort_by_key(&mut ranges, |range| {
        (range.start, std::cmp::Reverse(range.end))
    });
    ranges
}

/// Where folds can start: sorted by `start`, then outer folds before inner
/// ones; nested folds are inside one another, never overlapping otherwise.
/// `tab_size` is the columns a tab advances to (its next stop).
pub(crate) fn fold_ranges(buffer: &Buffer, tab_size: u32) -> Vec<FoldRange> {
    let count = buffer.line_count();
    if count == 0 {
        return Vec::new();
    }
    fold_ranges_in(buffer, 0..=count - 1, tab_size)
}

/// The innermost fold of `ranges` (as [`fold_ranges`] sorts them) that
/// `line` is on, its first line included: what folding at a caret folds.
#[cfg(test)]
pub(crate) fn fold_at(ranges: &[FoldRange], line: usize) -> Option<FoldRange> {
    // Sorted by start, an inner fold comes after its outer ones: the last
    // one containing the line is the innermost.
    let candidates = &ranges[..ranges.partition_point(|range| range.start <= line)];
    candidates
        .iter()
        .rev()
        .find(|range| range.contains(line))
        .copied()
}

/// A fold from `start` to the last non-blank line of its block, when it
/// hides anything.
fn push(ranges: &mut Vec<FoldRange>, start: usize, end: Option<usize>) {
    if let Some(end) = end
        && end > start
    {
        ranges.push(FoldRange { start, end });
    }
}

enum LeadStep {
    Newline,
    NonBlank,
    EndOfChunk,
}

/// Scans leading whitespace in `chunk[*offset..]`, advancing `*offset` and
/// accumulating visual columns into `*columns`. On `Newline` or `NonBlank`,
/// `*offset` has advanced past the terminating `\n` or non-whitespace char.
#[inline]
fn scan_leading_ws(
    chunk: &str,
    offset: &mut usize,
    columns: &mut usize,
    tab_size: usize,
) -> LeadStep {
    let bytes = chunk.as_bytes();
    while *offset < bytes.len() {
        match bytes[*offset] {
            b'\n' => {
                *offset += 1;
                return LeadStep::Newline;
            }
            b' ' => {
                *columns += 1;
                *offset += 1;
            }
            b'\t' => {
                *columns = (*columns / tab_size + 1) * tab_size;
                *offset += 1;
            }
            b if b < 0x80 => {
                *offset += 1;
                if (b as char).is_whitespace() {
                    *columns += 1;
                } else {
                    return LeadStep::NonBlank;
                }
            }
            _ => {
                let Some(ch) = chunk[*offset..].chars().next() else {
                    break;
                };
                *offset += ch.len_utf8();
                if ch.is_whitespace() {
                    *columns += 1;
                } else {
                    return LeadStep::NonBlank;
                }
            }
        }
    }
    LeadStep::EndOfChunk
}

/// Leading whitespace columns of `line` (`None` for a blank line), reading
/// only up to the line's first non-whitespace char or `\n`.
fn line_indent(buffer: &Buffer, line: usize, tab_size: usize) -> Option<usize> {
    let byte = buffer.line_start(line);
    let (mut chunks, chunk_start, _, _) = buffer.rope().chunks_at_byte(byte);
    let mut chunk = chunks.next()?;
    let mut offset = byte - chunk_start;
    let mut columns = 0;
    loop {
        match scan_leading_ws(chunk, &mut offset, &mut columns, tab_size) {
            LeadStep::Newline => return None,
            LeadStep::NonBlank => return Some(columns),
            LeadStep::EndOfChunk => {
                chunk = chunks.next()?;
                offset = 0;
            }
        }
    }
}

/// Streams `(line, Option<usize>)` indentations forward from `start_line`
/// directly over the rope's chunks without allocating, splitting lines on
/// `\n` only (matching [`Buffer`]).
struct ForwardIndents<'a> {
    chunks: ropey::iter::Chunks<'a>,
    chunk: &'a str,
    offset: usize,
    line: usize,
    done: bool,
    tab_size: usize,
}

impl<'a> ForwardIndents<'a> {
    fn new(buffer: &'a Buffer, start_line: usize, tab_size: usize) -> Self {
        let count = buffer.line_count();
        if start_line >= count {
            let (chunks, _, _, _) = buffer.rope().chunks_at_byte(buffer.len());
            return ForwardIndents {
                chunks,
                chunk: "",
                offset: 0,
                line: start_line,
                done: true,
                tab_size,
            };
        }
        let byte = buffer.line_start(start_line);
        let (mut chunks, chunk_start, _, _) = buffer.rope().chunks_at_byte(byte);
        let (chunk, offset) = match chunks.next() {
            Some(chunk) => (chunk, byte - chunk_start),
            None => ("", 0),
        };
        ForwardIndents {
            chunks,
            chunk,
            offset,
            line: start_line,
            done: false,
            tab_size,
        }
    }

    fn advance_chunk(&mut self) -> bool {
        match self.chunks.next() {
            Some(next) => {
                self.chunk = next;
                self.offset = 0;
                true
            }
            None => {
                self.chunk = "";
                self.offset = 0;
                self.done = true;
                false
            }
        }
    }
}

impl Iterator for ForwardIndents<'_> {
    type Item = (usize, Option<usize>);

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        let line = self.line;
        let mut columns = 0;
        // Phase 1: measure leading whitespace until `\n`, EOF, or first non-whitespace.
        let indent = loop {
            match scan_leading_ws(self.chunk, &mut self.offset, &mut columns, self.tab_size) {
                LeadStep::Newline => {
                    self.line += 1;
                    return Some((line, None));
                }
                LeadStep::NonBlank => break Some(columns),
                LeadStep::EndOfChunk => {
                    if !self.advance_chunk() {
                        self.line += 1;
                        return Some((line, None));
                    }
                }
            }
        };
        // Phase 2: non-blank line; skip the rest of the line to `\n` or EOF.
        loop {
            if let Some(k) = self.chunk[self.offset..].find('\n') {
                self.offset += k + 1;
                self.line += 1;
                return Some((line, indent));
            }
            if !self.advance_chunk() {
                self.line += 1;
                return Some((line, indent));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folds(text: &str) -> Vec<(usize, usize)> {
        fold_ranges(&Buffer::new(text), 4)
            .into_iter()
            .map(|range| (range.start, range.end))
            .collect()
    }

    #[test]
    fn nothing_to_fold() {
        assert!(folds("").is_empty());
        assert!(folds("one line").is_empty());
        assert!(folds("a\nb\nc\n").is_empty());
        assert!(folds("fn a() {\n}\n").is_empty());
        assert!(folds("   \n\t\n").is_empty());
    }

    #[test]
    fn closing_lines_stay_visible() {
        let text = "fn main() {\n    let a = 1;\n    if a {\n        b();\n    }\n}\n";
        assert_eq!(folds(text), vec![(0, 4), (2, 3)]);
    }

    #[test]
    fn blank_lines_join_and_trailing_ones_stay_out() {
        let text = "def f():\n    a\n\n    b\n\n\nx = 1";
        assert_eq!(folds(text), vec![(0, 3)]);
        // A block running to the end of the text, without a last line break.
        assert_eq!(
            folds("class A:\n  def f(self):\n    pass"),
            vec![(0, 2), (1, 2)]
        );
        assert_eq!(folds("a:\n  b\n  \n"), vec![(0, 1)]);
    }

    #[test]
    fn tabs_advance_to_stops() {
        // A tab is 4 columns: deeper than 2 spaces, as deep as 4.
        assert_eq!(folds("a\n  b\n\tc\n"), vec![(0, 2), (1, 2)]);
        assert_eq!(folds("a\n    b\n\tc\nd"), vec![(0, 2)]);
        // "  \t" reaches the same stop as "\t".
        assert_eq!(folds("a\n\tb\n  \tc"), vec![(0, 2)]);
        assert_eq!(fold_ranges(&Buffer::new("a\n\tb"), 0).len(), 1);
    }

    #[test]
    fn crlf_and_multibyte_lines() {
        assert_eq!(folds("项目:\r\n  名字 👋🏽\r\n  值\r\n结束"), vec![(0, 2)]);
        // A full-width space indents like any other whitespace.
        assert_eq!(folds("a\n\u{3000}b"), vec![(0, 1)]);
    }

    #[test]
    fn outdented_blocks_close_every_deeper_one() {
        let text = "a\n  b\n    c\n      d\ne\n  f";
        assert_eq!(folds(text), vec![(0, 3), (1, 3), (2, 3), (4, 5)]);
    }

    #[test]
    fn the_fold_at_a_line() {
        let ranges = fold_ranges(
            &Buffer::new("fn a() {\n    if x {\n        y();\n    }\n    z();\n}\nw"),
            4,
        );
        let at = |line| fold_at(&ranges, line).map(|range| (range.start, range.end));
        assert_eq!(at(0), Some((0, 4)));
        assert_eq!(at(1), Some((1, 2)));
        assert_eq!(at(2), Some((1, 2)));
        assert_eq!(at(3), Some((0, 4)));
        assert_eq!(at(5), None);
        assert_eq!(at(6), None);
        let range = FoldRange { start: 1, end: 2 };
        assert!(!range.hides(1) && range.hides(2) && !range.hides(3));
    }

    #[test]
    fn local_fold_queries_match_full_scan_across_random_and_multichunk_texts() {
        use crate::editor::fold_set;

        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as usize
        };
        let prefixes = [
            "",
            " ",
            "  ",
            "    ",
            "      ",
            "\t",
            "  \t",
            "\t  ",
            "\u{3000}",
            " \u{3000} ",
        ];
        let bodies = ["", "   ", "\t", "a", "fn f() {", "}", "中文", "a\u{2028}b"];

        // 1. 400 random documents covering spaces, tabs, full-width spaces,
        //    blank lines, trailing newlines, and U+2028 inside lines.
        for case in 0..400 {
            let line_count = next() % 30;
            let mut text = String::new();
            for i in 0..line_count {
                if i > 0 {
                    text.push(if next() % 11 == 0 { '\r' } else { '\n' });
                }
                text.push_str(prefixes[next() % prefixes.len()]);
                text.push_str(bodies[next() % bodies.len()]);
            }
            if next() % 3 == 0 {
                text.push('\n');
            }
            let tab_size = [0u32, 1, 2, 4, 8][case % 5];
            let buffer = Buffer::new(&text);
            let full = fold_ranges(&buffer, tab_size);
            for line in 0..=buffer.line_count() {
                let expected_start = full
                    .binary_search_by_key(&line, |f| f.start)
                    .ok()
                    .map(|i| full[i]);
                assert_eq!(
                    can_fold(&buffer, line, tab_size),
                    expected_start.is_some(),
                    "can_fold mismatch at line {line} of {text:?}"
                );
                assert_eq!(
                    fold_starting_at(&buffer, line, tab_size),
                    expected_start,
                    "fold_starting_at mismatch at line {line} of {text:?}"
                );
                let expected_for = if line < buffer.line_count() {
                    fold_set::fold_for(&full, line)
                } else {
                    None
                };
                assert_eq!(
                    fold_for(&buffer, line, tab_size),
                    expected_for,
                    "fold_for mismatch at line {line} of {text:?}"
                );
            }
            for &outer in &full {
                let expected_within: Vec<FoldRange> =
                    fold_set::within(&full, outer).copied().collect();
                assert_eq!(
                    fold_ranges_in(&buffer, outer.start..=outer.end, tab_size),
                    expected_within,
                    "fold_ranges_in mismatch for {outer:?} of {text:?}"
                );
            }
        }

        // 2. Multi-chunk document (> 8 KB) with lines crossing rope chunk seams.
        let mut big = String::new();
        for i in 0..300 {
            let spaces = " ".repeat((i % 5) * 2);
            if i % 7 == 0 {
                big.push_str(&spaces);
            } else {
                big.push_str(&format!("{spaces}let item_{i} = \"{}\";", "x".repeat(40)));
            }
            big.push('\n');
        }
        let buffer = Buffer::new(&big);
        let full = fold_ranges(&buffer, 4);
        for line in 0..buffer.line_count() {
            let expected = full
                .binary_search_by_key(&line, |f| f.start)
                .ok()
                .map(|i| full[i]);
            assert_eq!(can_fold(&buffer, line, 4), expected.is_some());
            assert_eq!(fold_starting_at(&buffer, line, 4), expected);
            assert_eq!(fold_for(&buffer, line, 4), fold_set::fold_for(&full, line));
        }
    }
}
