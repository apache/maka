//! What `onChange` says changed: the separate edits between the text the
//! app knows (reported to it, or set by it) and the text now.
//!
//! The buffer's [`Change`]s apply one after another, each in the text the
//! earlier ones left, and undoing a run of typing gives one per keystroke.
//! An app keeping its own copy of the text needs them in the text it has:
//! ranges of the old text that do not overlap.

use std::ops::Range;

use super::{
    buffer::{Buffer, Change},
    data::{EditorEdit, EditorPosition, EditorRange},
};

/// The changes made since the app last knew the text.
pub(crate) struct EditLog {
    /// The text the app knows (shares the buffer's rope, not a copy).
    known: Buffer,
    changes: Vec<Change>,
}

impl EditLog {
    pub(crate) fn new(buffer: &Buffer) -> EditLog {
        EditLog {
            known: buffer.snapshot(),
            changes: Vec::new(),
        }
    }

    /// `changes` were made to the buffer.
    pub(crate) fn push(&mut self, changes: &[Change]) {
        self.changes.extend_from_slice(changes);
    }

    /// The app knows the text of `buffer` (it set it).
    pub(crate) fn reset(&mut self, buffer: &Buffer) {
        *self = EditLog::new(buffer);
    }

    /// The edits that turn the text the app knows into the text of
    /// `buffer`, last in the text first; from now on the app knows it.
    pub(crate) fn take(&mut self, buffer: &Buffer) -> Vec<EditorEdit> {
        let old = &self.known;
        let mut positions = Positions::new(old);
        let hunks = merge(&self.changes);
        let mut edits: Vec<EditorEdit> = Vec::with_capacity(hunks.len());
        for (was, now) in hunks.into_iter().rev() {
            let new = buffer.rope().byte_slice(now);
            // Undone within one report: nothing changed there.
            if was.len() == new.len_bytes() && old.rope().byte_slice(was.clone()) == new {
                continue;
            }
            // What is typed at every caret, or replaces every match, is one
            // text they share.
            let text = match edits.last() {
                Some(last) if new == *last.text => last.text.clone(),
                _ => new.to_string().into(),
            };
            let end = positions.at(was.end);
            let start = positions.at(was.start);
            edits.push(EditorEdit::new(EditorRange::new(start, end), text));
        }
        self.reset(buffer);
        edits
    }
}

/// The positions of offsets of `text` asked for last first: each is found
/// from the one before it, so only the first in a chunk of the rope takes a
/// lookup from the rope's root.
struct Positions<'a> {
    text: &'a Buffer,
    chunk: &'a str,
    /// Where `chunk` starts in the text.
    start: usize,
    /// The last offset asked for, in `chunk`, and its position.
    last: usize,
    position: EditorPosition,
}

impl<'a> Positions<'a> {
    fn new(text: &'a Buffer) -> Self {
        Positions {
            text,
            chunk: "",
            start: usize::MAX,
            last: 0,
            position: EditorPosition::new(0, 0),
        }
    }

    /// The position of `offset`, a char boundary not after the last one.
    fn at(&mut self, offset: usize) -> EditorPosition {
        if offset < self.start {
            (self.chunk, self.start, ..) = self.text.rope().chunk_at_byte(offset);
            self.position = self.text.position(offset);
            self.last = offset - self.start;
            return self.position;
        }
        let (before, rest) = self.chunk.split_at(offset - self.start);
        let between = &rest[..self.last - before.len()];
        let breaks = between.bytes().filter(|&byte| byte == b'\n').count();
        self.position = if breaks == 0 {
            let EditorPosition { line, column } = self.position;
            EditorPosition::new(line, column - utf16_len(between))
        } else if let Some(at) = before.rfind('\n') {
            let line = self.position.line - breaks as u32;
            EditorPosition::new(line, utf16_len(&before[at + 1..]))
        } else {
            // The line starts in an earlier chunk.
            self.text.position(offset)
        };
        self.last = before.len();
        self.position
    }
}

fn utf16_len(text: &str) -> u32 {
    text.encode_utf16().count() as u32
}

/// A replaced range, placed by the distance to the one before it, so what
/// lies after a change does not have to move with it.
#[derive(Clone, Copy)]
struct Hunk {
    /// The unchanged bytes between the hunk before (or the text's start)
    /// and this one.
    gap: usize,
    /// Its bytes in the old text.
    old: usize,
    /// Its bytes in the new text.
    new: usize,
}

