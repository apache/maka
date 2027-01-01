//! A `TextView`'s search matches (`searchMatches`, `currentSearchMatch`):
//! ranges of its plain text ([`super::TextView::plain_text`]) drawn as a
//! background behind their glyphs, the current one in a stronger one, as
//! an `Editor` draws its search's.
//!
//! The document is marked before it is shown ([`mark`]): each text a
//! range covers is split at the range's ends, and the part inside is
//! wrapped in an [`Inline::SearchMatch`] the view draws as a span. The walk
//! counts the plain text as [`super::Document::plain_text`] writes it
//! (blocks apart by blank lines, list items and table rows by line breaks,
//! cells by tabs), in UTF-16 code units, so the ranges are those of
//! `TextView.plainText` (and of the copy of the whole document, which
//! adds the list markers). Ranges inside inline code and fenced code blocks
//! are marked as well; a range inside a formula, an image's alt text or a
//! custom node counts but is not drawn. Blocks no
//! range touches keep their allocation, so their rows are not made again,
//! and moving the current match only remakes the two blocks it leaves and
//! enters: their spans keep their ends, and only a color changes.

use nsh_core::element::{JsHost, JsIn, JsOwned, JsValue, PropError, TsTypes};

use super::document::{Block, CodeBlock, CodeSearchMatch, CustomNode, Document, Inline};
#[cfg(test)]
use super::markdown::{Parsed, SharedBlock};

/// A range of a `TextView`'s plain text (`TextView.plainText`), in UTF-16
/// code units, as JS strings index: `start` included, `end` not.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct TextViewRange {
    /// Where it starts.
    pub start: u32,
    /// Where it ends, past its last code unit.
    pub end: u32,
}

impl TextViewRange {
    /// The range from `start` to `end`.
    pub fn new(start: u32, end: u32) -> Self {
        Self { start, end }
    }
}

impl JsValue for TextViewRange {
    fn ts_type(types: &mut TsTypes) -> String {
        types.declare("TextViewRange", |_| {
            "/** A range of a `TextView`'s plain text (`TextView.plainText`), in UTF-16 code units, as JS strings index: `start` included, `end` not. */\nexport interface TextViewRange {\n  /** Where it starts. */\n  start: number;\n  /** Where it ends, past its last code unit. */\n  end: number;\n}\n".to_owned()
        })
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        let field = |key: &str| -> Result<u32, PropError> {
            let field = value.field(key)?;
            match field.get().as_number() {
                Some(n) if n >= 0.0 && n.fract() == 0.0 && n <= f64::from(u32::MAX) => Ok(n as u32),
                _ => Err(field.get().expected("a whole number from 0")),
            }
        };
        Ok(Self::new(field("start")?, field("end")?))
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        let object = JsOwned::new(host, host.new_object()?);
        host.set_field(
            object.get().raw(),
            "start",
            self.start.to_js(host)?.into_raw(),
        )?;
        host.set_field(object.get().raw(), "end", self.end.to_js(host)?.into_raw())?;
        Ok(object)
    }
}

/// Marks `ranges` in place on `doc`, with `current` as the current match.
pub(crate) fn mark_document(doc: &mut Document, ranges: &[TextViewRange], current: Option<u32>) {
    let mut marker = Marker::new(ranges, current);
    if marker.ranges.is_empty() {
        return;
    }
    for block in &mut doc.blocks {
        if marker.cursor > 0 {
            marker.cursor += 2;
        }
        let len = units(&block.plain_text());
        if marker.touches(len) {
            marker.block(block);
        } else {
            marker.cursor += len;
        }
    }
}

/// The place of the block of `blocks` that UTF-16 offset `at` of its plain
/// text falls in, or the last block past the end.
pub(crate) fn block_at_blocks(blocks: &[Block], at: u32) -> Option<usize> {
    let mut cursor = 0;
    for (i, block) in blocks.iter().enumerate() {
        if cursor > 0 {
            cursor += 2;
        }
        cursor += units(&block.plain_text());
        if at < cursor {
            return Some(i);
        }
    }
    blocks.len().checked_sub(1)
}

/// `parsed` with the matches `ranges` marked, the one at `current` as the
/// current one.
#[cfg(test)]
pub(crate) fn mark(parsed: &Parsed, ranges: &[TextViewRange], current: Option<u32>) -> Parsed {
    let mut marker = Marker::new(ranges, current);
    if marker.ranges.is_empty() {
        return parsed.clone();
    }
    let mut blocks = Vec::with_capacity(parsed.blocks.len());
    for (i, block) in parsed.blocks.iter().enumerate() {
        // As `Document::plain_text`: a blank line after any text.
        if marker.cursor > 0 {
            marker.cursor += 2;
        }
        marker.advance_to(marker.cursor);
        if marker.next >= marker.ranges.len() {
            blocks.extend(parsed.blocks[i..].iter().cloned());
            break;
        }
        let len = block_units(block);
        if marker.touches(len) {
            let mut block = Block::clone(block);
            marker.block(&mut block);
            blocks.push(SharedBlock::new(block));
        } else {
            marker.cursor += len;
            blocks.push(block.clone());
        }
    }
    let mut out = parsed.clone();
    out.blocks = blocks;
    out
}

