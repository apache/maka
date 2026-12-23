//! Where a diff's rows are: each row's height (its wrapped lines, the
//! taller side's in a split row, and the annotations under it), their tops
//! for placing and finding rows, and how a long line wraps at a column
//! count (the font is monospaced: a character is a column).

use std::ops::Range;

use nsh_core::prelude::*;
use unicode_segmentation::GraphemeCursor;

use super::controller::{Span, char_columns};
use crate::editor::line_break::text_break;

/// The rows' tops and their texts' heights.
///
/// Prefix sums live in a 1-indexed Fenwick tree (`bit`) in `f64`, so updating
/// one row's extra height (e.g. an annotation laying out) takes O(log N)
/// instead of rebuilding all N row tops, while `top` and `row_at` stay
/// O(log N) and `height` is O(1).
#[derive(Debug, Clone, Default)]
pub(crate) struct Geometry {
    /// 1-indexed Fenwick tree of per-row total heights (`text[i] + extra[i]`).
    bit: Vec<f64>,
    /// The height of each row's lines: its annotations start below them.
    text: Vec<Points>,
    /// Extra height below each row's lines (annotations and terminal action rows).
    extra: Vec<Points>,
    /// Sum of every row's height.
    total: f64,
}

impl PartialEq for Geometry {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text && self.extra == other.extra
    }
}

impl Geometry {
    /// Rows of `lines[i]` wrapped lines (at least one) of `line_height`,
    /// and `extra[i]` below them (annotations; missing is none).
    pub(crate) fn new(lines: &[u32], extra: &[Points], line_height: Points) -> Geometry {
        let n = lines.len();
        let mut bit = vec![0.0_f64; n + 1];
        let mut text = Vec::with_capacity(n);
        let mut extras = Vec::with_capacity(n);
        let mut total = 0.0_f64;
        for (row, count) in lines.iter().enumerate() {
            let height = line_height * (*count).max(1) as f32;
            let row_extra = extra.get(row).copied().unwrap_or(Points::ZERO);
            text.push(height);
            extras.push(row_extra);
            let row_h = f64::from(height.0) + f64::from(row_extra.0);
            total += row_h;
            let i = row + 1;
            bit[i] += row_h;
            let parent = i + i.isolate_lowest_one();
            if parent <= n {
                bit[parent] += bit[i];
            }
        }
        Geometry {
            bit,
            text,
            extra: extras,
            total,
        }
    }

    /// Updates row `row`'s extra height in O(log N). Returns whether it changed.
    pub(crate) fn set_extra(&mut self, row: usize, extra: Points) -> bool {
        let Some(slot) = self.extra.get_mut(row) else {
            return false;
        };
        if *slot == extra {
            return false;
        }
        let delta = f64::from(extra.0) - f64::from(slot.0);
        *slot = extra;
        self.total += delta;
        let n = self.text.len();
        let mut i = row + 1;
        while i <= n {
            self.bit[i] += delta;
            i += i.isolate_lowest_one();
        }
        true
    }

    /// How many rows there are.
    pub(crate) fn rows(&self) -> usize {
        self.text.len()
    }

    /// The top of row `row` (the bottom of the last past the end).
    pub(crate) fn top(&self, row: usize) -> Points {
        let n = self.text.len();
        if row >= n {
            return px(self.total as f32);
        }
        let mut sum = 0.0_f64;
        let mut i = row;
        while i > 0 {
            sum += self.bit[i];
            i -= i.isolate_lowest_one();
        }
        px(sum as f32)
    }

    /// The height of row `row`'s lines.
    pub(crate) fn text_height(&self, row: usize) -> Points {
        self.text.get(row).copied().unwrap_or(Points::ZERO)
    }

    /// The height of every row.
    pub(crate) fn height(&self) -> Points {
        px(self.total as f32)
    }

    /// The row at `y` (the first above 0, the last below the end); 0 when
    /// there are none.
    pub(crate) fn row_at(&self, y: Points) -> usize {
        let n = self.text.len();
        if n == 0 || y.0 < 0.0 {
            return 0;
        }
        let target = f64::from(y.0);
        let mut idx = 0usize;
        let mut acc = 0.0_f64;
        let mut step = n.next_power_of_two();
        while step > 0 {
            let next = idx + step;
            if next < n && acc + self.bit[next] <= target {
                idx = next;
                acc += self.bit[next];
            }
            step >>= 1;
        }
        idx
    }

    /// The rows between `y` and `y + height`, `overscan` more each way.
    pub(crate) fn range(&self, y: Points, height: Points, overscan: usize) -> Range<usize> {
        if self.text.is_empty() {
            return 0..0;
        }
        let first = self.row_at(y).saturating_sub(overscan);
        let last = (self.row_at(y + height) + 1 + overscan).min(self.text.len());
        first.min(last)..last
    }
}

