//! Transfers a side's cached syntax colors across exact text edits.

use ropey::Rope;

use super::model::DiffModel;
use crate::editor::{
    EditorTextEdit, EditorTextPoint,
    highlight::{Highlighter, LineEdit},
};

/// Updates the rope and parser in reverse edit order so each edit can
/// use its positions in the original text. Only the changed middle is diffed.
pub(super) fn edit(highlighter: &mut Highlighter, rope: &mut Rope, old: &str, new: &str) {
    let (first_line, first) = old
        .split_inclusive('\n')
        .zip(new.split_inclusive('\n'))
        .take_while(|(old, new)| old == new)
        .fold((0, 0), |(lines, bytes), (line, _)| {
            (lines + 1, bytes + line.len())
        });
    let suffix = old[first..]
        .split_inclusive('\n')
        .rev()
        .zip(new[first..].split_inclusive('\n').rev())
        .take_while(|(old, new)| old == new)
        .map(|(line, _)| line.len())
        .sum::<usize>();
    let old_middle = &old[first..old.len() - suffix];
    let new_middle = &new[first..new.len() - suffix];
    let changes = DiffModel::compute(old_middle, new_middle);
    for hunk in changes.hunks.iter().rev() {
        let old_bytes = changes.old_bytes(old_middle, hunk.old.clone());
        let new_bytes = changes.new_bytes(new_middle, hunk.new.clone());
        let before = &old_middle[old_bytes.clone()];
        let after = &new_middle[new_bytes];
        let line = first_line + hunk.old.start;
        let start_byte = first + old_bytes.start;
        let edit = EditorTextEdit {
            first_line: line,
            old_line_count: hunk.old.len(),
            new_line_count: hunk.new.len(),
            start_byte,
            old_end_byte: start_byte + before.len(),
            new_end_byte: start_byte + after.len(),
            start: EditorTextPoint::new(line, 0),
            old_end: end_point(line, before),
            new_end: end_point(line, after),
        };
        let kept = before
            .lines()
            .zip(after.lines())
            .map(|(old, new)| kept_line(old, new));
        highlighter.edited_replacing_lines(edit, kept);
        let chars = rope.byte_to_char(edit.start_byte)..rope.byte_to_char(edit.old_end_byte);
        rope.remove(chars);
        rope.insert(rope.byte_to_char(edit.start_byte), after);
    }
}

fn end_point(first_line: usize, text: &str) -> EditorTextPoint {
    let newlines = text.bytes().filter(|byte| *byte == b'\n').count();
    let column = text
        .rsplit_once('\n')
        .map_or(text.len(), |(_, tail)| tail.len());
    EditorTextPoint::new(first_line + newlines, column)
}

fn kept_line(old: &str, new: &str) -> Option<LineEdit> {
    let prefix = old
        .bytes()
        .zip(new.bytes())
        .take_while(|(old, new)| old == new)
        .count();
    let start = old.floor_char_boundary(prefix);
    let suffix = old[start..]
        .bytes()
        .rev()
        .zip(new[start..].bytes().rev())
        .take_while(|(old, new)| old == new)
        .count();
    let rest = old.len() - old.ceil_char_boundary(old.len() - suffix);
    (start > 0 || rest > 0).then_some(LineEdit {
        start,
        tail: new.len() - rest,
        rest,
        old_len: Some(old.len()),
    })
}