/// The place of the block of `parsed` that UTF-16 offset `at` of its plain
/// text falls in (a blank line between blocks, the one after it), the
/// last block past the end, none in an empty document.
#[cfg(test)]
pub(crate) fn block_at(parsed: &Parsed, at: u32) -> Option<usize> {
    let mut cursor = 0;
    for (i, block) in parsed.blocks.iter().enumerate() {
        // As `Document::plain_text`: a blank line after any text.
        if cursor > 0 {
            cursor += 2;
        }
        cursor += block_units(block);
        if at < cursor {
            return Some(i);
        }
    }
    parsed.blocks.len().checked_sub(1)
}

/// The length of `text` in UTF-16 code units.
fn units(text: &str) -> u32 {
    if text.is_ascii() {
        text.len() as u32
    } else {
        text.encode_utf16().count() as u32
    }
}

/// The UTF-16 length of `blocks`, separated by `sep` units (`Block::write_text`).
fn blocks_units(blocks: &[Block], sep: u32) -> u32 {
    blocks.iter().map(block_units).sum::<u32>() + blocks.len().saturating_sub(1) as u32 * sep
}

/// The UTF-16 length of `block`'s plain text without allocating (`Block::write_text`).
fn block_units(block: &Block) -> u32 {
    match block {
        Block::Paragraph { content, .. } | Block::Heading { content, .. } => inlines_units(content),
        Block::Blockquote { children, .. } => blocks_units(children, 2),
        Block::List { items, .. } => {
            items
                .iter()
                .map(|item| blocks_units(&item.children, 1))
                .sum::<u32>()
                + items.len().saturating_sub(1) as u32
        }
        Block::CodeBlock(code) => units(code.code.trim_end_matches('\n')),
        Block::Math { tex, .. } => units(tex),
        Block::Table(table) => {
            let head = (!table.head.is_empty()).then_some(&table.head);
            head.into_iter()
                .chain(&table.rows)
                .enumerate()
                .map(|(i, row)| {
                    u32::from(i > 0)
                        + row.len().saturating_sub(1) as u32
                        + row.iter().map(|c| inlines_units(&c.content)).sum::<u32>()
                })
                .sum()
        }
        Block::Rule => 0,
        Block::Details {
            summary, children, ..
        } => {
            let body = if children.is_empty() {
                0
            } else {
                2 + blocks_units(children, 2)
            };
            inlines_units(summary) + body
        }
        Block::Custom(node) => custom_units(node),
    }
}

/// The UTF-16 length of `inlines`'s plain text (`inline_text`).
fn inlines_units(inlines: &[Inline]) -> u32 {
    inlines.iter().map(inline_units).sum()
}

/// The UTF-16 length of `inline`'s plain text (`inline_text`).
fn inline_units(inline: &Inline) -> u32 {
    match inline {
        Inline::Text { text }
        | Inline::Keyboard { text }
        | Inline::Code { code: text }
        | Inline::Math { tex: text } => units(text),
        Inline::Source { content, .. }
        | Inline::Mark { content, .. }
        | Inline::Strong { content }
        | Inline::Emphasis { content }
        | Inline::Strikethrough { content }
        | Inline::Underline { content }
        | Inline::Highlight { content, .. }
        | Inline::CodeMarked { content }
        | Inline::SearchMatch { content, .. }
        | Inline::TextStyle { content, .. }
        | Inline::Superscript { content }
        | Inline::Subscript { content }
        | Inline::Small { content }
        | Inline::Link { content, .. } => inlines_units(content),
        Inline::Image(image) => units(&image.alt),
        Inline::Break => 1,
        Inline::FootnoteReference { index, .. } => 3 + index.checked_ilog10().unwrap_or(0),
        Inline::Custom(node) => custom_units(node),
    }
}

/// The UTF-16 length of `node`'s plain text (`CustomNode::write_text`).
fn custom_units(node: &CustomNode) -> u32 {
    if !node.content.is_empty() {
        inlines_units(&node.content)
    } else if !node.children.is_empty() {
        blocks_units(&node.children, 2)
    } else {
        units(&node.text)
    }
}

/// Monotonic UTF-16-to-UTF-8 byte cursor within one non-ASCII string: inside a
/// character (half of an emoji's surrogate pair), its start, or its end with
/// `after`, so a match takes whole characters.
#[derive(Default)]
struct ByteCursor {
    units: u32,
    byte: usize,
}

impl ByteCursor {
    fn at(&mut self, text: &str, at: u32, after: bool) -> usize {
        if at <= self.units {
            return self.byte;
        }
        let mut units = self.units;
        for (rel, c) in text[self.byte..].char_indices() {
            let i = self.byte + rel;
            let next = units + c.len_utf16() as u32;
            if at < next {
                (self.units, self.byte) = if at > units && after {
                    (next, i + c.len_utf8())
                } else {
                    (units, i)
                };
                return self.byte;
            }
            units = next;
        }
        (self.units, self.byte) = (units, text.len());
        self.byte
    }
}