/// Where each wrapped line of `text` (tabs expanded) starts, in bytes, at
/// `columns` a line, as the editor wraps its rows: at the last break
/// opportunity that fits ([`text_break`]: between ASCII chars after
/// whitespace, elsewhere where Unicode's line breaking allows), else at the
/// edge between graphemes; never inside a grapheme, nor after the
/// indentation alone, and whitespace past the edge hangs there rather than
/// starting a line. The first is 0.
pub(crate) fn wrap_starts(text: &str, columns: usize) -> Vec<usize> {
    let columns = columns.max(1);
    let mut starts = vec![0];
    let lead = text.len() - text.trim_start_matches([' ', '\t']).len();
    let ascii = text.is_ascii();
    let mut line_start = 0;
    let mut count = 0;
    // An ASCII line's last break opportunity: just after the last
    // whitespace past the indentation. Other lines look for theirs when a
    // line overflows: most fit, and pay nothing for it.
    let mut break_at: Option<usize> = None;
    // By char, not grapheme: segmenting every line that wraps costs more
    // than the rest of wrapping it. Graphemes matter only where a line
    // overflows.
    for (at, c) in text.char_indices() {
        let blank = c.is_whitespace();
        let width = char_columns(c);
        // A line may still overflow with what moved down: wrap again. A
        // line of only zero-width chars is no use: they stay on.
        while !blank && count > 0 && count + width > columns {
            // The grapheme `c` is in overflows: the edge is before it.
            let edge = if ascii {
                at
            } else {
                grapheme_start(text, line_start, at)
            };
            if edge <= line_start {
                // One grapheme wider than the line: it stays whole.
                break;
            }
            let found = if ascii {
                break_at.filter(|b| *b > line_start)
            } else {
                text_break(text, line_start, 0, line_start.max(lead), edge, true)
            };
            let start = found.unwrap_or(edge);
            starts.push(start);
            count = text[start..at].chars().map(char_columns).sum();
            line_start = start;
            break_at = None;
        }
        count += width;
        if ascii && blank && at + 1 > lead {
            break_at = Some(at + 1);
        }
    }
    starts
}

/// The start of the grapheme `at` (a char's offset) is in, found from
/// `line_start`, a grapheme's start: no further back than the line.
fn grapheme_start(text: &str, line_start: usize, at: usize) -> usize {
    let line = &text[line_start..];
    let mut cursor = GraphemeCursor::new(at - line_start, line.len(), true);
    if cursor.is_boundary(line, 0).unwrap_or(true) {
        return at;
    }
    cursor
        .prev_boundary(line, 0)
        .ok()
        .flatten()
        .map_or(line_start, |offset| line_start + offset)
}

/// How many lines `text` (tabs expanded) wraps into at `columns`.
pub(crate) fn wrapped_lines(text: &str, columns: usize) -> usize {
    // Most lines fit: a byte is at least a character.
    if text.len() <= columns {
        return 1;
    }
    wrap_starts(text, columns).len()
}

/// `spans` cut into the wrapped lines that start at `starts` (byte offsets
/// into their joined text, as [`wrap_starts`] gives them).
pub(crate) fn wrap_spans(spans: Vec<Span>, starts: &[usize]) -> Vec<Vec<Span>> {
    let mut lines: Vec<Vec<Span>> = vec![Vec::new(); starts.len().max(1)];
    let mut at = 0;
    for span in spans {
        let end = at + span.text.len();
        let mut from = at;
        while from < end {
            // The line `from` is on, and where the next one starts.
            let line = starts.partition_point(|s| *s <= from).saturating_sub(1);
            let to = starts.get(line + 1).copied().unwrap_or(usize::MAX).min(end);
            lines[line].push(Span {
                text: span.text[from - at..to - at].to_string(),
                token: span.token,
                changed: span.changed,
                look: span.look.clone(),
            });
            from = to;
        }
        at = end;
    }
    lines
}

#[cfg(test)]
mod tests {
    use unicode_segmentation::UnicodeSegmentation;

    use super::*;

    fn pieces(text: &str, columns: usize) -> Vec<&str> {
        let starts = wrap_starts(text, columns);
        starts
            .iter()
            .enumerate()
            .map(|(i, s)| &text[*s..starts.get(i + 1).copied().unwrap_or(text.len())])
            .collect()
    }

    #[test]
    fn wraps_after_whitespace() {
        assert_eq!(pieces("aaaa bbbb", 5), vec!["aaaa ", "bbbb"]);
        assert_eq!(pieces("ab cdefg", 4), vec!["ab ", "cdef", "g"]);
        assert_eq!(wrapped_lines("aaaa bbbb", 5), 2);
    }

