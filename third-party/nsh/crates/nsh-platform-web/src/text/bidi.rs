//! Visual order of the logical pieces of one laid-out line (UAX #9 L1/L2).
//! Levels are resolved for the whole paragraph, so an override, isolate or
//! weak type that starts before a wrap still applies on the next line; only
//! the reordering is per line. The pieces themselves stay logical: the DOM
//! shapes and orders the characters inside each resulting run.

use std::ops::Range;

use unicode_bidi::{BidiClass, BidiInfo, Level, ParagraphInfo};

use super::{Atom, AtomKind, LineBox, Part};

pub(super) struct VisualSlice {
    pub(super) piece: usize,
    pub(super) bytes: Range<usize>,
    pub(super) level: Level,
}

/// The visual runs of the lines a paragraph layout broke into.
#[derive(Debug)]
pub(super) struct BidiLines {
    needed: bool,
    lines: Vec<LineRuns>,
}

#[derive(Debug)]
struct LineRuns {
    /// Byte offset of the line's first piece in the paragraph text.
    start: usize,
    runs: Vec<VisualRun>,
}

/// One level run of a line, in visual order and in paragraph bytes.
#[derive(Debug, Clone)]
pub(super) struct VisualRun {
    pub(super) bytes: Range<usize>,
    pub(super) level: Level,
}

impl BidiLines {
    /// Resolves the levels of `atoms`' paragraphs once for all of `lines`.
    /// A purely LTR text keeps its logical order without asking for bidi.
    pub(super) fn new(
        atoms: &[Atom],
        rtl: bool,
        lines: &[LineBox],
        clamped: Option<usize>,
    ) -> Self {
        if !rtl
            && !atoms.iter().any(|atom| {
                atom.text.chars().any(|c| {
                    !c.is_ascii()
                        && matches!(
                            unicode_bidi::bidi_class(c),
                            BidiClass::R
                                | BidiClass::AL
                                | BidiClass::RLE
                                | BidiClass::LRE
                                | BidiClass::RLO
                                | BidiClass::LRO
                                | BidiClass::PDF
                                | BidiClass::LRI
                                | BidiClass::RLI
                                | BidiClass::FSI
                                | BidiClass::PDI
                        )
                })
            })
        {
            return Self {
                needed: false,
                lines: Vec::new(),
            };
        }
        let mut text = String::new();
        let mut offsets = Vec::with_capacity(atoms.len() + 1);
        for atom in atoms {
            offsets.push(text.len());
            match atom.kind {
                AtomKind::Newline => text.push('\n'),
                AtomKind::Attachment(..) => text.push(super::OBJECT),
                _ => text.push_str(&atom.text),
            }
        }
        offsets.push(text.len());
        let bidi = BidiInfo::new(&text, Some(if rtl { Level::rtl() } else { Level::ltr() }));
        let lines = lines
            .iter()
            .enumerate()
            .map(|(i, line)| {
                // A clamped line holds the rest of its paragraph, cut after
                // the layout knows how much of it the ellipsis leaves.
                let end = if clamped == Some(i) {
                    super::paragraph_end(atoms, line.end)
                } else {
                    line.end
                };
                // A line's trailing spaces do not take part in it.
                let mut end = end;
                while end > line.start && atoms[end - 1].kind == AtomKind::Space {
                    end -= 1;
                }
                let start = offsets[line.start];
                let end = offsets[end];
                LineRuns {
                    start,
                    runs: visual_runs(&bidi, start..end),
                }
            })
            .collect();
        Self {
            needed: true,
            lines,
        }
    }

    /// Whether the text needed bidi resolution.
    pub(super) fn needed(&self) -> bool {
        self.needed
    }

    /// The visual runs of line `i`, with the line's byte start.
    pub(super) fn line(&self, i: usize) -> Option<(usize, &[VisualRun])> {
        self.lines
            .get(i)
            .map(|line| (line.start, line.runs.as_slice()))
    }
}

