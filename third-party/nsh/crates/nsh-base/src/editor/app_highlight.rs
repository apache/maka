//! The app's highlighting: decorations with a `token` color their text as
//! the built-in highlighter colors that kind of token, in place of what
//! the highlighter found there (`Highlighter::tokens`, which this leaves
//! alone), their `class` / `style` over it. And the lookup of a row's
//! decorations among many (semantic tokens are thousands of short ones).

use std::ops::Range;

use super::{
    EditorDecoration,
    buffer::Change,
    diagnostics::{self, Mark},
};
use crate::syntax::Token;

/// The bytes a short mark spans at most. A row looks for the short marks
/// over it among those starting this far before it (by start, two binary
/// searches); the longer ones (a region, a whole-file mark: few) are
/// looked through one by one. One reach for every mark, the longest's,
/// would make a single whole-file mark look through all of them for each
/// row.
pub(crate) const SHORT_LIMIT: usize = 256;

/// Which of a list of marks (sorted by start) are long: more than
/// [`SHORT_LIMIT`] bytes. Kept beside the marks, set again with them
/// ([`Self::of`]) and carried through their edits ([`Self::adjust`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Reach {
    /// The long marks' indexes, ascending.
    long: Vec<usize>,
}

impl Reach {
    /// The long ones of `marks`.
    pub(crate) fn of<T>(marks: &[Mark<T>]) -> Reach {
        Reach {
            long: long_from(marks, 0).collect(),
        }
    }

    /// Carries `marks` through `changes` ([`diagnostics::adjust_from`]),
    /// and which are long with them. The marks ending before the first
    /// change stay as they are: the short ones starting more than
    /// [`SHORT_LIMIT`] bytes before it, and the long ones among them that
    /// end before it.
    pub(crate) fn adjust<T>(&mut self, marks: &mut [Mark<T>], changes: &[Change]) {
        let Some(first) = changes.iter().map(|change| change.range.start).min() else {
            return;
        };
        let short = marks.partition_point(|m| m.range.start.saturating_add(SHORT_LIMIT) < first);
        let from = self
            .long
            .iter()
            .copied()
            .take_while(|&i| i < short)
            .find(|&i| marks[i].range.end >= first)
            .unwrap_or(short);
        diagnostics::adjust_from(marks, from, changes);
        // The marks from `from` on moved, grew or shrank, and may have been
        // sorted again: which of them are long is found again.
        self.long.truncate(self.long.partition_point(|&i| i < from));
        self.long.extend(long_from(marks, from));
    }
}

/// The indexes of the long marks from `from` on.
fn long_from<T>(marks: &[Mark<T>], from: usize) -> impl Iterator<Item = usize> {
    marks[from..]
        .iter()
        .enumerate()
        .filter(|(_, m)| m.range.len() > SHORT_LIMIT)
        .map(move |(k, _)| from + k)
}

/// The marks (with their indexes, by start) that can overlap bytes
/// `low..=high`: every one starting up to `high` and ending at `low` or
/// after, among a few others that end before it. The short ones are
/// those starting at most [`SHORT_LIMIT`] bytes before `low` (two binary
/// searches, however many marks there are); the long ones starting before
/// those (`reach`, from [`Reach::of`] for `marks`) are looked through.
/// Decorations, diagnostics (their tags) and labels are looked up alike.
pub(crate) fn near<'a, T>(
    marks: &'a [Mark<T>],
    reach: &'a Reach,
    low: usize,
    high: usize,
) -> impl Iterator<Item = (usize, &'a Mark<T>)> {
    let floor = low.saturating_sub(SHORT_LIMIT);
    let from = marks.partition_point(|m| m.range.start < floor);
    let to = marks.partition_point(|m| m.range.start <= high).max(from);
    // Every long mark before `from` starts before every mark from it, so
    // they come first and the whole stays by start.
    let long = &reach.long[..reach.long.partition_point(|&i| i < from)];
    long.iter()
        .map(move |&i| (i, &marks[i]))
        .filter(move |(_, m)| m.range.end >= low)
        .chain(
            marks[from..to]
                .iter()
                .enumerate()
                .map(move |(k, m)| (from + k, m)),
        )
}