/// The walk over a document's plain text, marking the matches.
struct Marker {
    /// The ranges, by start, apart, each with its place among the app's.
    ranges: Vec<(u32, u32, u32)>,
    current: Option<u32>,
    /// Where the walk is in the plain text.
    cursor: u32,
    /// First range in `ranges` that may still meet `cursor` or later text.
    next: usize,
}

impl Marker {
    fn new(ranges: &[TextViewRange], current: Option<u32>) -> Self {
        let mut apart = Vec::with_capacity(ranges.len());
        let mut sorted = true;
        for (i, r) in ranges.iter().enumerate() {
            if r.start < r.end {
                if let Some(&(ps, pe, _)) = apart.last()
                    && (r.start, r.end) < (ps, pe)
                {
                    sorted = false;
                }
                apart.push((r.start, r.end, i as u32));
            }
        }
        if !sorted {
            apart.sort_by_key(|&(start, end, _)| (start, end));
        }
        // Overlapping ranges: each keeps what the ones before left of it.
        let (mut write, mut before) = (0, 0);
        for read in 0..apart.len() {
            let (start, end, index) = apart[read];
            let start = start.max(before);
            if start < end {
                apart[write] = (start, end, index);
                write += 1;
                before = end;
            }
        }
        apart.truncate(write);
        Self {
            ranges: apart,
            current,
            cursor: 0,
            next: 0,
        }
    }

    /// Skips ranges ending at or before `pos`.
    fn advance_to(&mut self, pos: u32) {
        while self.next < self.ranges.len() && self.ranges[self.next].1 <= pos {
            self.next += 1;
        }
    }

    /// Whether a range meets the `len` units at the cursor (after `advance_to`).
    fn touches(&self, len: u32) -> bool {
        self.ranges
            .get(self.next)
            .is_some_and(|&(start, _, _)| start < self.cursor + len)
    }

    fn blocks(&mut self, blocks: &mut [Block], sep: u32) {
        for (i, block) in blocks.iter_mut().enumerate() {
            if i > 0 {
                self.cursor += sep;
            }
            self.block(block);
        }
    }

    /// Marks `block`, as `Block::write_text` counts it.
    fn block(&mut self, block: &mut Block) {
        match block {
            Block::Paragraph { content, .. } | Block::Heading { content, .. } => {
                self.inlines(content)
            }
            Block::Blockquote { children, .. } => self.blocks(children, 2),
            Block::List { items, .. } => {
                for (i, item) in items.iter_mut().enumerate() {
                    if i > 0 {
                        self.cursor += 1;
                    }
                    self.blocks(&mut item.children, 1);
                }
            }
            Block::Table(table) => {
                let head = (!table.head.is_empty()).then_some(&mut table.head);
                for (i, row) in head.into_iter().chain(&mut table.rows).enumerate() {
                    if i > 0 {
                        self.cursor += 1;
                    }
                    for (j, cell) in row.iter_mut().enumerate() {
                        if j > 0 {
                            self.cursor += 1;
                        }
                        self.inlines(&mut cell.content);
                    }
                }
            }
            Block::Details {
                summary, children, ..
            } => {
                self.inlines(summary);
                if !children.is_empty() {
                    self.cursor += 2;
                    self.blocks(children, 2);
                }
            }
            Block::CodeBlock(code) => {
                if super::document::has_annotated_content(code) {
                    code.search_matches.clear();
                    let end = self.cursor + units(code.code.trim_end_matches('\n'));
                    self.inlines(&mut code.content);
                    self.cursor = end;
                } else {
                    self.code_block(code);
                }
            }
            // Formulas, rules and custom nodes count, unmarked.
            other => self.cursor += block_units(other),
        }
    }

    /// Marks `inlines`, as `inline_text` counts them.
    fn inlines(&mut self, inlines: &mut Vec<Inline>) {
        let mut out = Vec::with_capacity(inlines.len());
        for mut inline in inlines.drain(..) {
            if let Inline::Text { text } = inline {
                self.text(text, &mut out);
                continue;
            }
            if let Inline::Code { code } = inline {
                self.inline_code(code, &mut out);
                continue;
            }
            match &mut inline {
                Inline::Source { content, .. }
                | Inline::Mark { content, .. }
                | Inline::Strong { content }
                | Inline::Emphasis { content }
                | Inline::Strikethrough { content }
                | Inline::Underline { content }
                | Inline::Highlight { content, .. }
                | Inline::TextStyle { content, .. }
                | Inline::Superscript { content }
                | Inline::Subscript { content }
                | Inline::Small { content }
                | Inline::CodeMarked { content }
                | Inline::Link { content, .. } => self.inlines(content),
                // Formulas, images, breaks, footnote numbers and custom nodes
                // count, unmarked.
                other => self.cursor += inline_units(other),
            }
            out.push(inline);
        }
        *inlines = out;
    }