/// The ranges `changes`, applied in order, replaced in the text before
/// them, each with its range in the text after them: ascending, those that
/// touch joined.
///
/// The hunks are split at the place of the last change, and a change moves
/// that split to its own place. Changes come in runs across the text (every
/// match of a replacement forwards, its undo backwards, every caret's
/// keystroke in turn), so each moves it by a hunk or so and the whole list
/// takes linear time.
fn merge(changes: &[Change]) -> Vec<(Range<usize>, Range<usize>)> {
    // The hunks before the split, in order, and after it, the nearest last.
    let mut before: Vec<Hunk> = Vec::new();
    let mut after: Vec<Hunk> = Vec::new();
    // Where the last hunk of `before` ends, in the text so far.
    let mut at = 0;
    for change in changes {
        let Range { start, end } = change.range;
        while at >= start
            && let Some(hunk) = before.pop()
        {
            at -= hunk.gap + hunk.new;
            after.push(hunk);
        }
        while let Some(&hunk) = after.last()
            && at + hunk.gap + hunk.new < start
        {
            at += hunk.gap + hunk.new;
            before.push(hunk);
            after.pop();
        }
        // Every hunk of `before` now ends short of the change. Those of
        // `after` it touches become one with it: `low..high` of the text so
        // far, which were `old` bytes. `from` is where the gap of the hunk
        // that stays next counts from.
        let (mut low, mut high, mut old, mut from) = (start, start, 0, at);
        if let Some(&hunk) = after.last()
            && at + hunk.gap <= end
        {
            after.pop();
            let first = at + hunk.gap;
            low = low.min(first);
            high = first + hunk.new;
            old = first - low + hunk.old;
            while let Some(&next) = after.last()
                && high + next.gap <= end
            {
                after.pop();
                high += next.gap + next.new;
                old += next.gap + next.old;
            }
            from = high;
        }
        if high < end {
            old += end - high;
            high = end;
        }
        if let Some(next) = after.last_mut() {
            next.gap -= high - from;
        }
        let new = start - low + change.new_len + high - end;
        before.push(Hunk {
            gap: low - at,
            old,
            new,
        });
        at = low + new;
    }
    let (mut was, mut now) = (0, 0);
    before
        .into_iter()
        .chain(after.into_iter().rev())
        .map(|hunk| {
            let (old, new) = (was + hunk.gap, now + hunk.gap);
            (was, now) = (old + hunk.old, new + hunk.new);
            (old..was, new..now)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{
        super::{
            buffer::EditKind,
            types::{Selection, Selections},
        },
        *,
    };

    fn caret() -> Selections {
        Selections::single(Selection::caret(0))
    }

    fn change(range: Range<usize>, new_len: usize) -> Change {
        Change { range, new_len }
    }

    /// Edits `buffer` as a command does: `edits` are of the text as it is.
    fn edit(buffer: &mut Buffer, log: &mut EditLog, edits: &[(Range<usize>, &str)]) {
        let edits = edits
            .iter()
            .map(|(range, text)| (range.clone(), text.to_string()))
            .collect();
        log.push(&buffer.edit(edits, &caret(), &caret(), EditKind::Other));
    }

    /// `edits` applied to `text` one after another, as an app does.
    fn apply(text: &str, edits: &[EditorEdit]) -> String {
        let mut buffer = Buffer::new(text);
        for edit in edits {
            let range = buffer.offset_of(edit.range.start)..buffer.offset_of(edit.range.end);
            buffer.edit(
                vec![(range, edit.text.to_string())],
                &caret(),
                &caret(),
                EditKind::Other,
            );
        }
        buffer.text()
    }

    #[test]
    fn changes_are_given_in_the_old_text() {
        // Two carets typing "ab", each keystroke at both.
        let typed = [
            change(2..2, 1),
            change(11..11, 1),
            change(3..3, 1),
            change(13..13, 1),
        ];
        assert_eq!(merge(&typed), [(2..2, 2..4), (10..10, 12..14)]);
        // And its undo: backwards.
        let undone = [
            change(13..14, 0),
            change(3..4, 0),
            change(11..12, 0),
            change(2..3, 0),
        ];
        assert_eq!(merge(&undone), [(2..4, 2..2), (12..14, 10..10)]);
        // A replacement over two earlier ones and the text between them.
        let covering = [change(2..3, 2), change(6..6, 1), change(1..9, 1)];
        assert_eq!(merge(&covering), [(1..7, 1..2)]);
        // One inside an earlier one, and one that ends where it starts.
        assert_eq!(merge(&[change(4..4, 6), change(6..8, 1)]), [(4..4, 4..9)]);
        assert_eq!(merge(&[change(4..5, 1), change(2..4, 0)]), [(2..5, 2..3)]);
        // At the start of the text, all of it deleted between two hunks.
        assert_eq!(
            merge(&[change(0..2, 0), change(1..2, 0), change(0..1, 0)]),
            [(0..4, 0..0)]
        );
        assert_eq!(merge(&[]), []);
    }

    #[test]
    fn edits_are_last_first_with_utf16_columns() {
        let mut buffer = Buffer::new("a 😀 b\nb");
        let mut log = EditLog::new(&buffer);
        edit(&mut buffer, &mut log, &[(7..8, "cc"), (9..10, "")]);
        let position = EditorRange::new;
        let at = super::super::data::EditorPosition::new;
        assert_eq!(
            log.take(&buffer),
            [
                EditorEdit::new(position(at(1, 0), at(1, 1)), ""),
                EditorEdit::new(position(at(0, 5), at(0, 6)), "cc"),
            ]
        );
        // The app knows the text now.
        assert_eq!(log.take(&buffer), []);
        // Taken back before the app heard of it.
        edit(&mut buffer, &mut log, &[(0..1, "z")]);
        log.push(&buffer.undo().unwrap().0);
        assert_eq!(log.take(&buffer), []);
    }

    /// Whatever is edited, undone and redone between two reports, the edits
    /// turn the old text into the new one, apart and last first.
    #[test]
    fn edits_rebuild_the_text() {
        let mut seed = 7u64;
        let mut random = move |below: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % below as u64) as usize
        };
        let texts = ["", "x", "yz", "\n", "é", "😀\n", "long text"];
        let mut buffer = Buffer::new("fn main() {\n    let 名 = \"😀\";\n}\n");
        let mut log = EditLog::new(&buffer);
        for _ in 0..4000 {
            let old = buffer.text();
            for _ in 0..random(5) {
                match random(6) {
                    0 => {
                        if let Some((changes, _)) = buffer.undo() {
                            log.push(&changes);
                        }
                    }
                    1 => {
                        if let Some((changes, _)) = buffer.redo() {
                            log.push(&changes);
                        }
                    }
                    _ => {
                        let mut edits = Vec::new();
                        let mut from = 0;
                        while edits.len() < 4 && from <= buffer.len() {
                            let start = buffer.clip(from + random(12));
                            let end = buffer.clip(start + random(5)).max(start);
                            if start < from || end > buffer.len() {
                                break;
                            }
                            edits.push((start..end, texts[random(texts.len())]));
                            from = end + 1;
                        }
                        edit(&mut buffer, &mut log, &edits);
                    }
                }
            }
            let edits = log.take(&buffer);
            for pair in edits.windows(2) {
                assert!(pair[1].range.end < pair[0].range.start, "{pair:?}");
            }
            assert_eq!(apply(&old, &edits), buffer.text());
        }
    }

    /// Positions found one from another are those the buffer finds, across
    /// the chunks of its rope: short lines, one longer than a chunk, and
    /// chars other text tools break lines at.
    #[test]
    fn positions_match_the_buffers() {
        let long = "名 = 😀, ".repeat(2_000);
        let mut text = "let 名 = \"😀\";\n\nplain ascii\n".repeat(400);
        text += &long;
        let others = text.clone() + &"a\u{2028}b\u{0C}é\n".repeat(400);
        for text in [text.as_str(), &others, "one\ntwo", "\n", ""] {
            let buffer = Buffer::new(text);
            for step in [1, 3, 700, 5_000] {
                let mut positions = Positions::new(&buffer);
                for offset in (0..=text.len()).rev().step_by(step) {
                    if text.is_char_boundary(offset) {
                        let position = positions.at(offset);
                        assert_eq!(position, buffer.position(offset), "at {offset}");
                        assert_eq!(position, positions.at(offset));
                    }
                }
            }
        }
    }

    /// Replacing every match of a big text and undoing it stays linear.
    #[test]
    #[ignore = "a measurement"]
    fn bench_many_edits() {
        let line = "let value = compute(value, 1);\n";
        for lines in [1_000, 10_000, 100_000] {
            let mut buffer = Buffer::new(&line.repeat(lines));
            let mut log = EditLog::new(&buffer);
            let edits: Vec<_> = (0..lines)
                .map(|i| (i * line.len() + 4..i * line.len() + 9, "amount"))
                .collect();
            edit(&mut buffer, &mut log, &edits);
            let start = std::time::Instant::now();
            assert_eq!(log.take(&buffer).len(), lines);
            let forwards = start.elapsed();
            log.push(&buffer.undo().unwrap().0);
            let start = std::time::Instant::now();
            assert_eq!(log.take(&buffer).len(), lines);
            println!("{lines} edits: {forwards:?}, undone {:?}", start.elapsed());
            let mut times: Vec<_> = (0..200)
                .map(|i| {
                    edit(&mut buffer, &mut log, &[(i * 40..i * 40, "x")]);
                    let start = std::time::Instant::now();
                    assert_eq!(log.take(&buffer).len(), 1);
                    start.elapsed()
                })
                .collect();
            times.sort_unstable();
            println!("  one edit: {:?}", times[100]);
        }
    }
}