/// The visual level runs of `line` within its paragraph, in visual order.
/// It reapplies L1 to the line's own levels only: the paragraph's levels
/// are already resolved, and copying them for every line would cost as
/// much as resolving the paragraph again.
///
/// This and [`reorder_levels`] follow unicode-bidi 0.3.18's private
/// `visual_runs_for_line` and `reorder_levels` (MIT OR Apache-2.0): its
/// public `BidiInfo::visual_runs` clones the levels of the whole text for
/// each line, which makes a long wrapped paragraph quadratic.
fn visual_runs(bidi: &BidiInfo<'_>, line: Range<usize>) -> Vec<VisualRun> {
    if line.is_empty() {
        return Vec::new();
    }
    let Some(paragraph) = paragraph_at(&bidi.paragraphs, line.start) else {
        return Vec::new();
    };
    let mut levels = bidi.levels[line.clone()].to_vec();
    reorder_levels(
        &bidi.original_classes[line.clone()],
        &mut levels,
        &bidi.text[line.clone()],
        paragraph.level,
    );
    let mut runs: Vec<Range<usize>> = Vec::new();
    let mut start = 0;
    let mut run_level = levels[0];
    let mut min_level = run_level;
    let mut max_level = run_level;
    for (i, &level) in levels.iter().enumerate().skip(1) {
        if level != run_level {
            runs.push(start..i);
            start = i;
            run_level = level;
            min_level = min_level.min(level);
            max_level = max_level.max(level);
        }
    }
    runs.push(start..levels.len());
    let Ok(floor) = min_level.new_lowest_ge_rtl() else {
        return Vec::new();
    };
    while max_level >= floor {
        let mut seq_start = 0;
        while seq_start < runs.len() {
            if levels[runs[seq_start].start] < max_level {
                seq_start += 1;
                continue;
            }
            let mut seq_end = seq_start + 1;
            while seq_end < runs.len() && levels[runs[seq_end].start] >= max_level {
                seq_end += 1;
            }
            runs[seq_start..seq_end].reverse();
            seq_start = seq_end;
        }
        if max_level.lower(1).is_err() {
            break;
        }
    }
    runs.into_iter()
        .map(|bytes| VisualRun {
            level: levels[bytes.start],
            bytes: line.start + bytes.start..line.start + bytes.end,
        })
        .collect()
}

/// UAX #9 L1: reset segment separators, paragraph separators, trailing
/// whitespace and explicit formatting characters to the paragraph level.
fn reorder_levels(classes: &[BidiClass], levels: &mut [Level], text: &str, paragraph: Level) {
    let mut reset_from = Some(0);
    let mut reset_to = None;
    let mut previous = paragraph;
    for (i, c) in text.char_indices() {
        let len = c.len_utf8();
        match classes[i] {
            // Segment separator, paragraph separator.
            BidiClass::B | BidiClass::S => {
                reset_to = Some(i + len);
                if reset_from.is_none() {
                    reset_from = Some(i);
                }
            }
            // Whitespace and isolate formatting.
            BidiClass::WS | BidiClass::FSI | BidiClass::LRI | BidiClass::RLI | BidiClass::PDI => {
                if reset_from.is_none() {
                    reset_from = Some(i);
                }
            }
            // Explicit embedding controls keep the level before them.
            BidiClass::RLE
            | BidiClass::LRE
            | BidiClass::RLO
            | BidiClass::LRO
            | BidiClass::PDF
            | BidiClass::BN => {
                if reset_from.is_none() {
                    reset_from = Some(i);
                }
                for level in &mut levels[i..i + len] {
                    *level = previous;
                }
            }
            _ => reset_from = None,
        }
        if let (Some(from), Some(to)) = (reset_from, reset_to) {
            for level in &mut levels[from..to] {
                *level = paragraph;
            }
            reset_from = None;
            reset_to = None;
        }
        previous = levels[i];
    }
    if let Some(from) = reset_from {
        for level in &mut levels[from..] {
            *level = paragraph;
        }
    }
}

