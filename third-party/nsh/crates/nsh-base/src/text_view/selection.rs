//! What a [`super::TextView`]'s ref reads of its selection
//! (`selectedText`): the text, or the selected part of the document as
//! Markdown or HTML.
//!
//! A platform reports the selected text as a copy gives it, and where it
//! starts in the copy of the whole view. That text is found again in the
//! document's own text ([`Document::plain_text`]): the two differ only in
//! their whitespace (a copy breaks blocks with one line break, the document
//! with a blank line), so they are compared without it, the start telling
//! repeated text apart. A copy gives a typeset formula as its source
//! (`$tex$` inline, `$$\ntex\n$$` for a block, via `copyText`), an
//! un-typesettable formula as its plain TeX without delimiters, and omits
//! custom-rendered formulas without `copyText` and images, so each atom is
//! matched in the form the copy has and kept when inside the range. The
//! document is then cut to the found range, node by node, and written out;
//! a selection of all of it gives the source as it came, when it came in
//! that format.

use std::fmt::Write as _;

use nsh_core::prelude::*;

use super::document::{Alert, Block, ColumnAlign, Document, Inline, ListItem, Table, TableCell};

/// The form [`TextViewApi::selected_text`](super::TextViewApi::selected_text)
/// gives the selection in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PropEnum)]
#[non_exhaustive]
pub enum TextSelectionFormat {
    /// The text, as a copy gives it.
    #[default]
    Plain,
    /// The selected nodes as Markdown: the source as written when all of
    /// it is selected.
    Markdown,
    /// The selected nodes as HTML: the source as written when all of it is
    /// selected.
    Html,
}

/// The options of
/// [`TextViewApi::selected_text`](super::TextViewApi::selected_text).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, JsObject)]
#[non_exhaustive]
pub struct TextSelectionOptions {
    /// The form to give it in (default `plain`).
    #[prop(default)]
    pub format: TextSelectionFormat,
}

impl TextSelectionOptions {
    /// The selection in `format`.
    pub fn format(format: TextSelectionFormat) -> Self {
        Self { format }
    }
}

/// The selection a platform last reported.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Reported {
    pub text: String,
    pub start: Option<u32>,
}

/// The source the document came from.
pub(crate) enum Source {
    Markdown(String),
    Html(String),
    None,
}

/// The selection `reported` of `doc` (from `source`) in `format`.
pub(crate) fn selected(
    doc: &Document,
    source: &Source,
    reported: &Reported,
    format: TextSelectionFormat,
) -> String {
    let text = reported.text.as_str();
    if text.is_empty() || format == TextSelectionFormat::Plain {
        return text.to_owned();
    }
    let plain = doc.plain_text();
    let (masked, atoms) = atom_spans(doc, &plain);
    debug_assert_eq!(masked.len(), plain.len());
    // A copy has the list items' markers, which the document's text has not.
    let unmarked = without_list_markers(text);
    let has_inline = atoms.iter().any(|(kind, _)| *kind == Atom::InlineMath);
    let has_block = atoms.iter().any(|(kind, _)| *kind == Atom::BlockMath);
    let has_math = has_inline || has_block;
    let has_both_math = has_inline && has_block;
    let math_count = atoms
        .iter()
        .filter(|(kind, _)| matches!(kind, Atom::InlineMath | Atom::BlockMath))
        .count();
    let plain_hay = shown(&plain);
    let find = |text: &str| {
        let has_dollar = text.contains('$');
        locate(&plain, &plain_hay, text, reported.start)
            .or_else(|| {
                (has_math && has_dollar).then(|| {
                    locate(
                        &plain,
                        &hay_for(&plain, &atoms, Some(1), Some(2), false),
                        text,
                        reported.start,
                    )
                })?
            })
            .or_else(|| {
                (!atoms.is_empty())
                    .then(|| locate(&plain, &shown(&masked), text, reported.start))?
            })
            .or_else(|| {
                (math_count >= 2 && has_dollar)
                    .then(|| {
                        locate(
                            &plain,
                            &hay_for_typeset(&plain, &atoms, text)?,
                            text,
                            reported.start,
                        )
                    })
                    .flatten()
            })
            .or_else(|| {
                (has_both_math && has_dollar).then(|| {
                    locate(
                        &plain,
                        &hay_for(&plain, &atoms, Some(1), None, false),
                        text,
                        reported.start,
                    )
                })?
            })
            .or_else(|| {
                (has_both_math && has_dollar).then(|| {
                    locate(
                        &plain,
                        &hay_for(&plain, &atoms, Some(1), Some(0), false),
                        text,
                        reported.start,
                    )
                })?
            })
            .or_else(|| {
                (has_both_math && has_dollar).then(|| {
                    locate(
                        &plain,
                        &hay_for(&plain, &atoms, Some(0), Some(2), false),
                        text,
                        reported.start,
                    )
                })?
            })
            .map(|(from, to)| widen(&masked, text, from, to))
    };
    // The text as copied first: a paragraph of the document may itself
    // start with what reads as a marker (`2. place`, #3284).
    let found = if unmarked == text {
        find(text)
    } else {
        find(text).or_else(|| find(&unmarked))
    };
    let Some((from, to)) = found else {
        // Not found (text the document does not have, such as custom
        // rendered content or a marker made selectable by the app): the
        // text itself, in the format.
        return match format {
            TextSelectionFormat::Html => {
                let mut out = String::from("<p>");
                escape(text, &mut out);
                out.push_str("</p>");
                out
            }
            _ => escape_markdown(text),
        };
    };
    let outside = |s: &str| s.chars().all(|c| c.is_whitespace() || c == ATOM);
    let all = outside(&masked[..from]) && outside(&masked[to..]);
    match (format, source, all) {
        (TextSelectionFormat::Markdown, Source::Markdown(s), true)
        | (TextSelectionFormat::Html, Source::Html(s), true) => return s.clone(),
        _ => {}
    }
    let part = if all { doc.clone() } else { cut(doc, from, to) };
    match format {
        TextSelectionFormat::Html => to_html(&part),
        _ => to_markdown(&part),
    }
}

/// `text` (a copy) without the markers of its list items: a bullet, a
/// number or a task's box, its own text before the item's text on its line
/// and a tab after it, as a copy joins the texts of a line
/// (`view.rs` puts the marker first in the item).
fn without_list_markers(text: &str) -> std::borrow::Cow<'_, str> {
    fn marker(line: &str) -> Option<usize> {
        // `•\tItem` (a marker cell) or `• Item` (a copy's marker, #3284).
        let (cell, _) = line.split_once('\t').or_else(|| line.split_once(' '))?;
        let cell_trimmed = cell.trim_end();
        let is_marker = matches!(cell_trimmed, "•" | "◦" | "▪" | "☐" | "☑")
            || cell_trimmed
                .strip_suffix('.')
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        is_marker.then_some(cell.len() + 1)
    }
    if !text.split('\n').any(|line| marker(line).is_some()) {
        return std::borrow::Cow::Borrowed(text);
    }
    let lines: Vec<&str> = text
        .split('\n')
        .map(|line| marker(line).map_or(line, |len| &line[len..]))
        .collect();
    std::borrow::Cow::Owned(lines.join("\n"))
}

/// What [`atom_spans`] writes in place of each byte of an atom's text in
/// `masked`.
const ATOM: char = '\u{1}';

/// The kinds of atoms: what a copy gives otherwise than their text in the
/// document ([`Document::plain_text`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Atom {
    /// A formula in text.
    InlineMath,
    /// A formula block.
    BlockMath,
    /// An image (its `alt`).
    Image,
}

/// Returns `(masked, spans)`: `masked` is `plain` with every atom's bytes
/// replaced by [`ATOM`], and `spans` lists each atom's kind and exact byte
/// range in `plain` (including empty atoms). Walks `doc` in the exact order
/// of [`Document::plain_text`], so empty atoms and control characters in
/// text never shift offsets.
fn atom_spans(doc: &Document, plain: &str) -> (String, Vec<(Atom, std::ops::Range<usize>)>) {
    fn walk_custom(
        node: &super::document::CustomNode,
        out: &mut String,
        spans: &mut Vec<(Atom, std::ops::Range<usize>)>,
    ) {
        if !node.content.is_empty() {
            walk_inlines(&node.content, out, spans);
        } else if !node.children.is_empty() {
            walk_blocks(&node.children, "\n\n", out, spans);
        } else {
            out.push_str(&node.text);
        }
    }
    fn walk_inlines(
        list: &[Inline],
        out: &mut String,
        spans: &mut Vec<(Atom, std::ops::Range<usize>)>,
    ) {
        for inline in list {
            match inline {
                Inline::Text { text } | Inline::Keyboard { text } => out.push_str(text),
                Inline::Code { code } => out.push_str(code),
                Inline::Math { tex } => {
                    let start = out.len();
                    out.push_str(tex);
                    spans.push((Atom::InlineMath, start..out.len()));
                }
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
                | Inline::Link { content, .. } => walk_inlines(content, out, spans),
                Inline::Image(image) => {
                    let start = out.len();
                    out.push_str(&image.alt);
                    spans.push((Atom::Image, start..out.len()));
                }
                Inline::Break => out.push('\n'),
                Inline::FootnoteReference { index, .. } => {
                    out.push('[');
                    out.push_str(&index.to_string());
                    out.push(']');
                }
                Inline::Custom(node) => walk_custom(node, out, spans),
            }
        }
    }
    fn walk_blocks(
        list: &[Block],
        sep: &str,
        out: &mut String,
        spans: &mut Vec<(Atom, std::ops::Range<usize>)>,
    ) {
        for (i, block) in list.iter().enumerate() {
            if i > 0 {
                out.push_str(sep);
            }
            walk_block(block, out, spans);
        }
    }
    fn walk_block(
        block: &Block,
        out: &mut String,
        spans: &mut Vec<(Atom, std::ops::Range<usize>)>,
    ) {
        match block {
            Block::Paragraph { content, .. } | Block::Heading { content, .. } => {
                walk_inlines(content, out, spans)
            }
            Block::Blockquote { children, .. } => walk_blocks(children, "\n\n", out, spans),
            Block::List { items, .. } => {
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push('\n');
                    }
                    walk_blocks(&item.children, "\n", out, spans);
                }
            }
            Block::CodeBlock(code) => out.push_str(code.code.trim_end_matches('\n')),
            Block::Math { tex, .. } => {
                let start = out.len();
                out.push_str(tex);
                spans.push((Atom::BlockMath, start..out.len()));
            }
            Block::Table(table) => {
                for (i, row) in table.all_rows().enumerate() {
                    if i > 0 {
                        out.push('\n');
                    }
                    for (j, cell) in row.iter().enumerate() {
                        if j > 0 {
                            out.push('\t');
                        }
                        walk_inlines(&cell.content, out, spans);
                    }
                }
            }
            Block::Rule => {}
            Block::Details {
                summary, children, ..
            } => {
                walk_inlines(summary, out, spans);
                if !children.is_empty() {
                    out.push_str("\n\n");
                    walk_blocks(children, "\n\n", out, spans);
                }
            }
            Block::Custom(node) => walk_custom(node, out, spans),
        }
    }

    let mut out = String::with_capacity(plain.len());
    let mut spans = Vec::new();
    let notes = doc.footnotes.iter().flat_map(|f| f.children.iter());
    for block in doc.blocks.iter().chain(notes) {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        walk_block(block, &mut out, &mut spans);
    }
    debug_assert_eq!(out, plain);

    let mut masked_bytes = out.into_bytes();
    for (_, range) in &spans {
        masked_bytes[range.clone()].fill(ATOM as u8);
    }
    let masked = String::from_utf8(masked_bytes).expect("ATOM is ASCII");
    (masked, spans)
}