    #[test]
    fn breaks_long_words_at_the_edge() {
        assert_eq!(pieces("abcdefgh", 3), vec!["abc", "def", "gh"]);
        assert_eq!(pieces("abcdef", 3), vec!["abc", "def"]);
    }

    #[test]
    fn whitespace_hangs_past_the_edge() {
        assert_eq!(pieces("abc   ", 3), vec!["abc   "]);
        assert_eq!(pieces("abc   def", 3), vec!["abc   ", "def"]);
        assert_eq!(wrapped_lines("", 3), 1);
    }

    #[test]
    fn counts_characters_not_bytes() {
        assert_eq!(pieces("ééé", 3), vec!["ééé"]);
        assert_eq!(pieces("éééé", 3), vec!["ééé", "é"]);
        assert_eq!(wrapped_lines("éééé", 3), 2);
        // Zero columns wrap at every character rather than looping.
        assert_eq!(wrapped_lines("ab", 0), 2);
    }

    #[test]
    fn wide_characters_take_two_columns() {
        // Each ideograph is two columns: three of them fill six.
        assert_eq!(pieces("中文字中文", 6), vec!["中文字", "中文"]);
        // One that would end past the edge starts the next line.
        assert_eq!(pieces("a中文", 4), vec!["a中", "文"]);
        assert_eq!(wrapped_lines("中文中文", 4), 2);
    }

    #[test]
    fn mixed_cjk_and_latin_wraps_between_cjk_chars() {
        // The CJK run fills the line instead of moving down whole after
        // the space.
        assert_eq!(pieces("ab 中文字符", 7), vec!["ab 中文", "字符"]);
        // Latin text and CJK may break where they meet without a space.
        assert_eq!(pieces("a Mac上没", 6), vec!["a Mac", "上没"]);
        assert_eq!(wrapped_lines("ab 中文字符", 7), 2);
    }

    #[test]
    fn punctuation_keeps_to_its_text() {
        // Closing punctuation never starts a line, opening punctuation
        // never ends one, small kana stay with the char before them.
        assert_eq!(pieces("中文，字。", 5), vec!["中", "文，", "字。"]);
        assert_eq!(pieces("说「你好」吧", 4), vec!["说", "「你", "好」", "吧"]);
        assert_eq!(pieces("待ちっと", 4), vec!["待", "ちっ", "と"]);
        // Spaces before closing punctuation hang together: no line starts
        // with one of them, and none is a line of its own.
        assert_eq!(pieces("中文中文  ，", 8), vec!["中文中", "文  ，"]);
        assert_eq!(pieces("中  ，", 2), vec!["中  ", "，"]);
        // A run without opportunities breaks between graphemes.
        assert_eq!(pieces("，，，，", 5), vec!["，，", "，，"]);
    }

    #[test]
    fn code_wraps_only_after_whitespace() {
        // Operators, negations and hyphenated words stay whole, on ASCII
        // lines and on lines with other text alike.
        assert_eq!(pieces("fn f() -> T", 8), vec!["fn f() ", "-> T"]);
        assert_eq!(pieces("well-known", 7), vec!["well-kn", "own"]);
        assert_eq!(pieces("注 a != b", 5), vec!["注 a ", "!= b"]);
        assert_eq!(pieces("注 well-known", 8), vec!["注 ", "well-kno", "wn"]);
    }

    #[test]
    fn graphemes_stay_whole() {
        // A thumbs up with a skin tone modifier is one grapheme (of the
        // modifier's columns too): it wraps whole, even past the edge.
        assert_eq!(pieces("a👍🏽b", 2), vec!["a", "👍🏽", "b"]);
        // A combining mark stays on its letter.
        assert_eq!(pieces("abce\u{301}f", 4), vec!["abce\u{301}", "f"]);
        assert_eq!(pieces("中中中e\u{301}", 6), vec!["中中中", "e\u{301}"]);
        // A zero-width char never makes a line of its own.
        assert_eq!(pieces("\u{200B}中文", 1), vec!["\u{200B}中", "文"]);
    }

    #[test]
    fn the_indentation_alone_is_no_line() {
        assert_eq!(pieces("    abcdefgh", 8), vec!["    abcd", "efgh"]);
        assert_eq!(pieces("    中文字符", 8), vec!["    中文", "字符"]);
    }

