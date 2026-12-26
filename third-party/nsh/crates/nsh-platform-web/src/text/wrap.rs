//! Where lines break: the pieces a text is cut into (words, spaces, CJK
//! characters, attachments), the break opportunities between them and the
//! greedy filling of lines. It depends on nothing of the browser, so its
//! tests run off WebAssembly too (`tests/text`).
//!
//! Lines break after spaces, around CJK characters and attachments and
//! after a hyphen inside a word, except where the line start and line end
//! rules (kinsoku, a common subset of UAX #14 and JIS X 4051) forbid it:
//! closing brackets and quotes, full stops, commas and similar punctuation
//! never start a line, opening brackets and quotes never end one. Small
//! kana and the prolonged sound mark may start a line, as with CSS
//! `line-break: normal`. No-break spaces and word joiners hold on both
//! sides, also where a styled run ends.
//!
//! A word whose style changes inside it (a highlighted or bold part) is
//! cut into several pieces, one per style; the line never breaks between
//! them, as it does not inside the word in one style.

use std::ops::Range;

/// What a piece of text is, for line breaking.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Piece {
    /// Text; the line may break after it where the characters on either
    /// side allow ([`breaks_between`]).
    Text,
    /// Spaces (do not count at the end of a line).
    Space,
    /// A forced line break.
    Newline,
    /// An inline attachment.
    Object,
}

/// A piece of text that is never broken across lines.
pub(crate) trait Item {
    fn piece(&self) -> Piece;
    /// Its width on the line.
    fn width(&self) -> f32;
    /// Its text (empty for a newline or an attachment).
    fn text(&self) -> &str;
    /// Whether it is a character of a word wider than a line, which is
    /// cut into characters: the line may break between it and the texts
    /// beside it (except around punctuation and glue).
    fn in_wide_word(&self) -> bool {
        false
    }
}

/// A line: items `start..end`, its width without trailing spaces, and how
/// far its first item starts in from the leading edge (`textIndent`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Line {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) width: f32,
    pub(crate) indent: f32,
}

/// Characters that are broken around one by one.
pub(crate) fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x2E80..=0x9FFF | 0xA960..=0xA97F | 0xAC00..=0xD7FF | 0xF900..=0xFAFF |
        0xFE30..=0xFE4F | 0xFF00..=0xFFEF | 0x20000..=0x3FFFF)
}

/// Characters a line never starts with: closing punctuation (UAX #14 CL,
/// CP, closing QU), full stops, commas, exclamation and question marks
/// (IS, EX), and the nonstarters of JIS X 4051 (iteration marks, middle
/// dots, the wave dash).
pub(crate) fn no_break_before(c: char) -> bool {
    matches!(
        c,
        ')' | ']'
            | '}'
            | ','
            | '.'
            | ':'
            | ';'
            | '!'
            | '?'
            | '’'
            | '”'
            | '…'
            | '‥'
            | '‼'
            | '⁇'
            | '⁈'
            | '⁉'
            | '、'
            | '。'
            | '〉'
            | '》'
            | '」'
            | '』'
            | '】'
            | '〕'
            | '〗'
            | '〙'
            | '〛'
            | '〞'
            | '〟'
            | '々'
            | '〻'
            | '〜'
            | 'ゝ'
            | 'ゞ'
            | '゠'
            | '・'
            | 'ヽ'
            | 'ヾ'
            | '！'
            | '）'
            | '，'
            | '．'
            | '：'
            | '；'
            | '？'
            | '］'
            | '｝'
            | '｠'
            | '｡'
            | '｣'
            | '､'
            | '･'
    )
}

/// Characters a line never ends with: opening punctuation (UAX #14 OP,
/// opening QU).
pub(crate) fn no_break_after(c: char) -> bool {
    matches!(
        c,
        '(' | '['
            | '{'
            | '‘'
            | '“'
            | '〈'
            | '《'
            | '「'
            | '『'
            | '【'
            | '〔'
            | '〖'
            | '〘'
            | '〚'
            | '〝'
            | '（'
            | '［'
            | '｛'
            | '｟'
            | '｢'
    )
}

/// Characters a line never breaks on either side of: the no-break spaces,
/// the non-breaking hyphen and the other glue of UAX #14 (GL, Unicode 17)
/// and the word joiners (WJ). Inside a piece they hold already; this keeps
/// them holding where the text is cut into pieces anyway: at the edge of a
/// styled run, or beside a CJK character.
pub(crate) fn glue(c: char) -> bool {
    matches!(
        c,
        '\u{00A0}'
            | '\u{035C}'..='\u{0362}'
            | '\u{0F08}'
            | '\u{0F0C}'
            | '\u{0F12}'
            | '\u{0FD9}'..='\u{0FDA}'
            | '\u{180E}'
            | '\u{1AEB}'
            | '\u{1DCD}'
            | '\u{1DFC}'
            | '\u{2007}'
            | '\u{2011}'
            | '\u{202F}'
            | '\u{2060}'
            | '\u{FE20}'
            | '\u{FE22}'
            | '\u{FE24}'
            | '\u{FE26}'..='\u{FE27}'
            | '\u{FE29}'
            | '\u{FE2B}'
            | '\u{FE2D}'..='\u{FE2E}'
            | '\u{FEFF}'
            | '\u{1107F}'
            | '\u{13430}'..='\u{13436}'
            | '\u{13439}'..='\u{1343B}'
            | '\u{16FE4}'
    )
}