/// The paragraph `offset` is in: the one starting at or before it.
fn paragraph_at(paragraphs: &[ParagraphInfo], offset: usize) -> Option<&ParagraphInfo> {
    let i = paragraphs.partition_point(|p| p.range.start <= offset);
    paragraphs.get(i.checked_sub(1)?)
}

/// Returns the intersections of `pieces` with `runs` (paragraph bytes) in
/// visual order. `start` is the paragraph byte offset of the line's first
/// piece. An attachment stands for U+FFFC in the bidi paragraph but has no
/// text bytes of its own to slice.
pub(super) fn visual_slices(pieces: &[Part], start: usize, runs: &[VisualRun]) -> Vec<VisualSlice> {
    if pieces.is_empty() {
        return Vec::new();
    }
    if runs.is_empty() {
        return whole_pieces(pieces, Level::ltr());
    }
    let mut ranges = Vec::with_capacity(pieces.len());
    let mut at = 0;
    for part in pieces {
        let from = at;
        at += if matches!(part.kind, AtomKind::Attachment(..)) {
            super::OBJECT.len_utf8()
        } else {
            part.text.len()
        };
        ranges.push(from..at);
    }
    let mut out = Vec::with_capacity(pieces.len());
    for run in runs {
        let bytes = run.bytes.start.saturating_sub(start)..run.bytes.end.saturating_sub(start);
        let first = ranges.partition_point(|range| range.end <= bytes.start);
        let last = ranges.partition_point(|range| range.start < bytes.end);
        for offset in 0..last.saturating_sub(first) {
            let i = if run.level.is_rtl() {
                last - 1 - offset
            } else {
                first + offset
            };
            let start = bytes.start.max(ranges[i].start);
            let end = bytes.end.min(ranges[i].end);
            if start >= end {
                continue;
            }
            out.push(VisualSlice {
                piece: i,
                bytes: start - ranges[i].start..end - ranges[i].start,
                level: run.level,
            });
        }
    }
    out
}

/// Resolve each retained edge at its original position in the paragraph.
/// The marker separates them in the paragraph's direction.
pub(super) fn clamped_visual_slices(
    pieces: &[Part],
    start: usize,
    runs: &[VisualRun],
    rtl: bool,
) -> Vec<VisualSlice> {
    let marker = pieces
        .iter()
        .rposition(|p| p.ellipsis)
        .expect("clamped line");
    let prefix = &pieces[..marker];
    let suffix = &pieces[marker + 1..];
    let mut out = visual_slices(prefix, start, runs);
    let slice = VisualSlice {
        piece: marker,
        bytes: 0..pieces[marker].text.len(),
        level: if rtl { Level::rtl() } else { Level::ltr() },
    };
    if rtl {
        out.insert(0, slice);
    } else {
        out.push(slice);
    }
    if !suffix.is_empty() {
        let end = runs.iter().map(|r| r.bytes.end).max().unwrap_or(start);
        let bytes: usize = suffix
            .iter()
            .map(|p| match p.kind {
                AtomKind::Attachment(..) => super::OBJECT.len_utf8(),
                _ => p.text.len(),
            })
            .sum();
        let mut tail = visual_slices(suffix, end.saturating_sub(bytes), runs);
        for part in &mut tail {
            part.piece += marker + 1;
        }
        if rtl {
            tail.extend(out);
            return tail;
        }
        out.extend(tail);
    }
    out
}

pub(super) fn whole_pieces(pieces: &[Part], level: Level) -> Vec<VisualSlice> {
    pieces
        .iter()
        .enumerate()
        .map(|(piece, part)| VisualSlice {
            piece,
            bytes: 0..part.text.len(),
            level,
        })
        .collect()
}