    #[test]
    fn lines_fit_unless_one_grapheme_is_wider() {
        // A small LCG: no random-number dependency.
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = move |n: u64| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((seed >> 33) % n) as usize
        };
        let alphabet = [
            "a", "b", " ", "-", "中", "，", "「", "👍🏽", "e\u{301}", "🇨🇳", " \u{301}",
        ];
        for _ in 0..20_000 {
            let text: String = (0..1 + next(30))
                .map(|_| alphabet[next(alphabet.len() as u64)])
                .collect();
            let columns = 1 + next(12);
            let starts = wrap_starts(&text, columns);
            let all: Vec<usize> = text
                .grapheme_indices(true)
                .map(|(at, _)| at)
                .chain([text.len()])
                .collect();
            for line in pieces(&text, columns) {
                let start = line.as_ptr() as usize - text.as_ptr() as usize;
                assert!(all.contains(&start), "{text:?} at {columns}: {starts:?}");
                // Whitespace hangs: only the first line starts with it (a
                // space with a combining mark on it is no whitespace).
                let first = line.graphemes(true).next().unwrap_or("");
                assert!(
                    start == 0 || !first.chars().all(char::is_whitespace),
                    "{text:?} at {columns}: {line:?} starts with whitespace"
                );
                let shown = line.trim_end_matches(char::is_whitespace);
                let width: usize = shown.chars().map(char_columns).sum();
                assert!(
                    width <= columns || shown.graphemes(true).count() == 1,
                    "{text:?} at {columns}: {line:?} overflows"
                );
            }
        }
    }

    #[test]
    fn spans_follow_the_wrapped_lines() {
        let span = |text: &str, changed| Span {
            text: text.into(),
            changed,
            ..Default::default()
        };
        let spans = vec![span("ab", false), span("cd e", true), span("f", false)];
        // "abcd ef" at 5: "abcd ", "ef".
        let starts = wrap_starts("abcd ef", 5);
        assert_eq!(starts, vec![0, 5]);
        let lines = wrap_spans(spans, &starts);
        let texts: Vec<Vec<(&str, bool)>> = lines
            .iter()
            .map(|l| l.iter().map(|s| (s.text.as_str(), s.changed)).collect())
            .collect();
        assert_eq!(
            texts,
            vec![
                vec![("ab", false), ("cd ", true)],
                vec![("e", true), ("f", false)]
            ]
        );
    }

    #[test]
    fn rows_of_several_lines_and_annotations() {
        let lh = px(20.0);
        let g = Geometry::new(&[1, 3, 0, 1], &[Points::ZERO, px(50.0)], lh);
        assert_eq!(g.rows(), 4);
        assert_eq!(g.top(0), px(0.0));
        assert_eq!(g.top(1), px(20.0));
        assert_eq!(g.text_height(1), px(60.0));
        // Row 1: three lines and an annotation of 50.
        assert_eq!(g.top(2), px(130.0));
        // A count of 0 is one line.
        assert_eq!(g.top(3), px(150.0));
        assert_eq!(g.height(), px(170.0));
        assert_eq!(g.top(99), px(170.0));
        assert_eq!(g.row_at(px(-5.0)), 0);
        assert_eq!(g.row_at(px(19.9)), 0);
        assert_eq!(g.row_at(px(20.0)), 1);
        assert_eq!(g.row_at(px(129.0)), 1);
        assert_eq!(g.row_at(px(1000.0)), 3);
        assert_eq!(g.range(px(25.0), px(10.0), 0), 1..2);
        assert_eq!(g.range(px(25.0), px(200.0), 1), 0..4);
    }

    #[test]
    fn no_rows() {
        let g = Geometry::new(&[], &[], px(20.0));
        assert_eq!(g.rows(), 0);
        assert_eq!(g.height(), Points::ZERO);
        assert_eq!(g.row_at(px(10.0)), 0);
        assert_eq!(g.range(Points::ZERO, px(100.0), 8), 0..0);
    }

    #[test]
    fn incremental_set_extra_matches_full_rebuild() {
        let lines = vec![1, 2, 1, 3, 1, 1, 2, 1, 4, 1];
        let mut extras = vec![Points::ZERO; lines.len()];
        let lh = px(20.0);
        let mut g = Geometry::new(&lines, &extras, lh);
        for (row, extra) in [
            (1, px(48.0)),
            (5, px(120.0)),
            (1, px(96.0)),
            (9, px(32.0)),
            (5, px(0.0)),
        ] {
            extras[row] = extra;
            assert!(g.set_extra(row, extra));
            let rebuilt = Geometry::new(&lines, &extras, lh);
            assert_eq!(g, rebuilt);
            assert_eq!(g.height(), rebuilt.height());
            for r in 0..=lines.len() + 2 {
                assert_eq!(g.top(r), rebuilt.top(r), "row={r}");
            }
            for step in -2..=40 {
                let y = px(step as f32 * 15.0);
                assert_eq!(g.row_at(y), rebuilt.row_at(y), "y={y:?}");
            }
        }
    }
}