/// Whether a line may break between `before` and `after`, two neighbouring
/// pieces. After spaces it always may (before them never: spaces end the
/// line). Around attachments too, except beside [`glue`] or the line start
/// and end rules' punctuation, as beside a word: a comma or a full stop
/// after an inline formula stays on its line (UAX #14 too puts its rules for
/// glue and for opening and closing punctuation before the break around an
/// object). Between two texts only where they are cut apart for a break
/// ([`cut_between`]), under the same rules.
pub(crate) fn breaks_between(before: &impl Item, after: &impl Item) -> bool {
    match (before.piece(), after.piece()) {
        (_, Piece::Space | Piece::Newline) => false,
        (Piece::Space | Piece::Newline, _) => true,
        (Piece::Object, Piece::Object) => true,
        (Piece::Object, Piece::Text) => !holds_before(after),
        (Piece::Text, Piece::Object) => !holds_after(before),
        (Piece::Text, Piece::Text) => {
            !holds_after(before) && !holds_before(after) && cut_between(before, after)
        }
    }
}

/// Whether `item` holds on to what follows it: it ends in punctuation that
/// never ends a line, or in [`glue`].
fn holds_after(item: &impl Item) -> bool {
    item.text()
        .chars()
        .next_back()
        .is_some_and(|c| no_break_after(c) || glue(c))
}

/// Whether `item` holds on to what precedes it: it starts with punctuation
/// that never starts a line, or with [`glue`].
fn holds_before(item: &impl Item) -> bool {
    item.text()
        .chars()
        .next()
        .is_some_and(|c| no_break_before(c) || glue(c))
}

/// Whether two neighbouring texts are cut apart for a break, rather than
/// being one word whose style changes between them: beside a CJK character
/// (a piece of its own), after a hyphen followed by a letter or digit, or
/// inside a word wider than a line. Even as a last resort there is no cut
/// across an attachment or at U+2060: the zero-width joiner would leave
/// padding it glues on a line of its own.
pub(crate) fn cut_between(before: &impl Item, after: &impl Item) -> bool {
    if (before.piece(), after.piece()) != (Piece::Text, Piece::Text) {
        return false;
    }
    let last = before.text().chars().next_back();
    let first = after.text().chars().next();
    if last == Some('\u{2060}') || first == Some('\u{2060}') {
        return false;
    }
    before.in_wide_word()
        || after.in_wide_word()
        || before.text().chars().next().is_some_and(is_cjk)
        || first.is_some_and(is_cjk)
        || (last == Some('-') && first.is_some_and(char::is_alphanumeric))
}

/// The words of `items` wider than `max`, as ranges of their text items:
/// texts and attachments the line may not break between ([`breaks_between`]),
/// such as padding glued to a word whose style changes inside it, are one
/// word. Attachments count in its width but are no range to split.
pub(crate) fn wide_words(items: &[impl Item], max: f32) -> Vec<Range<usize>> {
    let flush = |wide: &mut Vec<Range<usize>>, start: usize, end: usize, width: f32| {
        if width <= max + 0.01 {
            return;
        }
        let mut text = start;
        let mut in_text = false;
        for (i, item) in items.iter().enumerate().take(end).skip(start) {
            if item.piece() == Piece::Text {
                if !in_text {
                    text = i;
                    in_text = true;
                }
            } else if in_text {
                wide.push(text..i);
                in_text = false;
            }
        }
        if in_text {
            wide.push(text..end);
        }
    };
    let mut wide = Vec::new();
    let mut start = 0;
    let mut width = 0.0f32;
    let mut in_cluster = false;
    for (i, item) in items.iter().enumerate() {
        if !matches!(item.piece(), Piece::Text | Piece::Object) {
            if in_cluster {
                flush(&mut wide, start, i, width);
                in_cluster = false;
            }
            continue;
        }
        if in_cluster && !breaks_between(&items[i - 1], item) {
            width += item.width();
        } else {
            if in_cluster {
                flush(&mut wide, start, i, width);
            }
            start = i;
            width = item.width();
            in_cluster = true;
        }
    }
    if in_cluster {
        flush(&mut wide, start, items.len(), width);
    }
    wide
}