    /// `text` into `out`, the parts the ranges cover as matches.
    fn text(&mut self, text: String, out: &mut Vec<Inline>) {
        if text.is_empty() {
            return;
        }
        let ascii = text.is_ascii();
        let len = if ascii {
            text.len()
        } else {
            text.encode_utf16().count()
        } as u32;
        let from = self.cursor;
        self.advance_to(from);
        let touched = self.touches(len);
        let to = from + len;
        self.cursor = to;
        if !touched {
            out.push(Inline::Text { text });
            return;
        }
        let (mut done, mut bytes) = (0, ByteCursor::default());
        while let Some(&(start, end, index)) = self.ranges.get(self.next) {
            if start >= to {
                break;
            }
            let (rel_start, rel_end) = (start.saturating_sub(from), (end - from).min(len));
            let (a, b) = if ascii {
                (rel_start as usize, rel_end as usize)
            } else {
                (
                    bytes.at(&text, rel_start, false),
                    bytes.at(&text, rel_end, true),
                )
            };
            let a = a.max(done);
            if a < b {
                if a > done {
                    out.push(Inline::Text {
                        text: text[done..a].to_owned(),
                    });
                }
                out.push(Inline::SearchMatch {
                    index,
                    current: self.current == Some(index),
                    content: vec![Inline::Text {
                        text: text[a..b].to_owned(),
                    }],
                });
                done = b;
            }
            if end <= to {
                self.next += 1;
            } else {
                break;
            }
        }
        if done < text.len() {
            out.push(Inline::Text {
                text: text[done..].to_owned(),
            });
        }
    }

    fn inline_code(&mut self, code: String, out: &mut Vec<Inline>) {
        if code.is_empty() {
            out.push(Inline::Code { code });
            return;
        }
        let len = units(&code);
        self.advance_to(self.cursor);
        if !self.touches(len) {
            self.cursor += len;
            out.push(Inline::Code { code });
            return;
        }
        let mut content = Vec::new();
        self.text(code, &mut content);
        out.push(Inline::CodeMarked { content });
    }