/// A character of `plain` as a copy may give it, with the byte range it
/// covers in `plain`. Synthetic formula delimiters (`$`) use a zero-width
/// range at the formula's start or end so both ends stay on UTF-8
/// character boundaries of `plain`. `delim` marks block `$$` halves so a
/// single-`$` inline query never matches inside a `$$…$$` block delimiter:
/// `0` for normal text or inline `$`, `1` for the first `$` of a block
/// `$$`, and `2` for the second `$` of a block `$$`.
#[derive(Clone, Copy)]
struct Hay {
    start: usize,
    end: usize,
    ch: char,
    delim: u8,
}

/// Builds a linear search sequence for `plain` from `spans`, asking
/// `wrap_of(kind, atom_text)` how each atom is represented: `None` omits it,
/// `Some(0)` emits its plain text without delimiters, `Some(1)` wraps it in
/// `$…$`, and `Some(2)` wraps it in block `$$…$$` (marked with `delim`
/// `1`/`2`).
fn hay_for_with(
    plain: &str,
    spans: &[(Atom, std::ops::Range<usize>)],
    mut wrap_of: impl FnMut(Atom, &str) -> Option<usize>,
) -> Vec<Hay> {
    let push_slice = |out: &mut Vec<Hay>, start: usize, end: usize| {
        for (rel, ch) in plain[start..end].char_indices() {
            if !ch.is_whitespace() {
                let at = start + rel;
                out.push(Hay {
                    start: at,
                    end: at + ch.len_utf8(),
                    ch,
                    delim: 0,
                });
            }
        }
    };
    let push_delims = |out: &mut Vec<Hay>, at: usize, count: usize| match count {
        1 => out.push(Hay {
            start: at,
            end: at,
            ch: '$',
            delim: 0,
        }),
        2 => {
            out.push(Hay {
                start: at,
                end: at,
                ch: '$',
                delim: 1,
            });
            out.push(Hay {
                start: at,
                end: at,
                ch: '$',
                delim: 2,
            });
        }
        _ => {}
    };
    let mut out = Vec::with_capacity(plain.len() + spans.len() * 4);
    let mut cursor = 0;
    for (kind, range) in spans {
        push_slice(&mut out, cursor, range.start);
        if let Some(count) = wrap_of(*kind, &plain[range.start..range.end]) {
            if count > 0 && !range.is_empty() {
                push_delims(&mut out, range.start, count);
                push_slice(&mut out, range.start, range.end);
                push_delims(&mut out, range.end, count);
            } else if count == 0 {
                push_slice(&mut out, range.start, range.end);
            }
        }
        cursor = range.end;
    }
    push_slice(&mut out, cursor, plain.len());
    out
}

/// Builds a linear search sequence for `plain` from `spans`:
/// - `inline_math` / `block_math`: `None` omits the formula, `Some(0)` emits
///   its plain TeX without delimiters, `Some(1)` wraps it in `$…$`, and
///   `Some(2)` wraps it in block `$$…$$` (marked with `delim` `1`/`2`).
/// - `images`: whether image `alt` text is included or omitted.
fn hay_for(
    plain: &str,
    spans: &[(Atom, std::ops::Range<usize>)],
    inline_math: Option<usize>,
    block_math: Option<usize>,
    images: bool,
) -> Vec<Hay> {
    hay_for_with(plain, spans, |kind, _| match kind {
        Atom::Image => images.then_some(0),
        Atom::InlineMath => inline_math,
        Atom::BlockMath => block_math,
    })
}

/// Builds a linear search sequence using the cached built-in formula
/// typesetter so a selection mixing typeset (`$`/`$$`) and un-typesettable
/// (plain TeX) formulas of the same kind matches in one KMP pass.
///
/// Formulas whose first and last non-whitespace characters do not appear in
/// `text` cannot have their delimiter boundary crossed by `text`, so they
/// skip `can_typeset` and keep their default delimiter width.
fn hay_for_typeset(
    plain: &str,
    spans: &[(Atom, std::ops::Range<usize>)],
    text: &str,
) -> Option<Vec<Hay>> {
    super::formula::can_typeset("", false)?;
    let mut needle = String::with_capacity(text.len());
    let mut ascii = 0u128;
    let mut non_ascii: Option<std::collections::HashSet<char>> = None;
    for c in text
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '\u{FFFC}')
    {
        needle.push(c);
        if c.is_ascii() {
            ascii |= 1u128 << (c as u32);
        } else {
            non_ascii.get_or_insert_with(Default::default).insert(c);
        }
    }
    let nb = needle.as_bytes();
    let hash2 = |w: &[u8]| -> usize {
        (((u32::from(w[0]) << 8) | u32::from(w[1])).wrapping_mul(0x9E37) & 16383) as usize
    };
    let mut pairs2 = [0u64; 256];
    for w in nb.windows(2) {
        let h = hash2(w);
        pairs2[h >> 6] |= 1u64 << (h & 63);
    }
    let hash4 = |w: &[u8]| -> (usize, usize) {
        let v = u32::from_ne_bytes([w[0], w[1], w[2], w[3]]);
        (
            (v.wrapping_mul(0x9E37_79B1) >> 16) as usize,
            (v.wrapping_mul(0x85EB_CA6B) >> 16) as usize,
        )
    };
    let windows4 = (nb.len() >= 4).then(|| {
        let mut bits = vec![0u64; 1024];
        for w in nb.windows(4) {
            let (h1, h2) = hash4(w);
            bits[h1 >> 6] |= 1u64 << (h1 & 63);
            bits[h2 >> 6] |= 1u64 << (h2 & 63);
        }
        bits
    });
    let in_text = |c: char| {
        if c.is_ascii() {
            (ascii & (1u128 << (c as u32))) != 0
        } else {
            non_ascii.as_ref().is_some_and(|set| set.contains(&c))
        }
    };
    let has_window4 = |bits: &[u64], w: &[u8]| {
        let (h1, h2) = hash4(w);
        (bits[h1 >> 6] & (1u64 << (h1 & 63))) != 0 && (bits[h2 >> 6] & (1u64 << (h2 & 63))) != 0
    };
    let mut compact = String::new();
    Some(hay_for_with(plain, spans, |kind, tex| match kind {
        Atom::Image => None,
        Atom::InlineMath | Atom::BlockMath => {
            let is_block = kind == Atom::BlockMath;
            let default_wrap = if is_block { 2 } else { 1 };
            if let Some(ok) = super::formula::cached_can_typeset(tex, is_block) {
                return Some(if ok { default_wrap } else { 0 });
            }
            let first = tex.chars().find(|c| !c.is_whitespace());
            let last = tex.chars().rev().find(|c| !c.is_whitespace());
            let first_hit = first.is_some_and(in_text);
            let last_hit = last.is_some_and(in_text);
            if !first_hit && !last_hit {
                return Some(default_wrap);
            }
            compact.clear();
            compact.extend(tex.chars().filter(|c| !c.is_whitespace()));
            let cb = compact.as_bytes();
            let may_contain = if cb.len() > nb.len() {
                false
            } else if cb.len() == 1 {
                first_hit
            } else if cb.len() < 4 {
                cb.windows(2).all(|w| {
                    let h = hash2(w);
                    (pairs2[h >> 6] & (1u64 << (h & 63))) != 0
                })
            } else if let Some(bits) = &windows4 {
                let mid = (cb.len() / 2).saturating_sub(2).min(cb.len() - 4);
                has_window4(bits, &cb[..4])
                    && has_window4(bits, &cb[mid..mid + 4])
                    && has_window4(bits, &cb[cb.len() - 4..])
            } else {
                false
            };
            let overlaps = may_contain
                || (first_hit
                    && compact
                        .char_indices()
                        .skip(1)
                        .map(|(i, _)| i)
                        .chain(std::iter::once(compact.len()))
                        .take_while(|&p| p <= nb.len())
                        .any(|p| needle.ends_with(&compact[..p])))
                || (last_hit
                    && compact
                        .char_indices()
                        .map(|(i, _)| i)
                        .filter(|&s| compact.len() - s <= nb.len())
                        .any(|s| needle.starts_with(&compact[s..])));
            if !overlaps {
                return Some(default_wrap);
            }
            if super::formula::can_typeset(tex, is_block) == Some(true) {
                Some(default_wrap)
            } else {
                Some(0)
            }
        }
    }))
}

/// The characters of `text` (the document's plain text) that a copy is
/// compared by, with their byte ranges: all but whitespace and masked atoms.
fn shown(text: &str) -> Vec<Hay> {
    text.char_indices()
        .filter(|(_, c)| !c.is_whitespace() && *c != ATOM)
        .map(|(at, ch)| Hay {
            start: at,
            end: at + ch.len_utf8(),
            ch,
            delim: 0,
        })
        .collect()
}

/// `from..to` widened over the atoms just before or after it when `text`
/// reaches past its first or last line there: an atom alone in its line (a
/// formula block) leaves only that line break in the copy.
fn widen(masked: &str, text: &str, mut from: usize, mut to: usize) -> (usize, usize) {
    let breaks = |s: &str| {
        s.chars()
            .take_while(|c| c.is_whitespace())
            .any(|c| c == '\n')
    };
    let atom_or_space = |c: char| c.is_whitespace() || c == ATOM;
    if breaks(text) {
        let before = &masked[..from];
        let kept = before.trim_end_matches(atom_or_space);
        if before[kept.len()..].contains(ATOM) {
            from =
                kept.len() + (before[kept.len()..].len() - before[kept.len()..].trim_start().len());
        }
    }
    if breaks(&text.chars().rev().collect::<String>()) {
        let after = &masked[to..];
        let kept = after.trim_start_matches(atom_or_space);
        let gap = &after[..after.len() - kept.len()];
        if gap.contains(ATOM) {
            to += gap.trim_end().len();
        }
    }
    (from, to)
}

/// The byte range of `text` in `plain`, compared without whitespace and
/// masked atoms by `hay` (`plain`'s characters as a copy may give them,
/// with their byte ranges: [`shown`], [`sourced`]): of the matches, the
/// one starting nearest to `start` (UTF-16 units of the view's copy).
/// Atoms inside the range are in it.
fn locate(plain: &str, hay: &[Hay], text: &str, start: Option<u32>) -> Option<(usize, usize)> {
    let needle: Vec<char> = text
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '\u{FFFC}')
        .collect();
    if needle.is_empty() || needle.len() > hay.len() {
        return None;
    }
    // KMP keeps the matching prefix after a mismatch or a full match:
    // overlapping occurrences can be closest to the reported selection.
    let mut prefix = vec![0; needle.len()];
    for i in 1..needle.len() {
        let mut n = prefix[i - 1];
        while n > 0 && needle[n] != needle[i] {
            n = prefix[n - 1];
        }
        prefix[i] = n + usize::from(needle[n] == needle[i]);
    }

    let want = start.unwrap_or(0) as usize;
    let (mut byte, mut utf16) = (0, 0usize);
    let mut best: Option<(usize, usize, usize)> = None;
    let mut matched = 0;
    for (i, h) in hay.iter().enumerate() {
        while matched > 0 && needle[matched] != h.ch {
            matched = prefix[matched - 1];
        }
        matched += usize::from(needle[matched] == h.ch);
        if matched != needle.len() {
            continue;
        }
        matched = prefix[matched - 1];
        let first = i + 1 - needle.len();
        let from = hay[first].start;
        let to = h.end;
        // Reject half-split block `$$` delimiters so inline `$tex$` never
        // matches inside a `$$…$$` block.
        if hay[first].delim == 2 || h.delim == 1 {
            continue;
        }
        // A synthetic delimiter alone covers no document text.
        if from == to {
            continue;
        }
        if want == 0 {
            return Some((from, to));
        }
        // Starts only advance. Count each intervening UTF-16 unit once,
        // stopping at the first match on or beyond the requested start.
        utf16 += plain[byte..from].encode_utf16().count();
        byte = from;
        let distance = utf16.abs_diff(want);
        if best.is_none_or(|(d, _, _)| distance < d) {
            best = Some((distance, from, to));
        }
        if utf16 >= want {
            break;
        }
    }
    best.map(|(_, from, to)| (from, to))
}