/// The lines of `items` at `max` width (unbounded: `None`), filled
/// greedily. A piece that does not fit starts the next line; when the line
/// may not break before it, the line breaks at its last opportunity
/// instead, and only a line without one breaks at its last cut between
/// pieces anyway. Inside a word whose style changes there is no cut: the
/// word overflows the line as it does in one style. Even the last-resort
/// cut crosses no attachment or U+2060. A newline ends its line and
/// belongs to none.
#[allow(
    dead_code,
    reason = "the engine fills from a line on (`fill_from`); tests/text fill whole texts"
)]
pub(crate) fn fill(items: &[impl Item], max: Option<f32>) -> Vec<Line> {
    fill_from(items, max, 0.0, 0, |_| false).lines
}

/// Lines filled by [`fill_from`].
pub(crate) struct Filled {
    pub(crate) lines: Vec<Line>,
    /// Per line, the last item its breaking looked at: the piece that did
    /// not fit, its newline, or `items.len()` for the last line. A line
    /// depends on nothing after it, so a change to the items from there on
    /// leaves the line as it is.
    pub(crate) next: Vec<usize>,
    /// Where filling stopped because `stop` said so: the start of the line
    /// that would have come next.
    pub(crate) stopped: Option<usize>,
}

/// [`fill`] from the line starting at item `from`, until a line would start
/// at an item `stop` accepts. Filling holds nothing over from one line to
/// the next, so the lines from any line's start are the same as the ones
/// the whole text gets from there.
///
/// `indent`: how far the first line of each paragraph (a line starting the
/// text or after a newline) starts in, which leaves it that much less room.
pub(crate) fn fill_from(
    items: &[impl Item],
    max: Option<f32>,
    indent: f32,
    from: usize,
    mut stop: impl FnMut(usize) -> bool,
) -> Filled {
    let mut filled = Filled {
        lines: Vec::new(),
        next: Vec::new(),
        stopped: None,
    };
    let mut start = from;
    // Width without and with trailing spaces.
    let mut width = 0.0f32;
    let mut advance = 0.0f32;
    // The width a piece has to fit in on this line.
    let mut limit = max.map(|max| (max - line_indent(items, indent, start)).max(0.0));
    let mut i = from;
    while i < items.len() {
        let item = &items[i];
        match item.piece() {
            Piece::Newline => {
                filled.lines.push(Line {
                    start,
                    end: i,
                    width,
                    indent: line_indent(items, indent, start),
                });
                filled.next.push(i);
                start = i + 1;
                width = 0.0;
                advance = 0.0;
                limit = max.map(|max| (max - line_indent(items, indent, start)).max(0.0));
                if stop(start) {
                    filled.stopped = Some(start);
                    return filled;
                }
            }
            Piece::Space => advance += item.width(),
            Piece::Text | Piece::Object => {
                if let Some(fit) = limit
                    && start < i
                    && advance + item.width() > fit + 0.01
                    && let Some(at) = (start + 1..=i)
                        .rev()
                        .find(|&j| breaks_between(&items[j - 1], &items[j]))
                        .or_else(|| {
                            (start + 1..=i)
                                .rev()
                                .find(|&j| cut_between(&items[j - 1], &items[j]))
                        })
                {
                    if at < i {
                        width = content_width(&items[start..at]);
                    }
                    filled.lines.push(Line {
                        start,
                        end: at,
                        width,
                        indent: line_indent(items, indent, start),
                    });
                    filled.next.push(i);
                    start = at;
                    width = 0.0;
                    advance = 0.0;
                    limit = max.map(|max| (max - line_indent(items, indent, start)).max(0.0));
                    if stop(start) {
                        filled.stopped = Some(start);
                        return filled;
                    }
                    if at < i {
                        // The pieces after the break go on the next line.
                        i = at;
                        continue;
                    }
                }
                advance += item.width();
                width = advance;
            }
        }
        i += 1;
    }
    filled.lines.push(Line {
        start,
        end: items.len(),
        width,
        indent: line_indent(items, indent, start),
    });
    filled.next.push(items.len());
    filled
}

/// How far a line starting at item `start` starts in: the first line of a
/// paragraph (the text's first, or one after a newline) starts `indent` in,
/// the lines the paragraph wraps onto do not.
fn line_indent(items: &[impl Item], indent: f32, start: usize) -> f32 {
    let first = start == 0
        || items
            .get(start - 1)
            .is_some_and(|item| item.piece() == Piece::Newline);
    if first { indent } else { 0.0 }
}

/// The width of `items` without trailing spaces.
fn content_width(items: &[impl Item]) -> f32 {
    let end = items
        .iter()
        .rposition(|item| item.piece() != Piece::Space)
        .map_or(0, |last| last + 1);
    items[..end].iter().map(Item::width).sum()
}