    fn code_block(&mut self, code: &mut CodeBlock) {
        code.search_matches.clear();
        let text = code.code.trim_end_matches('\n');
        if text.is_empty() {
            return;
        }
        let ascii = text.is_ascii();
        let len = if ascii {
            text.len()
        } else {
            text.encode_utf16().count()
        } as u32;
        let from = self.cursor;
        self.advance_to(from);
        let touched = self.touches(len);
        let to = from + len;
        self.cursor = to;
        if !touched {
            return;
        }
        let (mut done, mut bytes) = (0, ByteCursor::default());
        while let Some(&(start, end, index)) = self.ranges.get(self.next) {
            if start >= to {
                break;
            }
            let (rel_start, rel_end) = (start.saturating_sub(from), (end - from).min(len));
            let (a, b) = if ascii {
                (rel_start as usize, rel_end as usize)
            } else {
                (
                    bytes.at(text, rel_start, false),
                    bytes.at(text, rel_end, true),
                )
            };
            let a = a.max(done);
            if a < b {
                code.search_matches.push(CodeSearchMatch {
                    start: a,
                    end: b,
                    index,
                    current: self.current == Some(index),
                });
                done = b;
            }
            if end <= to {
                self.next += 1;
            } else {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text_view::document::Document;

    fn parsed(markdown: &str) -> Parsed {
        let doc: Document = crate::text_view::Parser::new().markdown(markdown);
        doc.into()
    }

    /// The matches of `marked`, as `(index, current, text)`, in order.
    fn matches(marked: &Parsed) -> Vec<(u32, bool, String)> {
        fn walk(inlines: &[Inline], out: &mut Vec<(u32, bool, String)>) {
            for inline in inlines {
                match inline {
                    Inline::SearchMatch {
                        index,
                        current,
                        content,
                    } => {
                        let mut text = String::new();
                        crate::text_view::document::inline_text(content, &mut text);
                        out.push((*index, *current, text))
                    }
                    Inline::Strong { content }
                    | Inline::Emphasis { content }
                    | Inline::CodeMarked { content }
                    | Inline::Link { content, .. } => walk(content, out),
                    _ => {}
                }
            }
        }
        fn block(b: &Block, out: &mut Vec<(u32, bool, String)>) {
            match b {
                Block::Paragraph { content, .. } | Block::Heading { content, .. } => {
                    walk(content, out)
                }
                Block::List { items, .. } => items
                    .iter()
                    .flat_map(|i| &i.children)
                    .for_each(|b| block(b, out)),
                Block::Blockquote { children, .. } => children.iter().for_each(|b| block(b, out)),
                Block::Table(t) => t.all_rows().flatten().for_each(|c| walk(&c.content, out)),
                Block::CodeBlock(code) => {
                    if !code.content.is_empty() {
                        walk(&code.content, out);
                    } else {
                        for m in &code.search_matches {
                            out.push((m.index, m.current, code.code[m.start..m.end].to_owned()));
                        }
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for b in &marked.blocks {
            block(b, &mut out);
        }
        out
    }

    /// The ranges of `needle` in `parsed`'s plain text, in UTF-16.
    fn find(parsed: &Parsed, needle: &str) -> Vec<TextViewRange> {
        let text = parsed.document().plain_text();
        text.match_indices(needle)
            .map(|(at, m)| {
                let start = units(&text[..at]);
                TextViewRange::new(start, start + units(m))
            })
            .collect()
    }

    #[test]
    fn matches_cover_their_ranges_in_utf16_across_blocks_and_styles() {
        let doc = parsed(
            "Café ☕ and **bold café** here\n\n- one café\n- 🦀 café two\n\n| a | b |\n|---|---|\n| café | x |\n\n> quoted [café](https://x)",
        );
        let ranges = find(&doc, "café");
        assert_eq!(ranges.len(), 5, "{ranges:?}");
        let marked = mark(&doc, &ranges, Some(2));
        let found = matches(&marked);
        assert_eq!(found.len(), 5);
        for (i, (index, current, text)) in found.iter().enumerate() {
            assert_eq!(*index, i as u32);
            assert_eq!(*current, i == 2);
            assert_eq!(text, "café");
        }
        // The text the view shows and copies is the same.
        assert_eq!(marked.document().plain_text(), doc.document().plain_text());
    }

    #[test]
    fn an_emoji_is_never_split_and_a_range_rounds_out_to_whole_characters() {
        let doc = parsed("ab🦀cd");
        // Half of the crab's surrogate pair (units 2..4) to `c`.
        let marked = mark(&doc, &[TextViewRange::new(3, 5)], None);
        assert_eq!(matches(&marked), [(0, false, "🦀c".into())]);
        let marked = mark(&doc, &[TextViewRange::new(2, 4)], None);
        assert_eq!(matches(&marked), [(0, false, "🦀".into())]);
    }

    #[test]
    fn overlaps_empty_and_out_of_range_ranges_are_tamed() {
        let doc = parsed("hello world");
        let marked = mark(
            &doc,
            &[
                TextViewRange::new(0, 5),
                TextViewRange::new(3, 8),
                TextViewRange::new(4, 4),
                TextViewRange::new(50, 60),
            ],
            Some(1),
        );
        assert_eq!(
            matches(&marked),
            [(0, false, "hello".into()), (1, true, " wo".into())]
        );
    }

    #[test]
    fn block_at_finds_the_block_an_offset_falls_in() {
        let doc = parsed("first\n\nsecond\n\nthird");
        // "first\n\nsecond\n\nthird": blocks at 0..5, 7..13, 15..20.
        assert_eq!(block_at(&doc, 0), Some(0));
        assert_eq!(block_at(&doc, 4), Some(0));
        assert_eq!(block_at(&doc, 6), Some(1));
        assert_eq!(block_at(&doc, 7), Some(1));
        assert_eq!(block_at(&doc, 15), Some(2));
        assert_eq!(block_at(&doc, 99), Some(2));
        assert_eq!(block_at(&parsed(""), 0), None);
    }

    #[test]
    fn no_ranges_keep_the_document_and_untouched_blocks_keep_their_rows() {
        let doc = parsed("first\n\nsecond");
        assert_eq!(mark(&doc, &[], Some(0)), doc);
        let marked = mark(&doc, &find(&doc, "second"), None);
        assert!(SharedBlock::ptr_eq(&marked.blocks[0], &doc.blocks[0]));
        assert!(!SharedBlock::ptr_eq(&marked.blocks[1], &doc.blocks[1]));
    }

    #[test]
    fn block_units_matches_plain_text_across_all_block_and_inline_variants() {
        use crate::text_view::document::{
            CodeBlock, ColumnAlign, Image, ListItem, Table, TableCell,
        };

        let all_inlines = vec![
            Inline::text("ascii café 🦀 中文"),
            Inline::Keyboard {
                text: "⌘K".into()
            },
            Inline::Code {
                code: "fn f()".into(),
            },
            Inline::Math {
                tex: r"\alpha + \beta".into(),
            },
            Inline::Strong {
                content: vec![Inline::text("bold")],
            },
            Inline::Emphasis {
                content: vec![Inline::text("em")],
            },
            Inline::Strikethrough {
                content: vec![Inline::text("del")],
            },
            Inline::Underline {
                content: vec![Inline::text("u")],
            },
            Inline::Highlight {
                content: vec![Inline::text("hi")],
                color: Some("#ff0".into()),
            },
            Inline::SearchMatch {
                index: 1,
                current: true,
                content: vec![Inline::text("hit🦀")],
            },
            Inline::TextStyle {
                content: vec![Inline::text("styled")],
                color: None,
            },
            Inline::Superscript {
                content: vec![Inline::text("2")],
            },
            Inline::Subscript {
                content: vec![Inline::text("i")],
            },
            Inline::Small {
                content: vec![Inline::text("sm")],
            },
            Inline::Link {
                url: "https://example.com".into(),
                title: None,
                content: vec![Inline::text("lnk")],
            },
            Inline::Image(Image {
                alt: "🦀alt".into(),
                ..Image::new("a.png")
            }),
            Inline::Break,
            Inline::FootnoteReference {
                label: "z".into(),
                index: 0,
            },
            Inline::FootnoteReference {
                label: "a".into(),
                index: 9,
            },
            Inline::FootnoteReference {
                label: "b".into(),
                index: 10,
            },
            Inline::FootnoteReference {
                label: "c".into(),
                index: 999,
            },
            Inline::FootnoteReference {
                label: "max".into(),
                index: u32::MAX,
            },
            Inline::Custom(CustomNode::new("c1").with_content(vec![Inline::text("🦀c")])),
            Inline::Custom(
                CustomNode::new("c2")
                    .with_children(vec![
                        Block::paragraph(vec![Inline::text("x")]),
                        Block::paragraph(vec![Inline::text("y")]),
                    ])
                    .with_text("ignored"),
            ),
            Inline::Custom(CustomNode::new("c3").with_text("raw中文")),
        ];
        for inline in &all_inlines {
            assert_eq!(
                inline_units(inline),
                units(&inline.plain_text()),
                "{inline:?}"
            );
        }

        let blocks = vec![
            Block::paragraph(all_inlines),
            Block::Heading {
                level: 2,
                content: vec![Inline::text("标题🦀")],
                anchor: None,
                align: ColumnAlign::None,
            },
            Block::Blockquote {
                children: vec![
                    Block::paragraph(vec![Inline::text("q1")]),
                    Block::paragraph(vec![Inline::text("q2")]),
                ],
                alert: None,
            },
            Block::List {
                ordered: true,
                start: 1,
                loose: false,
                items: vec![
                    ListItem::new(vec![
                        Block::paragraph(vec![Inline::text("a")]),
                        Block::paragraph(vec![Inline::text("b")]),
                    ]),
                    ListItem::new(vec![Block::paragraph(vec![Inline::text("🦀")])]),
                ],
            },
            Block::CodeBlock(CodeBlock::new(Some("rs".into()), "let x = \"🦀\";\n\n")),
            Block::Math {
                tex: "E = mc^2".into(),
                source: Vec::new(),
            },
            Block::Table(Table {
                align: vec![],
                head: vec![
                    TableCell::new(vec![Inline::text("h1")]),
                    TableCell::new(vec![Inline::text("h2")]),
                ],
                rows: vec![
                    vec![
                        TableCell::new(vec![Inline::text("r1")]),
                        TableCell::new(vec![Inline::text("🦀")]),
                    ],
                    vec![],
                ],
            }),
            Block::Table(Table {
                align: vec![],
                head: vec![],
                rows: vec![
                    vec![TableCell::new(vec![Inline::text("no-head")])],
                    vec![
                        TableCell::new(vec![Inline::text("c1")]),
                        TableCell::new(vec![Inline::text("c2")]),
                    ],
                ],
            }),
            Block::Rule,
            Block::Details {
                open: false,
                summary: vec![Inline::text("sum")],
                children: vec![],
            },
            Block::Details {
                open: true,
                summary: vec![Inline::text("sum")],
                children: vec![
                    Block::paragraph(vec![Inline::text("d1")]),
                    Block::paragraph(vec![Inline::text("d2")]),
                ],
            },
            Block::Custom(
                CustomNode::new("b1")
                    .with_content(vec![Inline::text("content-wins")])
                    .with_children(vec![Block::paragraph(vec![Inline::text("ignored")])])
                    .with_text("ignored"),
            ),
            Block::Custom(
                CustomNode::new("b2")
                    .with_children(vec![
                        Block::paragraph(vec![Inline::text("ch1")]),
                        Block::paragraph(vec![Inline::text("ch2")]),
                    ])
                    .with_text("ignored"),
            ),
            Block::Custom(CustomNode::new("b3").with_text("leaf🦀")),
        ];
        for block in &blocks {
            assert_eq!(block_units(block), units(&block.plain_text()), "{block:?}");
        }
    }

    #[test]
    fn adjacent_and_straddling_ranges_across_inlines_and_surrogate_pairs() {
        let doc: Parsed = Document::new(vec![Block::paragraph(vec![
            Inline::text("pre "),
            Inline::Strong {
                content: vec![Inline::text("mid")],
            },
            Inline::Link {
                url: "https://example.com".into(),
                title: None,
                content: vec![Inline::text(" post")],
            },
        ])])
        .into();
        // Range covers "e mid po" across Text + Strong + Link.
        let marked = mark(&doc, &[TextViewRange::new(2, 10)], Some(0));
        assert_eq!(
            matches(&marked),
            [
                (0, true, "e ".into()),
                (0, true, "mid".into()),
                (0, true, " po".into()),
            ]
        );
        assert_eq!(marked.document().plain_text(), doc.document().plain_text());

        // Adjacent ranges splitting the same emoji surrogate pair (units 2..4 in "ab🦀cd").
        let crab = parsed("ab🦀cd");
        let split = mark(
            &crab,
            &[TextViewRange::new(2, 3), TextViewRange::new(3, 4)],
            Some(1),
        );
        assert_eq!(matches(&split), [(0, false, "🦀".into())]);
        let extend = mark(
            &crab,
            &[TextViewRange::new(0, 3), TextViewRange::new(3, 5)],
            Some(1),
        );
        assert_eq!(
            matches(&extend),
            [(0, false, "ab🦀".into()), (1, true, "c".into())]
        );
        assert_eq!(extend.document().plain_text(), "ab🦀cd");
    }

    #[test]
    fn empty_block_and_empty_text_inside_straddling_range_preserve_identity() {
        let doc: Parsed = Document::new(vec![
            Block::paragraph(vec![
                Inline::text(""),
                Inline::text("abc"),
                Inline::text(""),
            ]),
            Block::Rule,
            Block::paragraph(vec![Inline::text("def")]),
            Block::Rule,
            Block::paragraph(vec![Inline::text(""), Inline::text("untouched")]),
        ])
        .into();
        // Plain text: "abc" (0..3), "\n\n" (3..5), Rule (5..5), "\n\n" (5..7), "def" (7..10).
        // Range (2, 8) straddles Rule at index 1; blocks 3 and 4 are untouched.
        let marked = mark(&doc, &[TextViewRange::new(2, 8)], None);
        assert!(!SharedBlock::ptr_eq(&marked.blocks[0], &doc.blocks[0]));
        assert!(!SharedBlock::ptr_eq(&marked.blocks[1], &doc.blocks[1]));
        assert!(!SharedBlock::ptr_eq(&marked.blocks[2], &doc.blocks[2]));
        assert!(SharedBlock::ptr_eq(&marked.blocks[3], &doc.blocks[3]));
        assert!(SharedBlock::ptr_eq(&marked.blocks[4], &doc.blocks[4]));
        // Empty Inline::Text is dropped inside touched blocks, kept in untouched blocks.
        assert_eq!(
            *marked.blocks[0],
            Block::paragraph(vec![
                Inline::text("ab"),
                Inline::SearchMatch {
                    index: 0,
                    current: false,
                    content: vec![Inline::text("c")],
                },
            ])
        );
        assert_eq!(*marked.blocks[4], *doc.blocks[4]);

        // A range starting or ending right at the Rule's cursor (5) does not touch it.
        let non_straddling = mark(
            &doc,
            &[TextViewRange::new(2, 5), TextViewRange::new(5, 8)],
            None,
        );
        assert!(SharedBlock::ptr_eq(
            &non_straddling.blocks[1],
            &doc.blocks[1]
        ));
    }

    #[test]
    fn unsorted_overlapping_and_duplicate_ranges_keep_clipping_and_original_index_order() {
        let doc = parsed("abcdefghij");
        let marked = mark(
            &doc,
            &[
                TextViewRange::new(6, 9), // index 0
                TextViewRange::new(4, 2), // index 1 (inverted, ignored)
                TextViewRange::new(1, 5), // index 2 (duplicate first -> wins)
                TextViewRange::new(1, 5), // index 3 (duplicate second -> clipped away)
                TextViewRange::new(3, 7), // index 4 (clipped to 5..7, clips index 0 to 7..9)
                TextViewRange::new(2, 2), // index 5 (empty, ignored)
            ],
            Some(4),
        );
        assert_eq!(
            matches(&marked),
            [
                (2, false, "bcde".into()),
                (4, true, "fg".into()),
                (0, false, "hi".into()),
            ]
        );
    }

    #[test]
    fn early_tail_exit_keeps_trailing_block_pointers_and_block_at_matches_all_offsets() {
        let doc: Parsed = Document::new(vec![
            Block::Rule,
            Block::paragraph(vec![Inline::text("alpha")]),
            Block::paragraph(vec![Inline::text("beta 🦀")]),
            Block::Rule,
            Block::paragraph(vec![Inline::text("gamma")]),
            Block::paragraph(vec![Inline::text("delta")]),
        ])
        .into();
        let marked = mark(&doc, &[TextViewRange::new(1, 4)], Some(0));
        assert!(SharedBlock::ptr_eq(&marked.blocks[0], &doc.blocks[0]));
        assert!(!SharedBlock::ptr_eq(&marked.blocks[1], &doc.blocks[1]));
        for i in 2..doc.blocks.len() {
            assert!(SharedBlock::ptr_eq(&marked.blocks[i], &doc.blocks[i]));
        }

        let reference_block_at = |at: u32| -> Option<usize> {
            let mut cursor = 0;
            for (i, block) in doc.blocks.iter().enumerate() {
                if cursor > 0 {
                    cursor += 2;
                }
                cursor += block.plain_text().encode_utf16().count() as u32;
                if at < cursor {
                    return Some(i);
                }
            }
            doc.blocks.len().checked_sub(1)
        };
        let total = units(&doc.document().plain_text());
        for at in 0..=total + 5 {
            assert_eq!(block_at(&doc, at), reference_block_at(at), "at={at}");
        }
    }

    #[test]
    fn inline_code_and_fenced_code_blocks_are_marked() {
        let doc = parsed(
            "Call `find_needle()` before:\n\n```rust\nfn find_needle() {\n    let find_needle = 1;\n}\n```",
        );
        let ranges = find(&doc, "find_needle");
        assert_eq!(ranges.len(), 3, "{ranges:?}");
        let marked = mark(&doc, &ranges, Some(1));
        assert_eq!(
            matches(&marked),
            vec![
                (0, false, "find_needle".to_owned()),
                (1, true, "find_needle".to_owned()),
                (2, false, "find_needle".to_owned()),
            ]
        );
        assert_eq!(marked.document().plain_text(), doc.document().plain_text());
    }

    #[test]
    fn code_block_with_mismatched_content_keeps_subsequent_offsets_aligned() {
        use crate::text_view::document::{CodeBlock, Document};
        let mut doc = Document {
            blocks: vec![
                Block::CodeBlock(CodeBlock {
                    code: "let needle = 1;".into(),
                    content: vec![Inline::text("stale")],
                    ..CodeBlock::default()
                }),
                Block::Paragraph {
                    content: vec![Inline::text("after needle")],
                    align: Default::default(),
                },
            ],
            ..Document::default()
        };
        let plain = doc.plain_text();
        let ranges: Vec<TextViewRange> = plain
            .match_indices("needle")
            .map(|(at, m)| {
                let start = units(&plain[..at]);
                TextViewRange::new(start, start + units(m))
            })
            .collect();
        assert_eq!(ranges.len(), 2);
        mark_document(&mut doc, &ranges, Some(1));
        let Block::CodeBlock(code) = &doc.blocks[0] else {
            panic!("expected code block");
        };
        assert_eq!(code.search_matches.len(), 1);
        assert_eq!(
            &code.code[code.search_matches[0].start..code.search_matches[0].end],
            "needle"
        );
        let Block::Paragraph { content, .. } = &doc.blocks[1] else {
            panic!("expected paragraph");
        };
        let mut marked_para = Vec::new();
        for inline in content {
            if let Inline::SearchMatch {
                content, current, ..
            } = inline
            {
                let mut text = String::new();
                crate::text_view::document::inline_text(content, &mut text);
                marked_para.push((*current, text));
            }
        }
        assert_eq!(marked_para, vec![(true, "needle".to_owned())]);
    }

    #[test]
    fn code_block_trailing_newline_annotated_content_and_equal_length_stale_content() {
        let mut valid = Document {
            blocks: vec![
                Block::CodeBlock(CodeBlock {
                    code: "let needle = 1;
"
                    .into(),
                    content: vec![Inline::text(
                        "let needle = 1;
",
                    )],
                    ..CodeBlock::default()
                }),
                Block::Paragraph {
                    content: vec![Inline::text("tail needle")],
                    align: Default::default(),
                },
            ],
            ..Document::default()
        };
        let plain = valid.plain_text();
        let ranges: Vec<TextViewRange> = plain
            .match_indices("needle")
            .map(|(at, m)| {
                let start = units(&plain[..at]);
                TextViewRange::new(start, start + units(m))
            })
            .collect();
        assert_eq!(ranges.len(), 2);
        mark_document(&mut valid, &ranges, Some(0));
        let Block::CodeBlock(code) = &valid.blocks[0] else {
            panic!("expected code block");
        };
        assert!(code.search_matches.is_empty());
        assert!(
            code.content
                .iter()
                .any(|inline| matches!(inline, Inline::SearchMatch { current: true, .. }))
        );
        let Block::Paragraph { content, .. } = &valid.blocks[1] else {
            panic!("expected paragraph");
        };
        assert!(
            content
                .iter()
                .any(|inline| matches!(inline, Inline::SearchMatch { current: false, .. }))
        );

        // Equal-length stale content does not spell code.code, so search must mark code.search_matches.
        let mut stale = Document {
            blocks: vec![Block::CodeBlock(CodeBlock {
                code: "needle".into(),
                content: vec![Inline::text("xxxxxx")],
                ..CodeBlock::default()
            })],
            ..Document::default()
        };
        mark_document(&mut stale, &[TextViewRange::new(0, 6)], Some(0));
        let Block::CodeBlock(code) = &stale.blocks[0] else {
            panic!("expected code block");
        };
        assert_eq!(code.search_matches.len(), 1);
        assert_eq!(
            &code.code[code.search_matches[0].start..code.search_matches[0].end],
            "needle"
        );
    }
}
