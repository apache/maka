//! Where lines break: the pieces a text is cut into (words, spaces, CJK
//! characters, attachments), the break opportunities between them and the
//! greedy filling of lines. It depends on nothing of the browser, so its
//! tests run off WebAssembly too (`tests/text`).
//!
//! Lines break after spaces and between pieces, except where the line
//! start and line end rules (kinsoku, a common subset of UAX #14 and JIS X
//! 4051) forbid it: closing brackets and quotes, full stops, commas and
//! similar punctuation never start a line, opening brackets and quotes
//! never end one. Small kana and the prolonged sound mark may start a line,
//! as with CSS `line-break: normal`.

/// What a piece of text is, for line breaking.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Piece {
    /// Text; the line may break after it.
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

/// Whether a line may break between `before` and `after`, two neighbouring
/// pieces. After spaces it always may (before them never: spaces end the
/// line); around attachments too.
pub(crate) fn breaks_between(before: &impl Item, after: &impl Item) -> bool {
    match (before.piece(), after.piece()) {
        (_, Piece::Space | Piece::Newline) => false,
        (Piece::Space | Piece::Newline, _) => true,
        (Piece::Object, _) | (_, Piece::Object) => true,
        (Piece::Text, Piece::Text) => {
            !before
                .text()
                .chars()
                .next_back()
                .is_some_and(no_break_after)
                && !after.text().chars().next().is_some_and(no_break_before)
        }
    }
}

/// The lines of `items` at `max` width (unbounded: `None`), filled
/// greedily. A piece that does not fit starts the next line; when the line
/// may not break before it, the line breaks at its last opportunity
/// instead, and only a line without one breaks there anyway. A newline
/// ends its line and belongs to none.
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
                {
                    let at = (start + 1..=i)
                        .rev()
                        .find(|&j| breaks_between(&items[j - 1], &items[j]))
                        .unwrap_or(i);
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