// --- Cutting ----------------------------------------------------------------
//
// Walks the document as `Document::plain_text` writes it, keeping what
// falls in `from..to` (bytes of that text).

struct Cut {
    pos: usize,
    from: usize,
    to: usize,
}

impl Cut {
    fn advance(&mut self, s: &str) {
        self.pos += s.len();
    }

    /// The part of `s` (at the current position) in the range, if any.
    fn take(&mut self, s: &str) -> Option<String> {
        let start = self.pos;
        let end = start + s.len();
        self.pos = end;
        if end <= self.from || start >= self.to {
            return None;
        }
        let a = self.from.saturating_sub(start);
        let b = (self.to - start).min(s.len());
        let (a, b) = (floor(s, a), ceil(s, b));
        (a < b).then(|| s[a..b].to_owned())
    }

    /// Whether `len` bytes from the current position meet the range
    /// (moving past them); an empty node, when it is inside.
    fn meets(&mut self, len: usize) -> bool {
        let start = self.pos;
        self.pos += len;
        if len == 0 {
            return start > self.from && start < self.to;
        }
        start < self.to && start + len > self.from
    }

    fn inlines(&mut self, inlines: &[Inline]) -> Vec<Inline> {
        let mut out = Vec::new();
        for inline in inlines {
            let kept = match inline {
                Inline::Text { text } => self.take(text).map(Inline::text),
                Inline::Keyboard { text } => self.take(text).map(|text| Inline::Keyboard { text }),
                Inline::Code { code } => self.take(code).map(|code| Inline::Code { code }),
                Inline::CodeMarked { content } => {
                    let mut text = String::new();
                    super::document::inline_text(content, &mut text);
                    self.take(&text).map(|code| Inline::Code { code })
                }
                Inline::Source { content, .. } | Inline::Mark { content, .. } => {
                    out.extend(self.inlines(content));
                    None
                }
                Inline::Strong { content }
                | Inline::Emphasis { content }
                | Inline::Strikethrough { content }
                | Inline::Underline { content }
                | Inline::Highlight { content, .. }
                | Inline::TextStyle { content, .. }
                | Inline::Superscript { content }
                | Inline::Subscript { content }
                | Inline::Small { content }
                | Inline::Link { content, .. } => {
                    let inner = self.inlines(content);
                    (!inner.is_empty()).then(|| {
                        let mut node = inline.clone();
                        if let Some(c) = content_mut(&mut node) {
                            *c = inner;
                        }
                        node
                    })
                }
                other => {
                    let len = other.plain_text().len();
                    self.meets(len).then(|| other.clone())
                }
            };
            out.extend(kept);
        }
        out
    }

    fn blocks(&mut self, blocks: &[Block], sep: &str) -> Vec<Block> {
        let mut out = Vec::new();
        for (i, b) in blocks.iter().enumerate() {
            if i > 0 {
                self.advance(sep);
            }
            out.extend(self.block(b));
        }
        out
    }

    fn block(&mut self, block: &Block) -> Option<Block> {
        match block {
            Block::Paragraph { content, align } => {
                let content = self.inlines(content);
                (!content.is_empty()).then_some(Block::Paragraph {
                    content,
                    align: *align,
                })
            }
            Block::Heading {
                level,
                content,
                anchor,
                align,
            } => {
                let content = self.inlines(content);
                (!content.is_empty()).then(|| Block::Heading {
                    level: *level,
                    content,
                    anchor: anchor.clone(),
                    align: *align,
                })
            }
            Block::Blockquote { children, alert } => {
                let children = self.blocks(children, "\n\n");
                (!children.is_empty()).then_some(Block::Blockquote {
                    children,
                    alert: *alert,
                })
            }
            Block::List {
                ordered,
                start,
                loose,
                items,
            } => {
                let mut kept = Vec::new();
                let mut first = None;
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        self.advance("\n");
                    }
                    let children = self.blocks(&item.children, "\n");
                    if !children.is_empty() {
                        first.get_or_insert(i);
                        kept.push(ListItem {
                            checked: item.checked,
                            children,
                        });
                    }
                }
                (!kept.is_empty()).then(|| Block::List {
                    ordered: *ordered,
                    start: start + first.unwrap_or(0) as u32,
                    loose: *loose,
                    items: kept,
                })
            }
            Block::CodeBlock(code) => {
                let text = code.code.trim_end_matches('\n');
                self.take(text).map(|part| {
                    let mut code = code.clone();
                    code.code = part;
                    code.content.clear();
                    Block::CodeBlock(code)
                })
            }
            Block::Table(table) => {
                let has_head = !table.head.is_empty();
                let rows: Vec<&Vec<TableCell>> = table.all_rows().collect();
                let mut kept = Vec::new();
                for (i, row) in rows.iter().enumerate() {
                    if i > 0 {
                        self.advance("\n");
                    }
                    let mut any = false;
                    let mut cells = Vec::new();
                    for (j, cell) in row.iter().enumerate() {
                        if j > 0 {
                            self.advance("\t");
                        }
                        let content = self.inlines(&cell.content);
                        any |= !content.is_empty();
                        cells.push(TableCell {
                            content,
                            colspan: cell.colspan,
                        });
                    }
                    if any {
                        kept.push((i, cells));
                    }
                }
                if kept.is_empty() {
                    return None;
                }
                // The header stays a header; rows without it keep the
                // table's own header.
                let mut kept = kept.into_iter();
                let head = if has_head && kept.as_slice()[0].0 == 0 {
                    kept.next().map(|(_, c)| c).unwrap_or_default()
                } else {
                    table.head.clone()
                };
                Some(Block::Table(Table {
                    align: table.align.clone(),
                    head,
                    rows: kept.map(|(_, c)| c).collect(),
                }))
            }
            Block::Details {
                open,
                summary,
                children,
            } => {
                let summary_part = self.inlines(summary);
                let children = if children.is_empty() {
                    Vec::new()
                } else {
                    self.advance("\n\n");
                    self.blocks(children, "\n\n")
                };
                if summary_part.is_empty() && children.is_empty() {
                    return None;
                }
                if children.is_empty() {
                    return Some(Block::paragraph(summary_part));
                }
                Some(Block::Details {
                    open: *open,
                    summary: summary.clone(),
                    children,
                })
            }
            other => {
                let len = other.plain_text().len();
                self.meets(len).then(|| other.clone())
            }
        }
    }
}

fn content_mut(inline: &mut Inline) -> Option<&mut Vec<Inline>> {
    match inline {
        Inline::Strong { content }
        | Inline::Emphasis { content }
        | Inline::Strikethrough { content }
        | Inline::Underline { content }
        | Inline::Highlight { content, .. }
        | Inline::TextStyle { content, .. }
        | Inline::Superscript { content }
        | Inline::Subscript { content }
        | Inline::Small { content }
        | Inline::Link { content, .. } => Some(content),
        _ => None,
    }
}

/// `color` when it is a CSS color, so a `style` attribute can carry it.
fn style_color(color: Option<&str>) -> Option<&str> {
    color.map(str::trim).filter(|c| c.parse::<Hsla>().is_ok())
}

fn floor(s: &str, mut i: usize) -> usize {
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn ceil(s: &str, mut i: usize) -> usize {
    while !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

/// The part of `doc` in bytes `from..to` of its plain text.
fn cut(doc: &Document, from: usize, to: usize) -> Document {
    let mut cut = Cut { pos: 0, from, to };
    let mut blocks = Vec::new();
    let notes = doc.footnotes.iter().flat_map(|f| f.children.iter());
    for block in doc.blocks.iter().chain(notes) {
        // Match `Document::plain_text` (`!out.is_empty()`): only separate once
        // prior blocks emitted text, so leading empty-text blocks do not shift
        // offsets.
        if cut.pos > 0 {
            cut.advance("\n\n");
        }
        blocks.extend(cut.block(block));
    }
    Document::new(blocks)
}

// --- Markdown ---------------------------------------------------------------

/// `doc` as Markdown.
pub(crate) fn to_markdown(doc: &Document) -> String {
    let mut out = String::new();
    md_blocks(&doc.blocks, "", &mut out);
    if !doc.footnotes.is_empty() {
        for note in &doc.footnotes {
            out.push_str("\n\n");
            let mut body = String::new();
            md_blocks(&note.children, "    ", &mut body);
            let _ = write!(out, "[^{}]: {}", note.label, body.trim_start());
        }
    }
    out
}

/// Writes `blocks`, each line after the first prefixed by `indent`.
fn md_blocks(blocks: &[Block], indent: &str, out: &mut String) {
    for (i, b) in blocks.iter().enumerate() {
        if i > 0 {
            out.push('\n');
            out.push_str(indent.trim_end());
            out.push('\n');
            out.push_str(indent);
        }
        md_block(b, indent, out);
    }
}

fn md_block(block: &Block, indent: &str, out: &mut String) {
    match block {
        Block::Paragraph { content, .. } => {
            let from = out.len();
            md_inlines(content, out);
            escape_block_start(out, from);
        }
        Block::Heading { level, content, .. } => {
            out.push_str(&"#".repeat((*level).clamp(1, 6) as usize));
            out.push(' ');
            md_inlines(content, out);
        }
        Block::Blockquote { children, alert } => {
            let inner = format!("{indent}> ");
            if let Some(alert) = alert {
                let name = match alert {
                    Alert::Note => "NOTE",
                    Alert::Tip => "TIP",
                    Alert::Important => "IMPORTANT",
                    Alert::Warning => "WARNING",
                    Alert::Caution => "CAUTION",
                };
                let _ = write!(out, "> [!{name}]\n{inner}");
            } else {
                out.push_str("> ");
            }
            md_blocks(children, &inner, out);
        }
        Block::List {
            ordered,
            start,
            loose,
            items,
        } => {
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push('\n');
                    if *loose {
                        out.push('\n');
                    }
                    out.push_str(indent);
                }
                let marker = if *ordered {
                    format!("{}. ", start + i as u32)
                } else {
                    "- ".to_owned()
                };
                out.push_str(&marker);
                match item.checked {
                    Some(true) => out.push_str("[x] "),
                    Some(false) => out.push_str("[ ] "),
                    None => {}
                }
                let inner = format!("{indent}{}", " ".repeat(marker.len()));
                md_blocks(&item.children, &inner, out);
            }
        }
        Block::CodeBlock(code) => {
            // A fence in a Markdown example must stay inside the copied block.
            let longest = code
                .code
                .split(|c| c != '`')
                .map(str::len)
                .max()
                .unwrap_or(0);
            let fence = "`".repeat(3.max(longest + 1));
            out.push_str(&fence);
            if let Some(lang) = &code.language {
                out.push_str(lang);
            }
            if let Some(meta) = &code.meta {
                out.push(' ');
                out.push_str(meta);
            }
            for line in code.code.trim_end_matches('\n').split('\n') {
                out.push('\n');
                out.push_str(indent);
                out.push_str(line);
            }
            out.push('\n');
            out.push_str(indent);
            out.push_str(&fence);
        }
        Block::Math { tex, .. } => {
            let _ = write!(out, "$$\n{indent}{tex}\n{indent}$$");
        }
        Block::Table(table) => {
            let columns = table.columns().max(1);
            let row = |cells: &[TableCell], out: &mut String| {
                out.push('|');
                for cell in cells {
                    out.push(' ');
                    let mut text = String::new();
                    md_inlines(&cell.content, &mut text);
                    // Plain text is already escaped. Inline code and link
                    // destinations can still contain a bare separator.
                    let mut escaped = false;
                    for c in text.chars() {
                        if c == '|' && !escaped {
                            out.push('\\');
                        }
                        out.push(if c == '\n' { ' ' } else { c });
                        escaped = c == '\\' && !escaped;
                    }
                    out.push_str(" |");
                    // Keep the following cells under their headings even
                    // though Markdown has no colspan.
                    for _ in 1..cell.span() {
                        out.push_str("  |");
                    }
                }
            };
            // Markdown has no table without a header: a table with none
            // takes its first row as one.
            let (head, body) = match table.head.is_empty() {
                true => table
                    .rows
                    .split_first()
                    .map_or((&[][..], &[][..]), |(h, b)| (h.as_slice(), b)),
                false => (table.head.as_slice(), table.rows.as_slice()),
            };
            row(head, out);
            // The reader leaves a row short that misses many cells: a header
            // must have as many as the line under it, or it is no table.
            for _ in head.iter().map(TableCell::span).sum::<usize>()..columns {
                out.push_str("  |");
            }
            out.push('\n');
            out.push_str(indent);
            out.push('|');
            for i in 0..columns {
                out.push_str(match table.align.get(i).copied().unwrap_or_default() {
                    ColumnAlign::None => " --- |",
                    ColumnAlign::Left => " :-- |",
                    ColumnAlign::Center => " :-: |",
                    ColumnAlign::Right => " --: |",
                });
            }
            for r in body {
                out.push('\n');
                out.push_str(indent);
                row(r, out);
            }
        }
        Block::Rule => out.push_str("---"),
        Block::Details {
            open,
            summary,
            children,
        } => {
            out.push_str(if *open { "<details open>" } else { "<details>" });
            out.push_str("<summary>");
            html_inlines(summary, out);
            let _ = write!(out, "</summary>\n{indent}\n{indent}");
            md_blocks(children, indent, out);
            let _ = write!(out, "\n{indent}\n{indent}</details>");
        }
        Block::Custom(node) => {
            if node.children.is_empty() {
                out.push_str(&escape_markdown(&block.plain_text()));
            } else {
                md_blocks(&node.children, indent, out);
            }
        }
    }
}