/// The app's token over `span` (buffer bytes): the innermost decoration's
/// among `over` (indexes into `marks` with their ranges, by start) that
/// covers it and has one.
pub(crate) fn token(
    over: &[(usize, Range<usize>)],
    marks: &[Mark<usize>],
    items: &[EditorDecoration],
    span: Range<usize>,
) -> Option<Token> {
    // By start, an inner decoration comes after the ones around it.
    over.iter()
        .rev()
        .filter(|(_, r)| r.start <= span.start && r.end >= span.end)
        .find_map(|(i, _)| items.get(marks[*i].item).and_then(|d| d.token))
        .map(|t| t.syntax())
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::editor::{
        buffer::{Buffer, EditKind},
        types::Selections,
    };

    fn mark(range: Range<usize>) -> Mark<()> {
        Mark { range, item: () }
    }

    /// Every `step` bytes a mark `len` long, among them one over the whole
    /// `len` bytes and one long one in the middle; sorted as resolved marks
    /// are.
    fn marks(total: usize, step: usize, len: usize) -> Vec<Mark<()>> {
        let mut marks: Vec<Mark<()>> = (0..total / step)
            .map(|k| mark(k * step..k * step + len))
            .collect();
        marks.push(mark(0..total));
        marks.push(mark(total / 2..total / 2 + 3 * SHORT_LIMIT));
        marks.sort_by_key(|m| (m.range.start, m.range.end));
        marks
    }

    fn overlaps(m: &Mark<()>, low: usize, high: usize) -> bool {
        m.range.start <= high && m.range.end >= low
    }

    #[test]
    fn a_whole_file_mark_and_many_short_ones_are_found_in_order() {
        let total = 100_000;
        let marks = marks(total, 10, 5);
        let reach = Reach::of(&marks);
        assert_eq!(reach.long.len(), 2);
        for (low, high) in [
            (0, 0),
            (5, 5),
            (17, 40),
            (total / 2 - 1, total / 2 + 10),
            (
                total / 2 + 2 * SHORT_LIMIT,
                total / 2 + 2 * SHORT_LIMIT + 80,
            ),
            (total / 2 + 3 * SHORT_LIMIT, total / 2 + 3 * SHORT_LIMIT),
            (
                total / 2 + 3 * SHORT_LIMIT + 1,
                total / 2 + 3 * SHORT_LIMIT + 9,
            ),
            (total - 30, total),
            (total, total + 5),
        ] {
            let found: Vec<usize> = near(&marks, &reach, low, high)
                .filter(|(_, m)| overlaps(m, low, high))
                .map(|(i, _)| i)
                .collect();
            let all: Vec<usize> = (0..marks.len())
                .filter(|&i| overlaps(&marks[i], low, high))
                .collect();
            assert_eq!(found, all, "{low}..={high}");
            // The whole-file mark costs a row one look, not every mark
            // before it: the row's own and those 256 bytes before it.
            let looked = near(&marks, &reach, low, high).count();
            assert!(
                looked <= (high - low) / 10 + SHORT_LIMIT / 10 + 4,
                "{looked}"
            );
        }
    }

    #[test]
    fn edits_keep_which_marks_are_long() {
        let text = "x".repeat(4 * SHORT_LIMIT);
        let mut buffer = Buffer::new(&text);
        let mut marks = vec![
            mark(0..4 * SHORT_LIMIT),
            mark(10..20),
            mark(SHORT_LIMIT..2 * SHORT_LIMIT),
            mark(3 * SHORT_LIMIT..3 * SHORT_LIMIT + 4),
        ];
        let mut reach = Reach::of(&marks);
        let selections = Selections::default();
        let edit = |buffer: &mut Buffer, range: Range<usize>, with: &str| {
            buffer.edit(
                vec![(range, with.to_owned())],
                &selections,
                &selections,
                EditKind::Other,
            )
        };
        // Typed into the short mark at 256: it grows past the limit.
        let changes = edit(
            &mut buffer,
            SHORT_LIMIT + 1..SHORT_LIMIT + 1,
            &"y".repeat(8),
        );
        reach.adjust(&mut marks, &changes);
        assert_eq!(reach, Reach::of(&marks));
        assert_eq!(reach.long, vec![0, 2]);
        // Most of the whole mark deleted: it is short now.
        let changes = edit(&mut buffer, 30..4 * SHORT_LIMIT, "");
        reach.adjust(&mut marks, &changes);
        assert_eq!(reach, Reach::of(&marks));
        assert!(reach.long.is_empty());
        let low = 12;
        let found: Vec<usize> = near(&marks, &reach, low, low)
            .filter(|(_, m)| overlaps(m, low, low))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(found, vec![0, 1]);
    }

    /// What finding each row's marks costs with a whole-file mark among
    /// many short ones, against one reach of the longest mark's length
    /// (ignored; it prints):
    /// `cargo test --release -p nsh-base --lib bench_decoration_near_with_long_span -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_decoration_near_with_long_span() {
        const ROW: usize = 40;
        let total = 8_000_000;
        let marks = marks(total, 8, 4);
        let reach = Reach::of(&marks);
        let rows: Vec<usize> = (0..10_000).map(|k| k * (total / 10_000)).collect();
        let start = Instant::now();
        let mut buckets = 0;
        for &low in &rows {
            buckets += near(&marks, &reach, low, low + ROW).count();
        }
        let two = start.elapsed();
        // One reach, the longest mark's: every row looks from the start.
        let longest = marks.iter().map(|m| m.range.len()).max().unwrap_or(0);
        let start = Instant::now();
        let mut single = 0;
        for &low in &rows {
            let from = marks.partition_point(|m| m.range.start.saturating_add(longest) < low);
            let to = marks.partition_point(|m| m.range.start <= low + ROW);
            single += marks[from..to.max(from)]
                .iter()
                .filter(|m| m.range.end >= low)
                .count();
        }
        let one = start.elapsed();
        println!(
            "\n{} marks, {} rows: two buckets {two:?} ({buckets} looked at), one reach {one:?} ({single} overlapping)",
            marks.len(),
            rows.len()
        );
    }
}
