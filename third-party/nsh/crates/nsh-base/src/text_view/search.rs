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
//! adds the list markers). A range inside a code block, a formula, an
//! image's alt text or a custom node counts but is not drawn. Blocks no
//! range touches keep their allocation, so their rows are not made again,
//! and moving the current match only remakes the two blocks it leaves and
//! enters: their spans keep their ends, and only a color changes.

use nsh_core::element::{JsHost, JsIn, JsOwned, JsValue, PropError, TsTypes};

use super::document::{Block, Document, Inline};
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
    let blocks = parsed
        .blocks
        .iter()
        .map(|block| {
            // As `Document::plain_text`: a blank line after any text.
            if marker.cursor > 0 {
                marker.cursor += 2;
            }
            let len = units(&block.plain_text());
            if marker.touches(len) {
                let mut block = Block::clone(block);
                marker.block(&mut block);
                SharedBlock::new(block)
            } else {
                marker.cursor += len;
                block.clone()
            }
        })
        .collect();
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
        cursor += units(&block.plain_text());
        if at < cursor {
            return Some(i);
        }
    }
    parsed.blocks.len().checked_sub(1)
}

/// The length of `text` in UTF-16 code units.
fn units(text: &str) -> u32 {
    text.encode_utf16().count() as u32
}

/// The byte offset of UTF-16 offset `at` in `text`: inside a character
/// (half of an emoji's surrogate pair), its start, or its end with
/// `after`, so a match takes whole characters.
fn byte_at(text: &str, at: u32, after: bool) -> usize {
    let mut units = 0;
    for (i, c) in text.char_indices() {
        let next = units + c.len_utf16() as u32;
        if at <= units {
            return i;
        }
        if at < next {
            return if after { i + c.len_utf8() } else { i };
        }
        units = next;
    }
    text.len()
}

/// The walk over a document's plain text, marking the matches.
struct Marker {
    /// The ranges, by start, apart, each with its place among the app's.
    ranges: Vec<(u32, u32, u32)>,
    current: Option<u32>,
    /// Where the walk is in the plain text.
    cursor: u32,
}

impl Marker {
    fn new(ranges: &[TextViewRange], current: Option<u32>) -> Self {
        let mut sorted: Vec<(u32, u32, u32)> = ranges
            .iter()
            .enumerate()
            .filter(|(_, r)| r.start < r.end)
            .map(|(i, r)| (r.start, r.end, i as u32))
            .collect();
        sorted.sort_by_key(|&(start, end, _)| (start, end));
        // Overlapping ranges: each keeps what the ones before left of it.
        let mut apart: Vec<(u32, u32, u32)> = Vec::with_capacity(sorted.len());
        for (start, end, index) in sorted {
            let start = apart
                .last()
                .map_or(start, |&(_, before, _)| start.max(before));
            if start < end {
                apart.push((start, end, index));
            }
        }
        Self {
            ranges: apart,
            current,
            cursor: 0,
        }
    }

    /// Whether a range meets the `len` units at the cursor.
    fn touches(&self, len: u32) -> bool {
        let (from, to) = (self.cursor, self.cursor + len);
        self.ranges
            .iter()
            .any(|&(start, end, _)| start < to && end > from)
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
            // Code, formulas, rules and custom nodes count, unmarked.
            other => self.cursor += units(&other.plain_text()),
        }
    }

    /// Marks `inlines`, as `inline_text` counts them.
    fn inlines(&mut self, inlines: &mut Vec<Inline>) {
        let mut out = Vec::with_capacity(inlines.len());
        for mut inline in inlines.drain(..) {
            match &mut inline {
                Inline::Text { text } => {
                    self.text(text, &mut out);
                    continue;
                }
                Inline::Source { content, .. }
                | Inline::Strong { content }
                | Inline::Emphasis { content }
                | Inline::Strikethrough { content }
                | Inline::Underline { content }
                | Inline::Highlight { content, .. }
                | Inline::TextStyle { content, .. }
                | Inline::Superscript { content }
                | Inline::Subscript { content }
                | Inline::Small { content }
                | Inline::Link { content, .. } => self.inlines(content),
                // Code spans, formulas, images, breaks, footnote numbers and
                // custom nodes count, unmarked.
                other => self.cursor += units(&other.plain_text()),
            }
            out.push(inline);
        }
        *inlines = out;
    }

    /// `text` into `out`, the parts the ranges cover as matches.
    fn text(&mut self, text: &str, out: &mut Vec<Inline>) {
        let (from, len) = (self.cursor, units(text));
        self.cursor += len;
        let mut done = 0;
        for &(start, end, index) in &self.ranges {
            if end <= from || start >= from + len {
                continue;
            }
            let a = byte_at(text, start.saturating_sub(from), false).max(done);
            let b = byte_at(text, (end - from).min(len), true);
            if a >= b {
                continue;
            }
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
        if done < text.len() {
            out.push(Inline::Text {
                text: text[done..].to_owned(),
            });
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
}