fn md_inlines(inlines: &[Inline], out: &mut String) {
    for inline in inlines {
        md_inline(inline, out);
    }
}

fn md_inline(inline: &Inline, out: &mut String) {
    let wrap = |mark: &str, content: &[Inline], out: &mut String| {
        out.push_str(mark);
        md_inlines(content, out);
        out.push_str(mark);
    };
    let tag = |name: &str, content: &[Inline], out: &mut String| {
        let _ = write!(out, "<{name}>");
        md_inlines(content, out);
        let _ = write!(out, "</{name}>");
    };
    match inline {
        Inline::Source { content, .. } | Inline::Mark { content, .. } => md_inlines(content, out),
        Inline::Text { text } => out.push_str(&escape_markdown(text)),
        Inline::Strong { content } => wrap("**", content, out),
        Inline::Emphasis { content } => wrap("*", content, out),
        Inline::Strikethrough { content } => wrap("~~", content, out),
        Inline::Underline { content } => tag("u", content, out),
        Inline::Highlight { content, .. } => tag("mark", content, out),
        Inline::SearchMatch { content, .. } => md_inlines(content, out),
        // Markdown has no colors: a colored run is written as the HTML
        // span that carries its color, its content Markdown.
        Inline::TextStyle { content, color } => match style_color(color.as_deref()) {
            Some(color) => {
                out.push_str("<span style=\"color: ");
                escape(color, out);
                out.push_str("\">");
                md_inlines(content, out);
                out.push_str("</span>");
            }
            None => md_inlines(content, out),
        },
        Inline::Superscript { content } => tag("sup", content, out),
        Inline::Subscript { content } => tag("sub", content, out),
        Inline::Small { content } => tag("small", content, out),
        Inline::CodeMarked { content } => {
            let mut code = String::new();
            super::document::inline_text(content, &mut code);
            md_inlines(&[Inline::Code { code }], out);
        }
        Inline::Code { code } => {
            // The delimiter is longer than any run of backticks inside, and
            // a space on each side keeps a backtick from touching it or a
            // space of the code from being stripped as the span's own.
            let longest = code
                .split(|c| c != '`')
                .map(str::len)
                .max()
                .unwrap_or_default();
            let ticks = "`".repeat(longest + 1);
            let edge = code.starts_with('`') || code.ends_with('`');
            let spaced =
                code.starts_with(' ') && code.ends_with(' ') && !code.trim_matches(' ').is_empty();
            let pad = if edge || spaced { " " } else { "" };
            let _ = write!(out, "{ticks}{pad}{code}{pad}{ticks}");
        }
        Inline::Keyboard { text } => {
            out.push_str("<kbd>");
            escape(text, out);
            out.push_str("</kbd>");
        }
        Inline::Link {
            url,
            title,
            content,
        } => {
            out.push('[');
            md_inlines(content, out);
            let _ = write!(out, "]({}", md_url(url));
            if let Some(title) = title {
                let _ = write!(out, " \"{}\"", title.replace('"', "\\\""));
            }
            out.push(')');
        }
        Inline::Image(image) => {
            let _ = write!(
                out,
                "![{}]({}",
                escape_markdown(&image.alt),
                md_url(&image.src)
            );
            if let Some(title) = &image.title {
                let _ = write!(out, " \"{}\"", title.replace('"', "\\\""));
            }
            out.push(')');
        }
        Inline::Math { tex } => {
            let _ = write!(out, "${tex}$");
        }
        Inline::Break => out.push_str("\\\n"),
        Inline::FootnoteReference { label, .. } => {
            let _ = write!(out, "[^{label}]");
        }
        Inline::Custom(node) => {
            if node.content.is_empty() {
                out.push_str(&escape_markdown(&inline.plain_text()));
            } else {
                md_inlines(&node.content, out);
            }
        }
    }
}

fn md_url(url: &str) -> String {
    if url.contains([' ', '(', ')']) {
        format!("<{url}>")
    } else {
        url.to_owned()
    }
}

/// `text` with Markdown's markup characters escaped.
/// Escapes what would make the paragraph written from `from` in `out` a
/// list item: a number and `.` or `)` (`2. place`), or `-` or `+`, then a
/// space or the end (#3284). Other marks are escaped where they are
/// written ([`escape_markdown`]).
fn escape_block_start(out: &mut String, from: usize) {
    let line = &out[from..];
    // Three dashes, even with spaces between them, would become a rule.
    if line.starts_with('-')
        && line.bytes().all(|b| matches!(b, b'-' | b' ' | b'\t'))
        && line.bytes().filter(|&b| b == b'-').count() >= 3
    {
        out.insert(from, '\\');
        return;
    }
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    let at = match line.as_bytes().get(digits) {
        Some(b'.' | b')') if (1..=9).contains(&digits) => digits,
        Some(b'-' | b'+') if digits == 0 => 0,
        _ => return,
    };
    if matches!(line.as_bytes().get(at + 1), None | Some(b' ' | b'\t')) {
        out.insert(from + at, '\\');
    }
}

fn escape_markdown(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(
            c,
            '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '#' | '~' | '|' | '$'
        ) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

// --- HTML -------------------------------------------------------------------

/// `doc` as HTML.
pub(crate) fn to_html(doc: &Document) -> String {
    let mut out = String::new();
    html_blocks(&doc.blocks, &mut out);
    if !doc.footnotes.is_empty() {
        out.push_str("<section class=\"footnotes\"><ol>");
        for note in &doc.footnotes {
            out.push_str("<li id=\"fn-");
            escape(&note.label, &mut out);
            out.push_str("\">");
            html_blocks(&note.children, &mut out);
            out.push_str("</li>");
        }
        out.push_str("</ol></section>");
    }
    out
}

fn html_blocks(blocks: &[Block], out: &mut String) {
    for (i, b) in blocks.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        html_block(b, out);
    }
}

fn html_block(block: &Block, out: &mut String) {
    match block {
        Block::Paragraph { content, .. } => {
            out.push_str("<p>");
            html_inlines(content, out);
            out.push_str("</p>");
        }
        Block::Heading { level, content, .. } => {
            let level = (*level).clamp(1, 6);
            let _ = write!(out, "<h{level}>");
            html_inlines(content, out);
            let _ = write!(out, "</h{level}>");
        }
        Block::Blockquote { children, .. } => {
            out.push_str("<blockquote>");
            html_blocks(children, out);
            out.push_str("</blockquote>");
        }
        Block::List {
            ordered,
            start,
            items,
            ..
        } => {
            if *ordered {
                if *start == 1 {
                    out.push_str("<ol>");
                } else {
                    let _ = write!(out, "<ol start=\"{start}\">");
                }
            } else {
                out.push_str("<ul>");
            }
            for item in items {
                out.push_str("<li>");
                match item.checked {
                    Some(true) => out.push_str("<input type=\"checkbox\" checked disabled> "),
                    Some(false) => out.push_str("<input type=\"checkbox\" disabled> "),
                    None => {}
                }
                // A tight item's paragraph is its text.
                match item.children.as_slice() {
                    [Block::Paragraph { content, .. }] => html_inlines(content, out),
                    children => html_blocks(children, out),
                }
                out.push_str("</li>");
            }
            out.push_str(if *ordered { "</ol>" } else { "</ul>" });
        }
        Block::CodeBlock(code) => {
            out.push_str("<pre><code");
            if let Some(lang) = &code.language {
                out.push_str(" class=\"language-");
                escape(lang, out);
                out.push('"');
            }
            out.push('>');
            escape(code.code.trim_end_matches('\n'), out);
            out.push_str("</code></pre>");
        }
        Block::Math { tex, .. } => {
            out.push_str("<div class=\"math\">$$");
            escape(tex, out);
            out.push_str("$$</div>");
        }
        Block::Table(table) => {
            let align = |i: usize| match table.align.get(i).copied().unwrap_or_default() {
                ColumnAlign::None => "",
                ColumnAlign::Left => " align=\"left\"",
                ColumnAlign::Center => " align=\"center\"",
                ColumnAlign::Right => " align=\"right\"",
            };
            let row = |cells: &[TableCell], tag: &str, out: &mut String| {
                out.push_str("<tr>");
                let mut col = 0;
                for cell in cells {
                    let _ = write!(out, "<{tag}{}", align(col));
                    if let Some(span) = cell.colspan.filter(|&n| n > 1) {
                        let _ = write!(out, " colspan=\"{span}\"");
                    }
                    out.push('>');
                    html_inlines(&cell.content, out);
                    let _ = write!(out, "</{tag}>");
                    col += cell.span();
                }
                out.push_str("</tr>");
            };
            out.push_str("<table>");
            if !table.head.is_empty() {
                out.push_str("<thead>");
                row(&table.head, "th", out);
                out.push_str("</thead>");
            }
            if !table.rows.is_empty() {
                out.push_str("<tbody>");
                for r in &table.rows {
                    row(r, "td", out);
                }
                out.push_str("</tbody>");
            }
            out.push_str("</table>");
        }
        Block::Rule => out.push_str("<hr>"),
        Block::Details {
            open,
            summary,
            children,
        } => {
            out.push_str(if *open { "<details open>" } else { "<details>" });
            out.push_str("<summary>");
            html_inlines(summary, out);
            out.push_str("</summary>");
            html_blocks(children, out);
            out.push_str("</details>");
        }
        Block::Custom(node) => {
            if !node.children.is_empty() {
                html_blocks(&node.children, out);
            } else {
                out.push_str("<p>");
                escape(&block.plain_text(), out);
                out.push_str("</p>");
            }
        }
    }
}

fn html_inlines(inlines: &[Inline], out: &mut String) {
    for inline in inlines {
        html_inline(inline, out);
    }
}

fn html_inline(inline: &Inline, out: &mut String) {
    let tag = |name: &str, content: &[Inline], out: &mut String| {
        let _ = write!(out, "<{name}>");
        html_inlines(content, out);
        let _ = write!(out, "</{name}>");
    };
    match inline {
        Inline::Source { content, .. } | Inline::Mark { content, .. } => html_inlines(content, out),
        Inline::Text { text } => escape(text, out),
        Inline::Strong { content } => tag("strong", content, out),
        Inline::Emphasis { content } => tag("em", content, out),
        Inline::Strikethrough { content } => tag("del", content, out),
        Inline::Underline { content } => tag("u", content, out),
        Inline::Highlight { content, .. } => tag("mark", content, out),
        Inline::SearchMatch { content, .. } => html_inlines(content, out),
        Inline::TextStyle { content, color } => match style_color(color.as_deref()) {
            Some(color) => {
                out.push_str("<span style=\"color: ");
                escape(color, out);
                out.push_str("\">");
                html_inlines(content, out);
                out.push_str("</span>");
            }
            None => html_inlines(content, out),
        },
        Inline::Superscript { content } => tag("sup", content, out),
        Inline::Subscript { content } => tag("sub", content, out),
        Inline::Small { content } => tag("small", content, out),
        Inline::CodeMarked { content } => {
            let mut code = String::new();
            super::document::inline_text(content, &mut code);
            out.push_str("<code>");
            escape(&code, out);
            out.push_str("</code>");
        }
        Inline::Code { code } => {
            out.push_str("<code>");
            escape(code, out);
            out.push_str("</code>");
        }
        Inline::Keyboard { text } => {
            out.push_str("<kbd>");
            escape(text, out);
            out.push_str("</kbd>");
        }
        Inline::Link {
            url,
            title,
            content,
        } => {
            out.push_str("<a href=\"");
            escape(url, out);
            out.push('"');
            if let Some(title) = title {
                out.push_str(" title=\"");
                escape(title, out);
                out.push('"');
            }
            out.push('>');
            html_inlines(content, out);
            out.push_str("</a>");
        }
        Inline::Image(image) => {
            out.push_str("<img src=\"");
            escape(&image.src, out);
            out.push_str("\" alt=\"");
            escape(&image.alt, out);
            out.push('"');
            if let Some(title) = &image.title {
                out.push_str(" title=\"");
                escape(title, out);
                out.push('"');
            }
            out.push('>');
        }
        Inline::Math { tex } => {
            out.push_str("<span class=\"math\">$");
            escape(tex, out);
            out.push_str("$</span>");
        }
        Inline::Break => out.push_str("<br>"),
        Inline::FootnoteReference { label, index } => {
            out.push_str("<sup><a href=\"#fn-");
            escape(label, out);
            let _ = write!(out, "\">{index}</a></sup>");
        }
        Inline::Custom(node) => {
            if node.content.is_empty() {
                escape(&inline.plain_text(), out);
            } else {
                html_inlines(&node.content, out);
            }
        }
    }
}

/// Writes `text` with HTML's special characters escaped.
fn escape(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text_view::Parser;

    fn doc(md: &str) -> Document {
        Parser::new().markdown(md)
    }

    fn sel(md: &str, text: &str, format: TextSelectionFormat) -> String {
        let reported = Reported {
            text: text.to_owned(),
            start: None,
        };
        selected(
            &doc(md),
            &Source::Markdown(md.to_owned()),
            &reported,
            format,
        )
    }

    #[test]
    fn plain_is_the_text() {
        assert_eq!(
            sel("Quote **this**", "this", TextSelectionFormat::Plain),
            "this"
        );
    }

    #[test]
    fn all_gives_the_source() {
        let md = "# Title\n\nQuote **this** part";
        assert_eq!(
            sel(md, "Title\nQuote this part", TextSelectionFormat::Markdown),
            md
        );
        assert_eq!(
            sel(md, "Title\nQuote this part", TextSelectionFormat::Html),
            "<h1>Title</h1>\n<p>Quote <strong>this</strong> part</p>"
        );
    }

    #[test]
    fn a_part_keeps_its_marks() {
        let md = "Quote **this** part";
        assert_eq!(
            sel(md, "ote this pa", TextSelectionFormat::Markdown),
            "ote **this** pa"
        );
        assert_eq!(sel(md, "is pa", TextSelectionFormat::Markdown), "**is** pa");
        assert_eq!(
            sel(md, "is pa", TextSelectionFormat::Html),
            "<p><strong>is</strong> pa</p>"
        );
    }

    #[test]
    fn a_part_keeps_its_colors() {
        let md = r#"Quote <span style="color: #e54545">this **red**</span> part"#;
        assert_eq!(
            sel(md, "is red pa", TextSelectionFormat::Markdown),
            r#"<span style="color: #e54545">is **red**</span> pa"#
        );
        assert_eq!(
            sel(md, "is red pa", TextSelectionFormat::Html),
            r#"<p><span style="color: #e54545">is <strong>red</strong></span> pa</p>"#
        );
    }

    #[test]
    fn a_color_that_is_no_css_color_is_not_written() {
        // The app's document may carry anything; a style carries colors only.
        let doc = Document::new(vec![Block::paragraph(vec![Inline::TextStyle {
            content: vec![Inline::text("x")],
            color: Some("red; background: url(a.png)".into()),
        }])]);
        let reported = Reported {
            text: "x".into(),
            start: None,
        };
        for format in [TextSelectionFormat::Markdown, TextSelectionFormat::Html] {
            let out = selected(&doc, &Source::None, &reported, format);
            assert!(!out.contains("style"), "{out}");
            assert!(out.contains('x'), "{out}");
        }
    }

    #[test]
    fn across_blocks() {
        let md = "# Head\n\n- one\n- two *x*\n- three\n\n```rust\nlet a = 1;\nlet b = 2;\n```";
        assert_eq!(
            sel(md, "two x\nthree\nlet a", TextSelectionFormat::Markdown),
            "- two *x*\n- three\n\n```rust\nlet a\n```"
        );
        assert_eq!(
            sel(md, "ad\none", TextSelectionFormat::Html),
            "<h1>ad</h1>\n<ul><li>one</li></ul>"
        );
    }

    #[test]
    fn ordered_list_keeps_its_numbers() {
        let md = "1. a\n2. b\n3. c";
        assert_eq!(sel(md, "b\nc", TextSelectionFormat::Markdown), "2. b\n3. c");
    }

    // Platforms report a list item's marker before its text, a tab between.
    #[test]
    fn list_markers_in_the_copy_are_left_out() {
        let md = "- one\n- two\n\n1. first\n2. second\n\n- [ ] task";
        assert_eq!(
            sel(md, "e\n•\ttw", TextSelectionFormat::Markdown),
            "- e\n- tw"
        );
        assert_eq!(
            sel(md, "•\tone\n•\ttwo", TextSelectionFormat::Markdown),
            "- one\n- two"
        );
        assert_eq!(
            sel(md, "rst\n2.\tsec", TextSelectionFormat::Markdown),
            "1. rst\n2. sec"
        );
        assert_eq!(
            sel(md, "two\n1.\tfirst", TextSelectionFormat::Html),
            "<ul><li>two</li></ul>\n<ol><li>first</li></ol>"
        );
        // A copy's marker before the text, a space between (#3284).
        assert_eq!(
            sel(md, "• one\n• two", TextSelectionFormat::Markdown),
            "- one\n- two"
        );
        assert_eq!(
            sel(md, "rst\n2. sec", TextSelectionFormat::Markdown),
            "1. rst\n2. sec"
        );
        // A cell of a table row is no marker.
        assert_eq!(without_list_markers("1\t2"), "1\t2");
        assert_eq!(without_list_markers("1.5\tx"), "1.5\tx");
    }

    #[test]
    fn copied_hyphens_remain_a_paragraph() {
        for text in ["---", "------", "-- --", "--hello"] {
            let source = Parser::new().html(&format!("<p>{text}</p>"));
            let md = to_markdown(&source);
            assert_eq!(doc(&md).plain_text(), text);
        }
        assert_eq!(to_markdown(&doc("---")), "---");
    }

    // A paragraph that starts as a list item would: its number is its
    // text, not a marker (#3284).
    #[test]
    fn a_paragraph_starting_with_a_number_keeps_it() {
        let md = "2\\. place\n\nNext • point";
        assert_eq!(
            sel(
                md,
                "2. place\n\nNext • point",
                TextSelectionFormat::Markdown
            ),
            md
        );
        assert_eq!(sel(md, "2. pla", TextSelectionFormat::Markdown), "2\\. pla");
        assert_eq!(
            sel(md, "2. place\n\nNe", TextSelectionFormat::Html),
            "<p>2. place</p>\n<p>Ne</p>"
        );
        assert_eq!(sel(md, "• point", TextSelectionFormat::Markdown), "• point");
        assert_eq!(
            sel("\\- dash\n\nx", "- da", TextSelectionFormat::Markdown),
            "\\- da"
        );
        // A number that starts no list item stays as it is.
        assert_eq!(
            sel("2.5 kg\n\nx", "2.5 k", TextSelectionFormat::Markdown),
            "2.5 k"
        );
    }

    #[test]
    fn overlapping_matches_use_utf16_distance_and_keep_the_earlier_tie() {
        let plain = "😀  a a a a";
        let hay = shown(plain);
        // The overlapping matches start at UTF-16 positions 4, 6 and 8.
        for (start, expected) in [
            (None, (6, 9)),
            (Some(5), (6, 9)),
            (Some(6), (8, 11)),
            (Some(7), (8, 11)),
            (Some(u32::MAX), (10, 13)),
        ] {
            assert_eq!(locate(plain, &hay, "a a", start), Some(expected));
        }
        let plain = "abababac";
        assert_eq!(locate(plain, &shown(plain), "ababac", None), Some((2, 8)));
    }

    #[test]
    #[ignore]
    fn bench_locate_repeated_text() {
        let plain = "item ".repeat(20_000);
        let hay = shown(&plain);
        let text = "item ".repeat(8);
        let start = std::time::Instant::now();
        let found = locate(&plain, &hay, &text, Some(90_000));
        eprintln!("locate repeated: {:?}", start.elapsed());
        assert_eq!(found, Some((90_000, 90_039)));
    }

    #[test]
    fn repeated_text_by_start() {
        let md = "same\n\nsame";
        let reported = Reported {
            text: "same".into(),
            start: Some(5),
        };
        let d = doc(md);
        let source = Source::Markdown(md.into());
        let out = selected(&d, &source, &reported, TextSelectionFormat::Html);
        assert_eq!(out, "<p>same</p>");
        let plain = d.plain_text();
        assert_eq!(
            locate(&plain, &shown(&plain), "same", Some(5)),
            Some((6, 10))
        );
        assert_eq!(
            locate(&plain, &shown(&plain), "same", Some(0)),
            Some((0, 4))
        );
    }

    // #2121: a copy leaves formulas out, so the reported text lacks them.
    #[test]
    fn a_part_keeps_the_formulas_inside_it() {
        let md = "First two\n\nAlpha $x^2$ omega\n\nLast two";
        assert_eq!(
            sel(md, "Alpha  omega\nLast two", TextSelectionFormat::Markdown),
            "Alpha $x^2$ omega\n\nLast two"
        );
        let md = "First four\n\nAlpha **bold** $x^2$ omega\n\nLast four";
        assert_eq!(
            sel(
                md,
                "Alpha bold  omega\nLast four",
                TextSelectionFormat::Markdown
            ),
            "Alpha **bold** $x^2$ omega\n\nLast four"
        );
        let md = "First three\n\n$$\nx^2\n$$\n\nLast three";
        assert_eq!(
            sel(md, "First three\nLast three", TextSelectionFormat::Markdown),
            md
        );
        // From the end of the first line: the block's line break leads.
        assert_eq!(
            sel(md, "\nLast three", TextSelectionFormat::Markdown),
            "$$\nx^2\n$$\n\nLast three"
        );
        assert_eq!(
            sel(md, "First three\n", TextSelectionFormat::Markdown),
            "First three\n\n$$\nx^2\n$$"
        );
        // Within a line, an atom at the edge stays out.
        let md = "Alpha $x^2$ omega";
        assert_eq!(sel(md, " omega", TextSelectionFormat::Markdown), "omega");
    }

    #[test]
    fn a_reported_formula_still_matches() {
        // A typeset formula copies as its source (`copyText`).
        let md = "Alpha $x^2$ omega";
        assert_eq!(
            sel(md, "pha $x^2$ om", TextSelectionFormat::Markdown),
            "pha $x^2$ om"
        );
        // One shown as its TeX (not typeset) reads as that.
        assert_eq!(
            sel(md, "pha x^2 om", TextSelectionFormat::Markdown),
            "pha $x^2$ om"
        );
    }

    #[test]
    fn a_formula_copied_as_its_source_keeps_the_markup_around_it() {
        let md = "First two\n\nAlpha **bold** $x^2$ omega\n\nLast two";
        assert_eq!(
            sel(
                md,
                "Alpha bold $x^2$ omega\nLast two",
                TextSelectionFormat::Markdown
            ),
            "Alpha **bold** $x^2$ omega\n\nLast two"
        );
        // All of it selected: the source as written.
        let md = "Alpha **bold** $x^2$ omega";
        assert_eq!(
            sel(md, "Alpha bold $x^2$ omega", TextSelectionFormat::Markdown),
            md
        );
        assert!(
            sel(md, "Alpha bold $x^2$ omega", TextSelectionFormat::Html)
                .contains("<strong>bold</strong>"),
        );
    }

    #[test]
    fn copied_pipes_stay_in_the_cell() {
        let html = "<table><tr><th>A</th><th>B</th></tr><tr><td>a|b</td><td><code>c|d</code></td></tr></table>";
        let md = to_markdown(&Parser::new().html(html));
        assert_eq!(md, "| A | B |\n| --- | --- |\n| a\\|b | `c\\|d` |");
        assert_eq!(doc(&md).plain_text(), "A\tB\na|b\tc|d");
    }

    #[test]
    fn table_rows_keep_the_header() {
        let md = "| a | b |\n| --- | --- |\n| 1 | 2 |\n| 3 | 4 |";
        assert_eq!(
            sel(md, "3\t4", TextSelectionFormat::Markdown),
            "| a | b |\n| --- | --- |\n| 3 | 4 |"
        );
    }

    #[test]
    fn copied_spanning_cells_keep_their_columns() {
        let html = "<table><tr><th colspan=2>Group</th><th>C</th></tr>\
                    <tr><td>A</td><td>B</td><td>3</td></tr>\
                    <tr><td colspan=2>Total</td><td>4</td></tr></table>";
        let md = to_markdown(&Parser::new().html(html));
        assert_eq!(
            md,
            "| Group |  | C |\n| --- | --- | --- |\n| A | B | 3 |\n| Total |  | 4 |"
        );
        assert!(matches!(&doc(&md).blocks[..], [Block::Table(_)]));
    }

    /// A table without a header copies without one: no empty header row
    /// in its HTML, its first row as Markdown's (which needs one), and
    /// its plain text has no blank line first.
    #[test]
    fn headless_table_copies() {
        let html = "<table><tr><td>a</td><td>b</td></tr><tr><td>1</td><td>2</td></tr></table>";
        let doc = Parser::new().html(html);
        assert_eq!(doc.plain_text(), "a\tb\n1\t2");
        assert_eq!(
            to_html(&doc),
            "<table><tbody><tr><td>a</td><td>b</td></tr><tr><td>1</td><td>2</td></tr></tbody></table>"
        );
        assert_eq!(to_markdown(&doc), "| a | b |\n| --- | --- |\n| 1 | 2 |");
        let reported = Reported {
            text: "1\t2".to_owned(),
            start: None,
        };
        assert_eq!(
            selected(
                &doc,
                &Source::Html(html.to_owned()),
                &reported,
                TextSelectionFormat::Markdown
            ),
            "| 1 | 2 |\n| --- | --- |"
        );
    }

    /// The reader leaves a row short that misses many cells. Copied as the
    /// header it is filled up: Markdown reads no table whose header has fewer
    /// cells than the line under it.
    #[test]
    fn a_short_first_row_copies_as_a_full_header() {
        let wide = "<td>b</td>".repeat(70);
        for cell in ["td", "th"] {
            let first = format!("<{cell}>a</{cell}>");
            let html = format!("<table><tr>{first}</tr><tr>{wide}</tr></table>");
            let md = to_markdown(&Parser::new().html(&html));
            let copied = doc(&md);
            let [Block::Table(table)] = &copied.blocks[..] else {
                panic!("{cell}: {md}");
            };
            assert_eq!(table.head.len(), 70, "{cell}");
            assert_eq!(table.rows.len(), 1, "{cell}");
            assert_eq!(table.rows[0].len(), 70, "{cell}");
        }
    }

    #[test]
    fn copied_code_keeps_a_fence_inside_the_block() {
        for run in ["```", "````", "```````"] {
            let html = format!("<pre>before\n{run}\nafter</pre>");
            let source = Parser::new().html(&html);
            let md = to_markdown(&source);
            assert_eq!(doc(&md).plain_text(), source.plain_text(), "{md}");
            assert_eq!(doc(&md).blocks.len(), 1);
        }
    }

    /// Copied as Markdown, an inline code span reads back as the same
    /// code, whatever backticks or edge spaces it holds.
    #[test]
    fn inline_code_round_trips_through_markdown() {
        for code in ["a``b", "a```b", "``", "`a`", " a ", "`", "a`b"] {
            let source = Parser::new().html(&format!("<p><code>{code}</code></p>"));
            assert_eq!(source.plain_text(), code);
            let md = to_markdown(&source);
            let read = Parser::new().markdown(&md);
            assert_eq!(read.plain_text(), code, "copied as {md:?}");
        }
    }

    #[test]
    fn unknown_text_falls_back() {
        assert_eq!(
            sel("abc", "<x>", TextSelectionFormat::Html),
            "<p>&lt;x&gt;</p>"
        );
    }

    #[test]
    fn preserved_line_breaks_copy_across_formats() {
        let doc = Parser::new()
            .options(crate::text_view::MarkdownOptions {
                preserve_line_breaks: true,
                ..Default::default()
            })
            .markdown("one\ntwo");
        assert_eq!(doc.plain_text(), "one\ntwo");
        assert_eq!(to_html(&doc), "<p>one<br>two</p>");
        assert_eq!(to_markdown(&doc), "one\\\ntwo");
    }

    #[test]
    fn leading_empty_text_blocks_do_not_shift_selection_offsets() {
        for md in [
            "---\n\nHello **world**",
            "![](banner.png)\n\nHello **world**",
            "---\n\n---\n\nHello **world**",
            "---\n\n![](banner.png)\n\nHello **world**",
        ] {
            assert_eq!(
                sel(md, "He", TextSelectionFormat::Markdown),
                "He",
                "markdown: {md:?}"
            );
            assert_eq!(
                sel(md, "He", TextSelectionFormat::Html),
                "<p>He</p>",
                "html: {md:?}"
            );
            assert_eq!(
                sel(md, "world", TextSelectionFormat::Markdown),
                "**world**",
                "markdown: {md:?}"
            );
            assert_eq!(
                sel(md, "world", TextSelectionFormat::Html),
                "<p><strong>world</strong></p>",
                "html: {md:?}"
            );
        }
    }

    #[test]
    fn empty_text_blocks_between_paragraphs_keep_selection_offsets() {
        for md in [
            "Hello\n\n---\n\n**world**",
            "---\n\nHello\n\n---\n\n**world**\n\n---",
        ] {
            assert_eq!(
                sel(md, "He", TextSelectionFormat::Markdown),
                "He",
                "markdown: {md:?}"
            );
            assert_eq!(
                sel(md, "He", TextSelectionFormat::Html),
                "<p>He</p>",
                "html: {md:?}"
            );
            assert_eq!(
                sel(md, "world", TextSelectionFormat::Markdown),
                "**world**",
                "markdown: {md:?}"
            );
            assert_eq!(
                sel(md, "world", TextSelectionFormat::Html),
                "<p><strong>world</strong></p>",
                "html: {md:?}"
            );
            assert_eq!(
                sel(md, "llo\nwor", TextSelectionFormat::Markdown),
                "llo\n\n---\n\n**wor**",
                "markdown: {md:?}"
            );
            assert_eq!(
                sel(md, "llo\nwor", TextSelectionFormat::Html),
                "<p>llo</p>\n<hr>\n<p><strong>wor</strong></p>",
                "html: {md:?}"
            );
        }

        let with_image = "Hello\n\n![](banner.png)\n\n**world**";
        assert_eq!(sel(with_image, "He", TextSelectionFormat::Markdown), "He");
        assert_eq!(
            sel(with_image, "He", TextSelectionFormat::Html),
            "<p>He</p>"
        );
        assert_eq!(
            sel(with_image, "world", TextSelectionFormat::Markdown),
            "**world**"
        );
        assert_eq!(
            sel(with_image, "world", TextSelectionFormat::Html),
            "<p><strong>world</strong></p>"
        );
        assert_eq!(
            sel(with_image, "llo\nwor", TextSelectionFormat::Markdown),
            "llo\n\n![](banner.png)\n\n**wor**"
        );
        assert_eq!(
            sel(with_image, "llo\nwor", TextSelectionFormat::Html),
            "<p>llo</p>\n<p><img src=\"banner.png\" alt=\"\"></p>\n<p><strong>wor</strong></p>"
        );
    }

    #[test]
    fn sourced_closing_math_delimiter_stays_on_utf8_boundary() {
        let locate_doc = |d: &Document, needle: &str, start: Option<u32>| {
            let plain = d.plain_text();
            let (_, atoms) = atom_spans(d, &plain);
            let hay = hay_for(&plain, &atoms, Some(1), Some(2), false);
            locate(&plain, &hay, needle, start)
        };

        // Inline formulas ending with 2-, 3-, and 4-byte UTF-8 characters
        // followed immediately by multi-byte text.
        for (tex, suffix) in [
            ("α", "α$"),
            ("π", "π$"),
            ("∑", "∑$"),
            ("∞", "∞$"),
            ("中文", "文$"),
            ("x + π", "π$"),
            ("𝑥", "𝑥$"),
        ] {
            let md = format!("前${tex}$后");
            let d = doc(&md);
            let plain = d.plain_text();

            let start_of_tex = "前".len();
            let end_of_tex = start_of_tex + tex.len();
            let full = format!("${tex}$");
            let with_after = format!("${tex}$后");
            let suffix_len = suffix.trim_end_matches('$').len();
            let near_close = plain[..end_of_tex].encode_utf16().count() as u32;

            assert_eq!(
                locate_doc(&d, &full, None),
                Some((start_of_tex, end_of_tex)),
                "full formula: {tex:?}"
            );
            assert_eq!(
                locate_doc(&d, suffix, None),
                Some((end_of_tex - suffix_len, end_of_tex)),
                "formula suffix: {tex:?}"
            );
            assert_eq!(
                locate_doc(&d, &with_after, None),
                Some((start_of_tex, plain.len())),
                "formula with trailing CJK: {tex:?}"
            );
            assert_eq!(
                locate_doc(&d, "$后", None),
                Some((end_of_tex, plain.len())),
                "closing delimiter into trailing CJK: {tex:?}"
            );
            assert_eq!(
                locate_doc(&d, "前$", None),
                Some((0, start_of_tex)),
                "leading CJK into opening delimiter: {tex:?}"
            );
            assert_eq!(
                locate_doc(&d, "$", Some(near_close)),
                None,
                "closing delimiter alone: {tex:?}"
            );

            assert_eq!(sel(&md, &full, TextSelectionFormat::Markdown), full);
            assert_eq!(sel(&md, suffix, TextSelectionFormat::Markdown), full);
            assert_eq!(
                sel(&md, &with_after, TextSelectionFormat::Markdown),
                with_after
            );
            assert_eq!(
                sel(&md, &with_after, TextSelectionFormat::Html),
                format!("<p><span class=\"math\">${tex}$</span>后</p>")
            );
            assert_eq!(sel(&md, "$后", TextSelectionFormat::Markdown), "后");
            assert_eq!(sel(&md, "前$", TextSelectionFormat::Markdown), "前");
            assert_eq!(
                selected(
                    &d,
                    &Source::Markdown(md),
                    &Reported {
                        text: "$".into(),
                        start: Some(near_close),
                    },
                    TextSelectionFormat::Markdown,
                ),
                "\\$"
            );
        }

        // Disambiguating `"$中"` when the formula also starts with `'中'`.
        let repeated = "前$中文$中";
        let d = doc(repeated);
        let plain = d.plain_text();
        let near_close = plain[.."前中文".len()].encode_utf16().count() as u32;
        assert_eq!(
            locate_doc(&d, "$中", Some(near_close)),
            Some(("前中文".len(), plain.len()))
        );
        assert_eq!(
            selected(
                &d,
                &Source::Markdown(repeated.to_owned()),
                &Reported {
                    text: "$中".into(),
                    start: Some(near_close),
                },
                TextSelectionFormat::Markdown,
            ),
            "中"
        );

        // Formula at the very end of `plain` (end == plain.len()).
        for md in ["$α$", "值=$∑$", "前$$π$$"] {
            let d = doc(md);
            let plain = d.plain_text();
            let near_end = plain.encode_utf16().count() as u32;
            assert_eq!(locate_doc(&d, "$", Some(near_end)), None, "{md:?}");
            assert_eq!(
                selected(
                    &d,
                    &Source::Markdown(md.to_owned()),
                    &Reported {
                        text: "$".into(),
                        start: Some(near_end),
                    },
                    TextSelectionFormat::Markdown,
                ),
                "\\$",
                "{md:?}"
            );
        }
        assert_eq!(sel("$α$", "$α$", TextSelectionFormat::Markdown), "$α$");
        assert_eq!(sel("$α$", "α$", TextSelectionFormat::Markdown), "$α$");
        assert_eq!(
            sel("$α$", "$α$", TextSelectionFormat::Html),
            "<p><span class=\"math\">$α$</span></p>"
        );
        assert_eq!(sel("值=$∑$", "$∑$", TextSelectionFormat::Markdown), "$∑$");
        assert_eq!(sel("值=$∑$", "∑$", TextSelectionFormat::Markdown), "$∑$");
        assert_eq!(sel("前$$π$$", "$π$", TextSelectionFormat::Markdown), "$π$");

        // Adjacent inline formulas ending in multi-byte characters.
        let adjacent = Document::new(vec![Block::paragraph(vec![
            Inline::text("a "),
            Inline::Math { tex: "α".into() },
            Inline::Math { tex: "π".into() },
            Inline::text(" b"),
        ])]);
        assert_eq!(locate_doc(&adjacent, "$α$", None), Some((2, 4)));
        assert_eq!(locate_doc(&adjacent, "$π$", None), Some((4, 6)));
        assert_eq!(locate_doc(&adjacent, "$$", None), None);
        assert_eq!(
            selected(
                &adjacent,
                &Source::None,
                &Reported {
                    text: "$α$".into(),
                    start: None,
                },
                TextSelectionFormat::Markdown,
            ),
            "$α$"
        );
        assert_eq!(
            selected(
                &adjacent,
                &Source::None,
                &Reported {
                    text: "$π$".into(),
                    start: None,
                },
                TextSelectionFormat::Markdown,
            ),
            "$π$"
        );
        assert_eq!(
            selected(
                &adjacent,
                &Source::None,
                &Reported {
                    text: "$$".into(),
                    start: None,
                },
                TextSelectionFormat::Markdown,
            ),
            "\\$\\$"
        );

        // Display/block formula containing multi-byte UTF-8 characters.
        let block_md = "前\n\n$$\nα + ∑\n$$\n\n中";
        assert_eq!(
            sel(block_md, "前\n中", TextSelectionFormat::Markdown),
            block_md
        );
        assert_eq!(
            sel(block_md, "\n中", TextSelectionFormat::Markdown),
            "$$\nα + ∑\n$$\n\n中"
        );
        assert_eq!(
            sel(block_md, "前\n", TextSelectionFormat::Markdown),
            "前\n\n$$\nα + ∑\n$$"
        );
        assert_eq!(
            sel(block_md, "α + ∑", TextSelectionFormat::Markdown),
            "$$\nα + ∑\n$$"
        );
    }

    #[test]
    fn formula_block_and_mixed_math_copy_as_markdown_and_html() {
        // Formula block selected alone.
        let single_md = "$$\nx^2\n$$";
        assert_eq!(
            sel(single_md, "$$\nx^2\n$$", TextSelectionFormat::Markdown),
            "$$\nx^2\n$$"
        );
        assert_eq!(
            sel(single_md, "$$\nx^2\n$$", TextSelectionFormat::Html),
            "<div class=\"math\">$$x^2$$</div>"
        );

        // Both inline formula and formula block in one selection.
        let mixed = "Given $a^2 + b^2 = c^2$, we have:\n\n$$\n\\int_0^\\infty e^{-x^2}\\,dx = \\frac{\\sqrt{\\pi}}{2}\n$$\n\nHence the Gaussian integral converges.";
        let copied_both = "Given $a^2 + b^2 = c^2$, we have:\n\n$$\n\\int_0^\\infty e^{-x^2}\\,dx = \\frac{\\sqrt{\\pi}}{2}\n$$\n\nHence the Gaussian integral converges.";
        assert_eq!(
            sel(mixed, copied_both, TextSelectionFormat::Markdown),
            mixed
        );
        let mixed_html = sel(mixed, copied_both, TextSelectionFormat::Html);
        assert!(
            mixed_html.contains("<span class=\"math\">$a^2 + b^2 = c^2$</span>")
                && mixed_html.contains(
                    "<div class=\"math\">$$\\int_0^\\infty e^{-x^2}\\,dx = \\frac{\\sqrt{\\pi}}{2}$$</div>"
                ),
            "unexpected mixed html: {mixed_html}"
        );

        // Partial selection spanning an inline formula and a formula block.
        let partial_copy =
            "have:\n\n$$\n\\int_0^\\infty e^{-x^2}\\,dx = \\frac{\\sqrt{\\pi}}{2}\n$$\n\nHence";
        assert_eq!(
            sel(mixed, partial_copy, TextSelectionFormat::Markdown),
            "have:\n\n$$\n\\int_0^\\infty e^{-x^2}\\,dx = \\frac{\\sqrt{\\pi}}{2}\n$$\n\nHence"
        );
        let partial_mixed = "$a^2 + b^2 = c^2$, we have:\n\n$$\n\\int_0^\\infty e^{-x^2}\\,dx = \\frac{\\sqrt{\\pi}}{2}\n$$\n\nHence";
        assert_eq!(
            sel(mixed, partial_mixed, TextSelectionFormat::Markdown),
            partial_mixed
        );
        assert_eq!(
            sel(mixed, partial_mixed, TextSelectionFormat::Html),
            "<p><span class=\"math\">$a^2 + b^2 = c^2$</span>, we have:</p>\n<div class=\"math\">$$\\int_0^\\infty e^{-x^2}\\,dx = \\frac{\\sqrt{\\pi}}{2}$$</div>\n<p>Hence</p>"
        );

        // Inline formula copied with `$…$` while a custom-rendered formula block is omitted.
        let omitted_block =
            "Given $a^2 + b^2 = c^2$, we have:\n\nHence the Gaussian integral converges.";
        assert_eq!(
            sel(mixed, omitted_block, TextSelectionFormat::Markdown),
            mixed
        );
        assert!(
            sel(mixed, omitted_block, TextSelectionFormat::Html)
                .contains("<div class=\"math\">$$\\int_0^\\infty"),
        );

        // Un-typesettable formula block (no `$$`) next to a typeset inline formula (`$…$`).
        let un_typeset_block = "Start $a^2$ mid\n\n$$\n\\unknowncmd\n$$\n\nEnd";
        assert_eq!(
            sel(
                un_typeset_block,
                "Start $a^2$ mid\n\n\\unknowncmd\n\nEnd",
                TextSelectionFormat::Markdown
            ),
            un_typeset_block
        );
        assert_eq!(
            sel(
                un_typeset_block,
                "Start $a^2$ mid\n\n\\unknowncmd\n\nEnd",
                TextSelectionFormat::Html
            ),
            "<p>Start <span class=\"math\">$a^2$</span> mid</p>\n<div class=\"math\">$$\\unknowncmd$$</div>\n<p>End</p>"
        );

        // Un-typesettable inline formula (no `$`) next to a typeset formula block (`$$\n…\n$$`).
        let un_typeset_inline = "Start $\\unknowncmd$ mid\n\n$$\nx^2\n$$\n\nEnd";
        assert_eq!(
            sel(
                un_typeset_inline,
                "Start \\unknowncmd mid\n\n$$\nx^2\n$$\n\nEnd",
                TextSelectionFormat::Markdown
            ),
            un_typeset_inline
        );
        assert_eq!(
            sel(
                un_typeset_inline,
                "Start \\unknowncmd mid\n\n$$\nx^2\n$$\n\nEnd",
                TextSelectionFormat::Html
            ),
            "<p>Start <span class=\"math\">$\\unknowncmd$</span> mid</p>\n<div class=\"math\">$$x^2$$</div>\n<p>End</p>"
        );

        // Typeset formula alongside an omitted image with non-empty alt text.
        let with_image = "Look $x^2$\n\n![diagram](a.png)\n\nDone";
        assert_eq!(
            sel(
                with_image,
                "Look $x^2$\n\nDone",
                TextSelectionFormat::Markdown
            ),
            with_image
        );
        assert_eq!(
            sel(with_image, "Look $x^2$\n\nDone", TextSelectionFormat::Html),
            "<p>Look <span class=\"math\">$x^2$</span></p>\n<p><img src=\"a.png\" alt=\"diagram\"></p>\n<p>Done</p>"
        );

        // Repeated formula blocks disambiguated by `reported.start`.
        let repeated = "One\n\n$$\nx^2\n$$\n\nTwo\n\n$$\nx^2\n$$\n\nThree";
        let d = doc(repeated);
        let second_start = repeated.rfind("$$\nx^2\n$$").unwrap();
        let plain_before = d.plain_text();
        let near_second = plain_before[..plain_before.rfind("x^2").unwrap()]
            .encode_utf16()
            .count() as u32;
        assert_eq!(
            selected(
                &d,
                &Source::Markdown(repeated.into()),
                &Reported {
                    text: "$$\nx^2\n$$".into(),
                    start: Some(near_second),
                },
                TextSelectionFormat::Markdown,
            ),
            "$$\nx^2\n$$"
        );
        let (_, atoms) = atom_spans(&d, &plain_before);
        let hay = hay_for(&plain_before, &atoms, Some(1), Some(2), false);
        let found_second = locate(&plain_before, &hay, "$$\nx^2\n$$", Some(near_second)).unwrap();
        assert!(second_start > 0);
        assert_eq!(
            found_second,
            (
                plain_before.rfind("x^2").unwrap(),
                plain_before.rfind("x^2").unwrap() + 3
            )
        );
    }

    #[test]
    fn repeated_word_after_image_alt_is_kept() {
        // Paragraph with image alt repeating the word that follows it.
        let md = "Links: ![Rust](r.png) Rust, ![GitHub](g.png) GitHub";
        let copied = "Links:  Rust,  GitHub";
        assert_eq!(sel(md, copied, TextSelectionFormat::Markdown), md);
        assert_eq!(
            sel(md, copied, TextSelectionFormat::Html),
            "<p>Links: <img src=\"r.png\" alt=\"Rust\"> Rust, <img src=\"g.png\" alt=\"GitHub\"> GitHub</p>"
        );

        // Same case inside a table cell.
        let table = "| Col |\n| --- |\n| Links: ![Rust](r.png) Rust, ![GitHub](g.png) GitHub |";
        assert_eq!(
            sel(
                table,
                "Col\nLinks:  Rust,  GitHub",
                TextSelectionFormat::Markdown
            ),
            table
        );
        assert!(
            sel(table, "Links:  Rust,  GitHub", TextSelectionFormat::Html)
                .contains("<img src=\"g.png\" alt=\"GitHub\"> GitHub"),
        );

        // Same case when the document also contains a formula.
        let with_formula = "Intro $x^2$\n\nLinks: ![Rust](r.png) Rust, ![GitHub](g.png) GitHub";
        let copied_with_formula = "Intro $x^2$\nLinks:  Rust,  GitHub";
        assert_eq!(
            sel(
                with_formula,
                copied_with_formula,
                TextSelectionFormat::Markdown
            ),
            with_formula
        );
        assert!(
            sel(with_formula, copied_with_formula, TextSelectionFormat::Html)
                .contains("<img src=\"g.png\" alt=\"GitHub\"> GitHub"),
        );
    }

    #[test]
    fn single_dollar_inline_query_never_matches_display_block() {
        let md = "$$\nx\n$$\n\n$$\ny\n$$\n\nInline $x$ end";
        let d = doc(md);
        let plain = d.plain_text();
        let (_, atoms) = atom_spans(&d, &plain);
        let hay = hay_for(&plain, &atoms, Some(1), Some(2), false);
        let inline_pos = plain.rfind('x').unwrap();
        // Even with reported.start pointing at the start (closer to `$$x$$`),
        // `$x$` must not match the display block.
        assert_eq!(
            locate(&plain, &hay, "$x$", Some(0)),
            Some((inline_pos, inline_pos + 1))
        );
        assert_eq!(
            selected(
                &d,
                &Source::Markdown(md.into()),
                &Reported {
                    text: "$x$".into(),
                    start: Some(0),
                },
                TextSelectionFormat::Markdown,
            ),
            "$x$"
        );
        assert_eq!(
            selected(
                &d,
                &Source::Markdown(md.into()),
                &Reported {
                    text: "$x$".into(),
                    start: Some(0),
                },
                TextSelectionFormat::Html,
            ),
            "<p><span class=\"math\">$x$</span></p>"
        );
        // Same check when the inline formula appears before the blocks.
        let before = "Inline $x$ start\n\n$$\nx\n$$\n\n$$\ny\n$$";
        let d_before = doc(before);
        let plain_before = d_before.plain_text();
        let near_block = plain_before.rfind('x').unwrap() as u32;
        assert_eq!(
            selected(
                &d_before,
                &Source::Markdown(before.into()),
                &Reported {
                    text: "$x$".into(),
                    start: Some(near_block),
                },
                TextSelectionFormat::Html,
            ),
            "<p><span class=\"math\">$x$</span></p>"
        );
        // Explicit `$$x$$` still matches the block.
        assert_eq!(
            selected(
                &d,
                &Source::Markdown(md.into()),
                &Reported {
                    text: "$$\nx\n$$".into(),
                    start: Some(0),
                },
                TextSelectionFormat::Html,
            ),
            "<div class=\"math\">$$x$$</div>"
        );
    }

    #[test]
    #[ignore]
    fn bench_selected_repetitive_with_atoms() {
        let make_table = |rows: usize| {
            let mut md = String::from(
                "Intro $x^2$\n\n| c0 | c1 | c2 | c3 | c4 | c5 | c6 | c7 |\n| --- | --- | --- | --- | --- | --- | --- | --- |\n",
            );
            for _ in 0..rows {
                md.push_str("| 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |\n");
            }
            md
        };
        for rows in [1_000, 4_000] {
            let md = make_table(rows);
            let d = doc(&md);
            let near_end = d.plain_text().encode_utf16().count().saturating_sub(200) as u32;
            let copied = "0\t0\t0\t0\t0\t0\t0\t0\n".repeat(4);
            let start = std::time::Instant::now();
            let out = selected(
                &d,
                &Source::Markdown(md),
                &Reported {
                    text: copied,
                    start: Some(near_end),
                },
                TextSelectionFormat::Markdown,
            );
            let elapsed = start.elapsed();
            assert!(out.contains("| 0 |"));
            eprintln!("bench 1 formula + {rows}x8 zeros table: {elapsed:?}");
        }

        let code = "=".repeat(40_000);
        let md = format!("![logo](l.png)\n\n```\n{code}\n```");
        let d = doc(&md);
        let near_end = d.plain_text().encode_utf16().count().saturating_sub(600) as u32;
        let copied = "=".repeat(500);
        let start = std::time::Instant::now();
        let out = selected(
            &d,
            &Source::Markdown(md),
            &Reported {
                text: copied.clone(),
                start: Some(near_end),
            },
            TextSelectionFormat::Markdown,
        );
        let elapsed = start.elapsed();
        assert!(out.contains(&copied));
        eprintln!("bench 1 image + 40,000 '=' code block: {elapsed:?}");
    }

    #[test]
    #[ignore]
    fn bench_selected_4000_formulas() {
        let mut md = String::with_capacity(64_000);
        for i in 0..4_000 {
            let _ = write!(md, "$x_{{{i}}} + 1$ ");
        }
        md.push_str("\n\n$$\n\\unknowncmd\n$$");
        let d = doc(&md);
        let source = Source::Markdown(md);
        for query in ["not_present", "$not_present$"] {
            // Run twice to measure steady-state (second call should hit the
            // validity cache / fast gates with zero repeated typesetting).
            for run in 1..=2 {
                let start = std::time::Instant::now();
                let _ = selected(
                    &d,
                    &source,
                    &Reported {
                        text: query.into(),
                        start: Some(0),
                    },
                    TextSelectionFormat::Markdown,
                );
                let elapsed = start.elapsed();
                eprintln!("bench 4,000 formulas miss {query:?} run {run}: {elapsed:?}");
                if run == 2 {
                    assert!(
                        elapsed < std::time::Duration::from_millis(25),
                        "4,000 formulas miss {query:?} took {elapsed:?}"
                    );
                }
            }
        }
        let near_end = d.plain_text().encode_utf16().count().saturating_sub(40) as u32;
        let query = "$x_{3999} + 1$\n\n\\unknowncmd";
        for run in 1..=2 {
            let start = std::time::Instant::now();
            let out = selected(
                &d,
                &source,
                &Reported {
                    text: query.into(),
                    start: Some(near_end),
                },
                TextSelectionFormat::Markdown,
            );
            let elapsed = start.elapsed();
            assert!(out.contains("$$\\n\\unknowncmd") || out.contains("$$\n\\unknowncmd\n$$"));
            eprintln!("bench 4,000 formulas mixed tail hit run {run}: {elapsed:?}");
            assert!(
                elapsed < std::time::Duration::from_millis(25),
                "4,000 formulas mixed tail hit run {run} took {elapsed:?}"
            );
        }

        // 8,000 formulas with a half-document selection (~40k+ bytes) containing
        // `$` and `\unknowncmd`, forcing `hay_for_typeset` across all 8,000 formulas.
        let mut md8 = String::with_capacity(128_000);
        for i in 0..8_000 {
            let _ = write!(md8, "$z_{{{i}}} + 1$ ");
        }
        md8.push_str("\n\n$$\n\\unknowncmd\n$$");
        let d8 = doc(&md8);
        let mut half = String::with_capacity(64_000);
        for i in 4_000..8_000 {
            let _ = write!(half, "$z_{{{i}}} + 1$ ");
        }
        half.push_str("absent_marker");
        let plain8 = d8.plain_text();
        let (_, atoms8) = atom_spans(&d8, &plain8);
        for run in 1..=2 {
            let start = std::time::Instant::now();
            let hay8 = hay_for_typeset(&plain8, &atoms8, &half).unwrap();
            let elapsed = start.elapsed();
            assert!(!hay8.is_empty());
            eprintln!(
                "bench 8,000 formulas hay_for_typeset (half-doc selection) run {run}: {elapsed:?}"
            );
            if run == 2 {
                assert!(
                    elapsed < std::time::Duration::from_millis(15),
                    "8,000 formulas hay_for_typeset run {run} took {elapsed:?}"
                );
            }
        }
    }
}
