//! Markdown that grows at its end (a reply streamed by an AI model), read
//! without reading again the blocks that can no longer change.
//!
//! [`Incremental`] is the state of one `TextView`: the text it read last,
//! an offset in it (the boundary) and the blocks before it. When the next
//! text starts with the last one and the parser is the same, only the text
//! from the boundary on (the tail) is repaired, rewritten, parsed and
//! converted; the blocks before it are the ones made earlier, shared
//! ([`SharedBlock`]), so what compares them compares pointers. The result
//! is the document [`super::parse_whole`] makes of the whole text, which
//! stays the reference: the tests read every prefix of their documents both
//! ways.
//!
//! The boundary moves to the start of a line when all of these hold:
//!
//! - the line before it is blank, and the scans that read lines with a
//!   state of their own are there in the state they start a text in: the
//!   streaming repair's (outside fenced code and `$$`), the TeX rewrite's
//!   (outside fenced code). Both tell where (`repair_tail`,
//!   `rewrite_blanks`), so the tail is repaired and rewritten as the end of
//!   the whole text is;
//! - the line has ended and shows text, and the repair changed nothing up
//!   to its end: what a line means is settled once it ends, not while its
//!   characters arrive (`#` is a heading, `#a` goes on with the paragraph
//!   above);
//! - in the tail's syntax tree a block of the top level starts on that line
//!   and every block before it ends before it. A blank line inside a list,
//!   a quote, fenced code, a formula, an HTML block or indented code is no
//!   boundary: the block around it is still open;
//! - `markdown-rs` is back in its clean start-of-document state after the
//!   blocks before it and the blank line (`clean_boundaries`): `markdown-rs`
//!   carries state from line to line that a blank line does not always clear,
//!   and a block read after it is then not read as the first block of a text
//!   is: a list item, and a quote whose paragraph went on without its `>`,
//!   are closed only by the first line that does not go on with them, which is
//!   then read as a line that might have (`lazy`: it starts no table and
//!   underlines no heading, an HTML block ends at another line, what may
//!   interrupt its paragraph differs); a row of cells cut short by a quote
//!   (`| a |` then `>`) leaves the quote open across the code, headings and
//!   rules after it. A top-level paragraph always clears this state; a
//!   heading, closed fenced code block, table, thematic break, display math
//!   block or frontmatter block is also a clean boundary whenever no prior
//!   blockquote (or container holding one) in the tail has left container
//!   state dirty;
//! - no HTML element is open across it: an opening tag on lines of its own
//!   (`<details>`) takes the blocks up to its closing tag as its content
//!   when that arrives, so nothing after a tag waiting for one is final.
//!
//! What a later line can change in every block is not read this way at all,
//! and the whole text is parsed as before:
//!
//! - a link or footnote definition anywhere: references before it resolve,
//!   footnotes are numbered by their first reference. The text is still
//!   parsed once: a tree read from the text's start is the whole text's and
//!   is converted as it is; a definition first seen in a tail drops what
//!   was kept, so the reads after it start there. Such a text read whole
//!   keeps where its blocks came from (`Edit`): a change of it, more text
//!   at its end included, is read around the change. A tail with a line
//!   that looks like a definition (`may_define`) is not read at all: the
//!   text is read from its start at once. That is a guess to save the
//!   tail's tree, narrow because `]:` is all over code (`if seen[key]:`);
//!   the tree alone says whether there is a definition;
//! - plugins that turn a construct on or off (`MarkdownPlugin::configure`),
//!   declared `:::` containers (cut out of the whole source before
//!   parsing) and MDX;
//! - front matter still open (`---` first, its closing line not arrived);
//! - a line held back by the repair at the start of the tail (the repair
//!   then reaches the block before the boundary);
//! - a text that does not start with the last one, or another parser.
//!
//! A heading's anchor depends on the headings before it, so the state keeps
//! the [`Slugger`] as of the boundary; the tail's headings are forgotten
//! again after each read (`Slugger::rewind`).
//!
//! A long text given at once (a file opened, a reply shown whole) is read
//! the same way, a part at a time (`parse_long`): one parse of a whole text
//! costs more than its length does, a read from the boundary on what its
//! tail's does. A text the boundary cannot cross is read about as one parse
//! reads it, and one that may define a link or a footnote is read whole.
//! The exceptions are strict single blocks whose finished parts cannot be
//! read differently. A strict GFM pipe table is unindented, has explicit
//! leading pipes at the start of every row, no other block after it, no `$`
//! or private marker characters, and no plugins. GFM reads a body row as a
//! row of the same table wherever it is, so bounded groups of rows are parsed
//! with the same header and delimiter and stitched; rows that ended are kept
//! while the table grows. A strict fenced code block is the whole tail, open
//! or closed, with spaces alone indenting its fence; its content is literal,
//! so complete lines are kept and only the suffix is scanned. A lazy row, a
//! changed delimiter, a trailing block, a definition, a tab where indentation
//! is significant or anything else outside those rules takes the general
//! parse.
//!
//! Plugins are shown what one parse shows them: the whole text as parsed
//! (`ParseContext::source`) and positions in it, in the order one parse
//! offers the nodes. What a plugin made of a text may depend on any of it,
//! so no block is kept for the next text: a text read with plugins is read
//! from its start every time, in parts when it is long.

use std::{
    ops::{Deref, Range},
    sync::Arc,
};

use markdown::mdast::Node;
use nsh_core::element::SharedString;

use super::{
    Converter, Projection, Tree,
    container::{fence_closes, is_blank_line},
    is_element, latex, matching_close, parse_whole_in,
    streaming::{blank_lines, repair_tail},
    tree, unclosed_element,
};
use crate::text_view::{
    Parser,
    common::Slugger,
    document::{Block, ColumnAlign, Document, Footnote, ListItem, Table, TableCell},
    extension::ConversionId,
};

/// A block of a document, shared by the documents it is in. Two of the same
/// allocation are equal without their content being compared, which is what
/// keeps the comparisons of a growing document from growing with it.
#[derive(Debug, Clone)]
pub(crate) struct SharedBlock(Arc<Block>);

impl SharedBlock {
    pub(crate) fn new(block: Block) -> Self {
        Self(Arc::new(block))
    }

    #[cfg(test)]
    pub(crate) fn ptr_eq(a: &Self, b: &Self) -> bool {
        Arc::ptr_eq(&a.0, &b.0)
    }
}

impl Deref for SharedBlock {
    type Target = Block;

    fn deref(&self) -> &Block {
        &self.0
    }
}

impl PartialEq for SharedBlock {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0 == other.0
    }
}

/// A document whose blocks are shared: what a `TextView` keeps of what it
/// read.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Parsed {
    /// The blocks, in order.
    pub(crate) blocks: Vec<SharedBlock>,
    /// The footnotes the blocks refer to.
    pub(crate) footnotes: Vec<Footnote>,
    rows: Vec<Vec<Range<u64>>>,
}

impl Parsed {
    /// The document, its blocks copied.
    pub(crate) fn document(&self) -> Document {
        Document {
            blocks: self.blocks.iter().map(|b| Block::clone(b)).collect(),
            footnotes: self.footnotes.clone(),
        }
    }

    /// The document, its blocks moved out where nothing else shares them.
    fn into_document(self) -> Document {
        Document {
            blocks: self
                .blocks
                .into_iter()
                .map(|b| Arc::try_unwrap(b.0).unwrap_or_else(|b| Block::clone(&b)))
                .collect(),
            footnotes: self.footnotes,
        }
    }
}

impl From<Document> for Parsed {
    fn from(document: Document) -> Self {
        Self {
            blocks: document.blocks.into_iter().map(SharedBlock::new).collect(),
            footnotes: document.footnotes,
            rows: Vec::new(),
        }
    }
}

/// A Markdown text an app reads again as it changes, such as a streaming
/// reply it edits before giving the `Document` to a `TextView`. Each
/// [`update`](Self::update) gets the whole current text and returns what
/// [`Parser::markdown`] makes of it, reading again only what follows the
/// blocks that cannot change any more, as `TextView` does with its own
/// `markdown` (the module's documentation). A text that was edited, not
/// only extended, is read again where needed.
///
/// ```
/// use nsh_base::text_view::{MarkdownStream, Parser};
///
/// let mut stream = MarkdownStream::new(Parser::new());
/// stream.update("First paragraph.");
/// let document = stream.update("First paragraph.\n\nMore text.");
/// assert_eq!(
///     document,
///     Parser::new().markdown("First paragraph.\n\nMore text.")
/// );
/// ```
pub struct MarkdownStream {
    parser: Parser,
    state: Incremental,
}

impl MarkdownStream {
    /// A stream read with `parser` (its options and plugins).
    pub fn new(parser: Parser) -> Self {
        Self {
            parser,
            state: Incremental::default(),
        }
    }

    /// The document `source`, the whole text so far, makes. Blocks the
    /// stream keeps are copied into it, so the app may change it freely.
    pub fn update(&mut self, source: impl Into<SharedString>) -> Document {
        self.state
            .parse(&self.parser, &source.into())
            .into_document()
    }
}

/// What a `TextView` (or a [`MarkdownStream`]) keeps of the Markdown it
/// read, to read only the end of a text that grew (the module's
/// documentation).
#[derive(Default)]
pub(crate) struct Incremental {
    /// The parser the text was read with; `None` before the first text.
    parser: Option<Parser>,
    /// The text read last, its line endings `\n`: the string the view was
    /// given, shared with it, unless it had other line endings.
    text: SharedString,
    prefix: Prefix,
    /// The text read whole, kept for a replacement of a part of it.
    edit: Option<Edit>,
    /// What the scan for private-character coupling read of the text.
    coupling: Coupling,
}

/// The scan of a text for private-character coupling (`private_coupling`).
/// The signals are monotone as a text grows: once there, they stay. So an
/// append-only text only needs what was added scanned, with a window before
/// the growth point read again for an entity sequence split there.
#[derive(Default)]
struct Coupling {
    /// How much of the text was scanned (its length then).
    len: usize,
    /// In streaming, the scan's tail before `len` with the brackets the
    /// repair may delete left out. What the scan looks for is ten bytes at
    /// most (a numeric reference) or four (a URL start), so this much of a
    /// tail assembles whatever an append split — no matter how many
    /// brackets were typed in between.
    filtered: [u8; 16],
    /// How much of `filtered` is the tail.
    filtered_len: u8,
    /// Private characters, or references decoding to them, found so far.
    private: bool,
    /// Non-ASCII text found.
    non_ascii: bool,
    /// A character preprocessing can start an insertion from.
    trigger: bool,
}

impl Coupling {
    /// Whether private characters or references that decode to them can
    /// meet a preprocessing insertion anywhere in `text`, which the scanned
    /// text grew into (`grew`) or replaced. The insertion is what makes the
    /// general pipeline strip private characters from values; when both may
    /// be present, splitting the text must not decide whether stripping
    /// happens. The insertion check is intentionally broad (CJK-friendly
    /// emphasis needs non-ASCII text with `*` or `~`, URL preprocessing
    /// with `h` or `w`).
    fn coupling(&mut self, text: &str, grew: bool, streaming: bool) -> bool {
        if !grew {
            *self = Self::default();
        }
        if self.private && self.non_ascii && self.trigger {
            // Confirmed already: the signals are monotone as the text
            // grows, so there is nothing to scan.
            return true;
        }
        if streaming {
            // In streaming the repair may delete brackets left open, so
            // the text it reads is the source with those brackets out:
            // scan exactly that. What it assembles (`&#[xFDD0;` read as
            // `&#xFDD0;`, `http:[//` as `http://`) then shows up as the
            // text it makes rather than having to be guessed. Matched
            // brackets are filtered with the rest: reading into being what
            // is not there is a whole read at worst.
            let new = &text[self.len..];
            let tlen = self.filtered_len as usize;
            let mut tail = [0u8; 16];
            tail[..tlen].copy_from_slice(&self.filtered[..tlen]);
            if !new.contains(['[', ']']) {
                // No brackets, nothing filtered: the common case allocates
                // nothing. The junction of the tail and the new text is
                // scanned in a small buffer on the stack — what the scan
                // looks for is ten bytes at most, so this much of both
                // sides covers every sequence split over the growth.
                let mut junction = [0u8; 32];
                let mut len = 0;
                for b in tail[..tlen].iter().copied().chain(new.bytes()).take(32) {
                    junction[len] = b;
                    len += 1;
                }
                // The right end may cut a wide character: the valid prefix
                // is still scanned, never the empty string.
                let junction = match std::str::from_utf8(&junction[..len]) {
                    Ok(valid) => valid,
                    Err(error) => {
                        std::str::from_utf8(&junction[..error.valid_up_to()]).unwrap_or_default()
                    }
                };
                self.scan_one(junction);
                self.scan_one(new);
                // The rolling tail: the last bytes of the tail and the new
                // text together — not of the new text alone, so a split
                // sequence survives appends of one byte.
                let mut kept = [0u8; 16];
                let mut n = 0;
                let mut left = tlen + new.len();
                for b in tail[..tlen].iter().copied().chain(new.bytes()) {
                    if left > 16 {
                        left -= 1;
                        continue;
                    }
                    if n == 0 && (b & 0xC0) == 0x80 {
                        // Forward to a character's start: the scan's
                        // patterns are ASCII, a wide character only breaks
                        // one.
                        continue;
                    }
                    if n < 16 {
                        kept[n] = b;
                        n += 1;
                    }
                }
                self.filtered = kept;
                self.filtered_len = n as u8;
            } else {
                let filtered: Vec<u8> = new.bytes().filter(|b| !matches!(b, b'[' | b']')).collect();
                let filtered = std::str::from_utf8(&filtered).unwrap_or_default();
                let mut joined = String::with_capacity(tlen + filtered.len());
                joined.push_str(std::str::from_utf8(&tail[..tlen]).unwrap_or_default());
                joined.push_str(filtered);
                self.scan_one(&joined);
                let bytes = joined.as_bytes();
                let keep = bytes.len().min(16);
                let mut at = bytes.len() - keep;
                while at < bytes.len() && !joined.is_char_boundary(at) {
                    // Forward, never past the tail the inline buffer holds:
                    // the scan's patterns are ASCII, so a wide character
                    // only ever breaks one.
                    at += 1;
                }
                let end = &bytes[at..];
                self.filtered[..end.len()].copy_from_slice(end);
                self.filtered_len = end.len() as u8;
            }
        } else {
            // No repair without streaming: the text is read as written,
            // and what the scan looks for is bounded, so a window over the
            // growth point covers a sequence split there.
            let mut start = self.len.saturating_sub(16);
            while !text.is_char_boundary(start) {
                start -= 1;
            }
            self.scan_one(&text[start..]);
        }
        self.len = text.len();
        self.private && self.non_ascii && self.trigger
    }

    /// Adds what one part of the scanned text (as filtered) shows.
    fn scan_one(&mut self, scan: &str) {
        self.private |=
            scan.contains('\u{fdd0}') || scan.contains('\u{85}') || private_entity(scan);
        self.non_ascii |= !scan.is_ascii();
        self.trigger |= insertion_trigger(scan);
    }
}

/// The part of a text that is final.
#[derive(Default)]
struct Prefix {
    mapped: bool,
    /// Where it ends in the text.
    end: usize,
    /// Where it ends in the text as parsed (`super::prepare`), and how
    /// many lines it has: where the positions of the blocks after it start
    /// in the whole text's tree.
    parsed: usize,
    lines: usize,
    /// Its blocks.
    blocks: Vec<SharedBlock>,
    rows: Vec<Vec<Range<u64>>>,
    /// The anchors of its headings.
    slugger: Slugger,
    /// The text holds what needs all of it read on every change (a
    /// definition): so will every text it starts.
    whole: bool,
    /// What a read of the whole text kept for an edit of a part of it.
    edit: Option<Edit>,
    /// Complete GFM rows at the start of the open block.
    table: Option<TablePrefix>,
    /// Complete lines of the open block of fenced code.
    code: Option<CodePrefix>,
    /// A cached fenced block proved not to be the strict tail block.
    code_failed: bool,
    /// Items of the open tight list that a later item closed.
    list: Option<ListPrefix>,
}

impl Incremental {
    /// Markdown `source` read with `parser`, as [`Parser::markdown`] reads
    /// it.
    pub(crate) fn parse(&mut self, parser: &Parser, source: &SharedString) -> Parsed {
        self.parse_in_steps(parser, source, STEP)
    }

    /// [`Self::parse`], a long text read `step` bytes of lines at a time.
    /// It is one conversion for plugins, whatever parts it is read in.
    fn parse_in_steps(&mut self, parser: &Parser, source: &SharedString, step: usize) -> Parsed {
        self.read(parser, source, step, false)
    }

    pub(in crate::text_view) fn project(
        &mut self,
        parser: &Parser,
        source: &SharedString,
    ) -> Projection {
        if !incremental(parser) || !parser.plugins.is_empty() || source.contains('\r') {
            self.clear();
            return parser.markdown_projection(source);
        }
        let mut parsed = self.read(parser, source, STEP, true);
        let rows = std::mem::take(&mut parsed.rows).into();
        Projection {
            document: parsed.into_document(),
            raw_len: source.len() as u64,
            rows,
            ..Projection::default()
        }
    }

    fn read(
        &mut self,
        parser: &Parser,
        source: &SharedString,
        step: usize,
        mapped: bool,
    ) -> Parsed {
        let conversion = ConversionId::next();
        let whole_read = |source: &str| {
            if !mapped {
                return parse_whole_in(parser, source, conversion).into();
            }
            let projection = super::project_in(parser, source, true, conversion);
            Parsed {
                rows: projection.rows.to_vec(),
                ..projection.document.into()
            }
        };
        // What it keeps is of the last text only.
        let edit = self.edit.take();
        if !mapped && !incremental(parser) {
            self.clear();
            return whole_read(source);
        }
        let text = if !mapped && source.contains('\r') {
            source.replace("\r\n", "\n").replace('\r', "\n").into()
        } else {
            source.clone()
        };
        // A plugin may read any of the source (`ParseContext::source`):
        // what it made of a shorter text is not final. A text read with
        // plugins is read from its start every time, a long one in parts.
        let grew = parser.plugins.is_empty()
            && self.parser.as_ref().is_some_and(|p| same(p, parser))
            && self.prefix.mapped == mapped
            && text.starts_with(self.text.as_str());
        // Private characters are stripped from values only when a parse inserted
        // CJK or autolink markers. Whether that flag is on must not depend on
        // where the text is split, so a text coupling the two is read whole.
        if self
            .coupling
            .coupling(&text, grew, parser.options.streaming)
        {
            // The text is read whole while the signals hold. They are
            // monotone in append-only growth, so the text chain and the
            // scan state stay: the next append scans only what was added.
            // The parse state itself may not be reused either way.
            self.prefix = Prefix::new(mapped);
            self.edit = None;
            self.parser = Some(parser.clone());
            self.text = text.clone();
            return whole_read(&text);
        }
        // A text read whole last time (it defines a link or a footnote):
        // only the blocks around what changed are read (`Edit`), more text
        // at its end as a change there.
        if !mapped
            && parser.plugins.is_empty()
            && self.parser.as_ref().is_some_and(|p| same(p, parser))
            && let Some(edit) = &edit
            && let Some((parsed, next)) = edit.apply(parser, conversion, text.as_str())
        {
            self.text = text;
            self.prefix = Prefix {
                whole: true,
                ..Prefix::default()
            };
            self.edit = Some(next);
            return parsed;
        }
        let read = if grew {
            self.text.len()
        } else {
            self.parser = Some(parser.clone());
            self.prefix = Prefix::new(mapped);
            0
        };
        self.text = text;
        // Plugins read the parts as one parse shows them: in the whole text
        // as parsed, at its positions. A text read at once is that already.
        let whole = (!parser.plugins.is_empty() && self.text.len() > 2 * step)
            .then(|| super::prepare(parser, super::Source::original(&self.text)));
        let whole = whole.as_ref();
        // A text read whole for its definitions is read from its start
        // again, which keeps what the next change needs (`Edit`): a text
        // read whole without it would have every append after it read whole.
        if self.prefix.whole {
            self.prefix = Prefix::new(mapped);
        }
        self.prefix
            .advance(parser, conversion, &self.text, whole, read, step);
        if let Some(parsed) = self.prefix.read(parser, conversion, &self.text, whole) {
            self.edit = self.prefix.edit.take();
            return parsed;
        }
        whole_read(&self.text)
    }

    /// Forgets the text: the next one is read whole.
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// Where the final part of the text ends.
    #[cfg(test)]
    fn boundary(&self) -> usize {
        self.prefix.end
    }
}

/// About how much text past the boundary a read of a long text takes (the
/// module's documentation). A text no more than twice as long past the
/// boundary is read at once.
const STEP: usize = 32 * 1024;

/// Markdown `source` read with `parser` a [`STEP`] of lines at a time,
/// when it is long: the document [`super::parse_whole`] makes of it.
/// `None` when it is read whole.
pub(super) fn parse_long(parser: &Parser, source: &str) -> Option<Document> {
    parse_long_in_steps(parser, source, STEP)
}

fn parse_long_in_steps(parser: &Parser, source: &str, step: usize) -> Option<Document> {
    if source.len() <= 2 * step || !incremental(parser) {
        return None;
    }
    let parsed = Incremental::default().parse_in_steps(parser, &source.to_owned().into(), step);
    Some(parsed.into_document())
}

/// Whether text read with `parser` can be read from a boundary on: nothing
/// of it reads the whole source.
fn incremental(parser: &Parser) -> bool {
    !parser.options.mdx
        && parser.extensions.iter().all(|e| e.container.is_none())
        && super::plugins_keep_constructs(parser)
}

fn same(a: &Parser, b: &Parser) -> bool {
    a.options == b.options && a.extensions == b.extensions && a.plugins == b.plugins
}

/// A large strict table is read in fragments of at most this many rows (and
/// about this many bytes), so the table parser's nonlinear growth in one
/// fragment stays bounded. Each fragment has the same header and delimiter
/// row; GFM parses every body row as a row of that table, independent of the
/// rows before and after it.
const TABLE_CHUNK_ROWS: usize = 128;
const TABLE_CHUNK_BYTES: usize = 8 * 1024;

/// The canonical source and parsed cells through the last complete row of a
/// strict pipe table. The normal streaming repair and TeX rewrite still run
/// before this comparison: a repair reaching back into an earlier row
/// invalidates the cached prefix.
struct TablePrefix {
    source: String,
    header_end: usize,
    align: Vec<ColumnAlign>,
    head: Vec<TableCell>,
    rows: Vec<Vec<TableCell>>,
}

impl TablePrefix {
    /// `source` read as one strict pipe table, and the rows of it that are
    /// complete. `None` when the general parser must read it (the type's
    /// safety rules below).
    fn parse(parser: &Parser, conversion: ConversionId, source: &str) -> Option<(Table, Self)> {
        if !Self::local(source) {
            return None;
        }
        let (header_end, row_count) = Self::shape(source)?;
        let body = &source[header_end..];
        let table = Self::parse_rows(parser, conversion, &source[..header_end], body)?;
        // This is not a shortcut row grammar: every line after the
        // delimiter must be a body row of the same table, exactly as the
        // GFM parser reads it. Anything else is for the general parser.
        if table.rows.len() != row_count {
            return None;
        }
        let complete = Self::complete_lines(body);
        let cached = source.rfind('\n').map_or(0, |at| at + 1);
        let cache = Self {
            source: source[..cached].to_owned(),
            header_end,
            align: table.align.clone(),
            head: table.head.clone(),
            rows: table.rows[..complete].to_vec(),
        };
        Some((table, cache))
    }

    /// `source`, whose one open block the general parser already read as
    /// `table`, as a checkpoint of its complete rows. GFM does not require
    /// the delimiter to start with a pipe; the strict row fragments do, but
    /// here the parser has confirmed what the lines mean. The rows still
    /// need explicit leading pipes: those are what makes a completed row
    /// independent of the rows around it.
    fn from_read(source: &str, table: &Table) -> Option<Self> {
        if !Self::local(source) {
            return None;
        }
        let (header_end, row_count) = Self::shape_with(source, false)?;
        if row_count != table.rows.len() {
            return None;
        }
        let body = &source[header_end..];
        let complete = Self::complete_lines(body);
        let cached = source.rfind('\n').map_or(0, |at| at + 1);
        Some(Self {
            source: source[..cached].to_owned(),
            header_end,
            align: table.align.clone(),
            head: table.head.clone(),
            rows: table.rows[..complete].to_vec(),
        })
    }

    /// The end of the header of a strict pipe table and how many body lines
    /// it has: an unindented header and delimiter with explicit leading pipes,
    /// then only lines with an explicit leading pipe to the end of the
    /// source. Tables with lazy rows, indentation, trailing blocks or even a
    /// trailing blank line are valid Markdown but not this shape; the general
    /// parser reads them.
    fn shape(source: &str) -> Option<(usize, usize)> {
        Self::shape_with(source, true)
    }

    /// [`Self::shape`], with the delimiter's leading pipe required only for
    /// parsing row fragments before the table is confirmed (`strict`).
    fn shape_with(source: &str, strict: bool) -> Option<(usize, usize)> {
        let mut lines = source.split_inclusive('\n');
        let head = lines.next()?;
        let rule = lines.next()?;
        if !head.starts_with('|')
            || (strict && !rule.starts_with('|'))
            || !rule.ends_with('\n')
            || !rule.contains('-')
            || !rule
                .trim()
                .bytes()
                .all(|b| matches!(b, b'|' | b':' | b'-' | b' ' | b'\t'))
        {
            return None;
        }
        let mut rows = 0;
        for line in lines {
            if !line.starts_with('|') {
                return None;
            }
            rows += 1;
        }
        Some((head.len() + rule.len(), rows))
    }

    /// Never elide source that can affect whole-tree math or the converter's
    /// private character offsets.
    fn local(text: &str) -> bool {
        !text.contains(['$', super::cjk::MARK, super::autolink::END]) && !private_entity(text)
    }

    /// `rows` of the table whose header (with its delimiter row) is `header`,
    /// parsed in bounded fragments and stitched together.
    fn parse_rows(
        parser: &Parser,
        conversion: ConversionId,
        header: &str,
        rows: &str,
    ) -> Option<Table> {
        let mut merged: Option<Table> = None;
        let mut start = 0;
        loop {
            let end = if start == rows.len() {
                start
            } else {
                Self::chunk_end(rows, start)
            };
            let part = Self::parse_fragment(parser, conversion, header, &rows[start..end])?;
            if let Some(table) = &mut merged {
                // The same header and delimiter are given to every fragment.
                // A difference would mean the rows did not all belong to one
                // table; do not guess which one is right.
                if table.align != part.align || table.head != part.head {
                    return None;
                }
                table.rows.extend(part.rows);
            } else {
                merged = Some(part);
            }
            if end == rows.len() {
                return merged;
            }
            start = end;
        }
    }

    /// The end of the fragment starting at `start`: at most
    /// [`TABLE_CHUNK_ROWS`] row lines and about [`TABLE_CHUNK_BYTES`] bytes,
    /// always at a line end (or the end of the rows).
    fn chunk_end(rows: &str, start: usize) -> usize {
        let mut end = start;
        let mut count = 0;
        while end < rows.len() && count < TABLE_CHUNK_ROWS {
            let next = rows[end..].find('\n').map_or(rows.len(), |i| end + i + 1);
            if count > 0 && next - start > TABLE_CHUNK_BYTES {
                break;
            }
            end = next;
            count += 1;
            if end - start >= TABLE_CHUNK_BYTES {
                break;
            }
        }
        end
    }

    /// `header` and `rows` parsed as one GFM table. The same parser still
    /// decides the delimiter's validity, the cells, escaped pipes, inline
    /// code and short or long rows; this fast path only bounds how much of an
    /// append-only row sequence one parse sees.
    fn parse_fragment(
        parser: &Parser,
        conversion: ConversionId,
        header: &str,
        rows: &str,
    ) -> Option<Table> {
        let fragment = [header, rows].concat();
        let tree = tree(parser, super::Source::original(&fragment), false);
        let nodes = tree.root.children()?.as_slice();
        if !matches!(nodes, [Node::Table(_)]) {
            return None;
        }
        let mut converter = Converter::new(
            parser,
            &tree.source,
            std::slice::from_ref(&tree),
            false,
            conversion,
        );
        // Go through the same top-level block conversion as one parse: its
        // depth accounting decides what nested inline content still is.
        let mut blocks = Vec::new();
        converter.blocks_into(nodes, &mut blocks);
        if blocks.len() != 1 {
            return None;
        }
        let Some(Block::Table(table)) = blocks.pop() else {
            return None;
        };
        Some(table)
    }

    fn complete_lines(lines: &str) -> usize {
        lines
            .split_inclusive('\n')
            .filter(|line| line.ends_with('\n'))
            .count()
    }

    /// The table grown to `source`, reusing the rows completed before. The
    /// mutable suffix is still parsed by the GFM parser; only rows ending in
    /// a newline enter the checkpoint, and any change to the canonical prefix
    /// (including one made by streaming repair) rejects the reuse.
    fn append(&mut self, parser: &Parser, conversion: ConversionId, source: &str) -> Option<Table> {
        let suffix = source.strip_prefix(&self.source)?;
        if !Self::local(suffix) || !suffix.lines().all(|line| line.starts_with('|')) {
            return None;
        }
        let parsed = Self::parse_rows(parser, conversion, &self.source[..self.header_end], suffix)?;
        if parsed.align != self.align
            || parsed.head != self.head
            || parsed.rows.len() != suffix.lines().count()
        {
            return None;
        }
        let complete = Self::complete_lines(suffix);
        let complete_bytes = suffix.rfind('\n').map_or(0, |at| at + 1);
        self.rows.extend_from_slice(&parsed.rows[..complete]);
        self.source.push_str(&suffix[..complete_bytes]);
        let mut rows = self.rows.clone();
        rows.extend_from_slice(&parsed.rows[complete..]);
        Some(Table {
            align: self.align.clone(),
            head: self.head.clone(),
            rows,
        })
    }
}

/// The items of a tight list that is the whole tail, closed by the start
/// of a later item, so that a list growing at its end is parsed from its
/// last item on and not from its first.
///
/// An item ends where a line at column 0 starts the next item of the same
/// list: that line closes all that is open in the item before it (code,
/// HTML, a nested list, a quote: what they hold is indented, and the line
/// is not), it interrupts the item's paragraph, and no later line reaches
/// back into it. What ties the items of a list together is what the strict
/// shape below excludes:
///
/// - a blank line anywhere makes the list loose, every item of it: a list
///   with one is read whole;
/// - a line that is not indented to the item's content and does not start
///   an item (a lazy line, or the end of the list) is read whole, as are
///   tabs before the text of a line (columns);
/// - a heading in an item takes an anchor that depends on the headings
///   before it;
/// - a definition anywhere has the whole text read already (`may_define`);
/// - `$`, the private markers and entities of them, as for tables.
///
/// The parser still decides what each line is: the items before the last
/// item's line are kept only when the parse of the text from the list's
/// start or from the last kept item gives one list with an item for every
/// such line. Only lines the streaming repair left as written are kept.
struct ListPrefix {
    /// The list's text up to the start of the line of its last item.
    source: String,
    marker: ListMarker,
    ordered: bool,
    start: u32,
    /// The items before that line.
    items: Vec<ListItem>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ListMarker {
    /// `-`, `*` or `+`.
    Bullet(u8),
    /// `.` or `)` after the number.
    Ordered(u8),
}

impl ListMarker {
    /// The marker of the item `line` starts at column 0, and where the
    /// item's content starts: one space after the marker, then text that is
    /// not a rule.
    fn read(line: &str) -> Option<(Self, usize)> {
        let bytes = line.as_bytes();
        let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
        let (marker, width) = match (digits, bytes.first()?) {
            (0, &c @ (b'-' | b'*' | b'+')) => (Self::Bullet(c), 1),
            (1..=9, _) => match bytes.get(digits)? {
                &c @ (b'.' | b')') => (Self::Ordered(c), digits + 1),
                _ => return None,
            },
            _ => return None,
        };
        let content = line.get(width + 1..)?;
        if bytes.get(width) != Some(&b' ')
            || content.starts_with([' ', '\t'])
            || is_blank_line(content)
            || content
                .bytes()
                .all(|b| matches!(b, b'-' | b'*' | b'_' | b' ' | b'\t' | b'\n'))
        {
            return None;
        }
        Some((marker, width + 1))
    }
}

impl ListPrefix {
    /// `source` read as one tight list, with its items before the line of
    /// the last one kept. `None` when the general parser must read it.
    fn parse(
        parser: &Parser,
        conversion: ConversionId,
        source: &str,
        unchanged: usize,
    ) -> Option<(Block, Self)> {
        let first = source.split_inclusive('\n').next()?;
        let (marker, _) = ListMarker::read(first)?;
        let starts = Self::shape(source, marker)?;
        let last = *starts.last()?;
        if last > unchanged {
            return None;
        }
        let (ordered, start, loose, items) =
            Self::parse_items(parser, conversion, source, &starts)?;
        let kept = starts.len() - 1;
        let cache = Self {
            source: source[..last].to_owned(),
            marker,
            ordered,
            start,
            items: items[..kept].to_vec(),
        };
        let list = Block::List {
            ordered,
            start,
            loose,
            items,
        };
        Some((list, cache))
    }

    /// The list grown to `source`, its kept items reused: the text from the
    /// last kept item's line on is parsed alone.
    fn append(
        &mut self,
        parser: &Parser,
        conversion: ConversionId,
        source: &str,
        unchanged: usize,
    ) -> Option<Block> {
        if self.source.len() > unchanged {
            return None;
        }
        let suffix = source.strip_prefix(self.source.as_str())?;
        let starts = Self::shape(suffix, self.marker)?;
        let (ordered, _, loose, parsed) = Self::parse_items(parser, conversion, suffix, &starts)?;
        if ordered != self.ordered {
            return None;
        }
        let last = *starts.last()?;
        let kept = starts.len() - 1;
        let mut items = Vec::with_capacity(self.items.len() + parsed.len());
        items.extend_from_slice(&self.items);
        items.extend_from_slice(&parsed);
        if kept > 0 && self.source.len() + last <= unchanged {
            self.items.extend(parsed.into_iter().take(kept));
            self.source.push_str(&suffix[..last]);
        }
        Some(Block::List {
            ordered,
            start: self.start,
            loose,
            items,
        })
    }

    /// Where the lines of `source` that start an item with `marker` start,
    /// from its first line, which must be one, to its last line that has
    /// ended; `None` when a line that has ended is outside the shape (the
    /// type's documentation). The line that has not ended is the parser's.
    fn shape(source: &str, marker: ListMarker) -> Option<Vec<usize>> {
        if !TablePrefix::local(source) {
            return None;
        }
        let mut starts = Vec::new();
        let mut content = 0;
        let mut at = 0;
        for line in source.split_inclusive('\n') {
            let here = at;
            at += line.len();
            if !line.ends_with('\n') {
                break;
            }
            let rest = match ListMarker::read(line) {
                Some((m, width)) if m == marker => {
                    starts.push(here);
                    content = width;
                    &line[width..]
                }
                Some(_) => return None,
                None => {
                    let indent = line.bytes().take_while(|&b| b == b' ').count();
                    if starts.is_empty() || indent < content || is_blank_line(line) {
                        return None;
                    }
                    &line[indent..]
                }
            };
            if Self::heading(rest) {
                return None;
            }
        }
        (!starts.is_empty()).then_some(starts)
    }

    /// Whether `line`, the content of an item's line, may hold a heading
    /// (inside the quotes and items it starts), or a tab before its text.
    fn heading(line: &str) -> bool {
        let mut rest = line;
        loop {
            if rest.starts_with('\t') {
                return true;
            }
            let trimmed = rest.trim_start_matches(' ');
            if trimmed.starts_with('\t') {
                return true;
            }
            if let Some(quoted) = trimmed.strip_prefix('>') {
                rest = quoted;
            } else if let Some(marked) = list_marker(trimmed) {
                rest = marked;
            } else {
                return trimmed.starts_with('#');
            }
        }
    }

    /// `source` parsed as one list with an item for each line of `starts`
    /// (and perhaps one for the line that has not ended).
    fn parse_items(
        parser: &Parser,
        conversion: ConversionId,
        source: &str,
        starts: &[usize],
    ) -> Option<(bool, u32, bool, Vec<ListItem>)> {
        let tree = tree(parser, super::Source::original(source), false);
        let nodes = tree.root.children()?.as_slice();
        let [Node::List(list)] = nodes else {
            return None;
        };
        // Every line found to start an item starts one, at its first
        // column. Lines, not offsets: the parse may insert private markers.
        let (mut line, mut from) = (1, 0);
        let numbers = starts.iter().map(|&at| {
            line += source[from..at].bytes().filter(|&b| b == b'\n').count();
            from = at;
            line
        });
        let lines = list
            .children
            .iter()
            .map(|item| item.position().map(|p| (p.start.line, p.start.column)))
            .collect::<Option<Vec<_>>>()?;
        if lines.len() < starts.len() || !numbers.zip(&lines).all(|(n, &l)| l == (n, 1)) {
            return None;
        }
        let mut converter = Converter::new(
            parser,
            &tree.source,
            std::slice::from_ref(&tree),
            false,
            conversion,
        );
        let mut blocks = Vec::new();
        converter.blocks_into(nodes, &mut blocks);
        match blocks.pop() {
            Some(Block::List {
                ordered,
                start,
                loose: false,
                items,
            }) if blocks.is_empty()
                && items.len() == lines.len()
                && !items.iter().any(|item| has_heading(&item.children)) =>
            {
                Some((ordered, start, false, items))
            }
            _ => None,
        }
    }
}

/// Whether `blocks` hold a heading at any depth, however it was written
/// (`#`, an underline, HTML): its anchor depends on the headings before it.
fn has_heading(blocks: &[Block]) -> bool {
    blocks.iter().any(|block| match block {
        Block::Heading { .. } => true,
        Block::List { items, .. } => items.iter().any(|item| has_heading(&item.children)),
        Block::Blockquote { children, .. } | Block::Details { children, .. } => {
            has_heading(children)
        }
        _ => false,
    })
}

/// The opening line of a fenced code block, read with the strict shape the
/// incremental scanner can reproduce exactly.
struct FenceOpen {
    /// The fence character, '`' or '~'.
    marker: u8,
    /// How many of it the opening fence has.
    len: usize,
    /// How many spaces precede it (0 to 3); that much may be stripped from
    /// each content line.
    indent: usize,
    /// The end of the line, without its newline.
    end: usize,
    /// Where the next line starts.
    next: usize,
}

impl FenceOpen {
    fn read(source: &str) -> Option<Self> {
        let end = source.find('\n').unwrap_or(source.len());
        let line = &source[..end];
        let bytes = line.as_bytes();
        let indent = bytes.iter().take_while(|&&b| b == b' ').count();
        if indent > 3 || bytes.get(indent) == Some(&b'\t') {
            return None;
        }
        let &marker = bytes.get(indent)?;
        if marker != b'`' && marker != b'~' {
            return None;
        }
        let len = bytes[indent..].iter().take_while(|&&b| b == marker).count();
        let info = &line[indent + len..];
        // A backtick anywhere in a backtick fence's info or meta makes the
        // line code in a paragraph, not a fence. Tilde fences may hold it.
        if len < 3 || (marker == b'`' && info.contains('`')) {
            return None;
        }
        Some(Self {
            marker,
            len,
            indent,
            end,
            next: (end + 1).min(source.len()),
        })
    }

    /// Whether the line ended. Until then appending to it can change its
    /// info string, so it cannot enter a checkpoint.
    fn ended(&self, source: &str) -> bool {
        self.end < source.len()
    }
}

/// The canonical source and content through the last complete line of a
/// strict fenced code block. The opening line is parsed once by the Markdown
/// parser, so its string decoding, language extensions and `math` conversion
/// stay exactly the general parser's; completed content lines are literal and
/// are copied after their opening indentation is stripped.
struct CodePrefix {
    /// Canonical lines of the tail as repaired and rewritten, ending at a
    /// line boundary. Edits and repairs reaching it reject the reuse.
    source: String,
    /// The block with an empty body, converted from the opening line.
    block: Block,
    body_start: usize,
    marker: u8,
    fence: usize,
    indent: usize,
    /// Whether a closing fence ended in the canonical prefix.
    closed: bool,
    /// Content of complete lines, with their line endings but before the
    /// final line ending is trimmed for the block.
    content: String,
}

/// What the strict fenced-code reader makes of the start of a tail.
enum CodeRead {
    /// No settled strict opening fence there: a general block, or a fence
    /// line whose shape is not decided yet.
    NoFence,
    /// A strict fenced block, with its checkpoint unless its opening line
    /// can still change.
    Block(Box<Block>, usize, Option<Box<CodePrefix>>),
    /// An opening fence whose tail is outside the strict one-block shape,
    /// which append-only growth cannot undo: the tail is not scanned again
    /// until the boundary leaves the fence behind.
    Mixed,
}

impl CodePrefix {
    /// `source` read as one strict fenced code block: an opening fence at its
    /// start, then content, optionally a closing fence and blank lines only.
    /// Anything after the closing fence is for the general parser.
    fn parse(parser: &Parser, conversion: ConversionId, source: &str, mapped: bool) -> CodeRead {
        let Some(open) = FenceOpen::read(source) else {
            return CodeRead::NoFence;
        };
        // What a strict tail may not hold is there for good: appending
        // never drops a byte.
        if !Self::local(source) {
            return CodeRead::Mixed;
        }
        let ended = open.ended(source);
        if mapped && (!ended || open.indent != 0) {
            return CodeRead::NoFence;
        }
        let block = match Self::read_open(parser, conversion, &source[..open.end], &open) {
            Some(block) => block,
            // The opening line decides this once it ends; while it is still
            // arriving its conversion can change with it.
            None if ended => return CodeRead::Mixed,
            None => return CodeRead::NoFence,
        };
        if mapped && !matches!(block, Block::CodeBlock(_)) {
            return CodeRead::Mixed;
        }
        if !ended {
            // A fence opening at the end of the input is an empty block, but
            // its line is still mutable in a stream.
            return match Self::with_content(&block, String::new()) {
                Some(block) => CodeRead::Block(Box::new(block), open.next, None),
                None => CodeRead::NoFence,
            };
        }
        let mut cache = Self {
            source: source[..open.next].to_owned(),
            block,
            body_start: open.next,
            marker: open.marker,
            fence: open.len,
            indent: open.indent,
            closed: false,
            content: String::new(),
        };
        match cache.append(source, mapped) {
            Some(block) => CodeRead::Block(Box::new(block), open.next, Some(Box::new(cache))),
            None => CodeRead::Mixed,
        }
    }

    /// The opening line's block, as one parse converts it. Parsing the fence
    /// with its closer gives the exact `lang` and `meta` strings (escapes and
    /// character references included) and the parser's language extensions.
    fn read_open(
        parser: &Parser,
        conversion: ConversionId,
        line: &str,
        open: &FenceOpen,
    ) -> Option<Block> {
        let close: String = std::iter::repeat_n(open.marker as char, open.len).collect();
        let fragment = format!("{line}\n{close}");
        let tree = tree(parser, super::Source::original(&fragment), false);
        let nodes = tree.root.children()?.as_slice();
        if !matches!(nodes, [Node::Code(_)]) {
            return None;
        }
        let mut converter = Converter::new(
            parser,
            &tree.source,
            std::slice::from_ref(&tree),
            false,
            conversion,
        );
        let mut blocks = Vec::new();
        converter.blocks_into(nodes, &mut blocks);
        if blocks.len() != 1 {
            return None;
        }
        blocks.pop()
    }

    /// Never elide source that can affect the converter's private character
    /// offsets. Unlike a table, code is literal: `$` cannot start TeX inside
    /// a fence, so it need not reject the block. A byte-order mark is left to
    /// the general parser rather than reproduced here.
    fn local(text: &str) -> bool {
        !text.contains(['\u{feff}', super::cjk::MARK, super::autolink::END])
            && !private_entity(text)
    }

    /// The block grown to `source`, reusing the complete lines read before.
    /// Only lines ending in a newline enter the checkpoint: the last line can
    /// still turn from content into a closing fence (or the other way) as
    /// bytes arrive.
    fn append(&mut self, source: &str, mapped: bool) -> Option<Block> {
        let suffix = source.strip_prefix(&self.source)?;
        if !Self::local(suffix) {
            return None;
        }
        // A mixed tail can never become the strict one-block shape again.
        // Reject it before copying the completed content.
        let mut scan_closed = self.closed;
        for part in suffix.split_inclusive('\n') {
            let line = part.strip_suffix('\n').unwrap_or(part);
            if scan_closed {
                if !is_blank_line(line) {
                    return None;
                }
            } else if fence_closes(line, self.marker, self.fence) {
                if mapped {
                    return None;
                }
                scan_closed = true;
            }
        }
        let mut content = self.content.clone();
        let mut closed = self.closed;
        let mut at = 0;
        while at < suffix.len() {
            let end = suffix[at..].find('\n').map_or(suffix.len(), |i| at + i);
            let next = (end + 1).min(suffix.len());
            let ended = end < suffix.len();
            let line = &suffix[at..end];
            let mut stripped = None;
            if closed {
                if !is_blank_line(line) {
                    return None;
                }
            } else if fence_closes(line, self.marker, self.fence) {
                closed = true;
            } else {
                let body = self.strip_indent(line)?;
                content.push_str(body);
                if ended {
                    content.push('\n');
                }
                stripped = Some(body);
            }
            if ended {
                self.source.push_str(&suffix[at..next]);
                self.closed = closed;
                if let Some(body) = stripped {
                    self.content.push_str(body);
                    self.content.push('\n');
                }
            }
            at = next;
        }
        Self::with_content(&self.block, content)
    }

    /// A content line without up to the opening fence's indentation. Tabs in
    /// leading whitespace are outside the strict shape: Markdown expands them
    /// against the opening indent, which a byte-wise copy cannot reproduce.
    fn strip_indent<'a>(&self, line: &'a str) -> Option<&'a str> {
        if self.indent == 0 {
            return Some(line);
        }
        let leading = line
            .bytes()
            .take_while(|&b| matches!(b, b' ' | b'\t'))
            .count();
        if line[..leading].contains('\t') {
            return None;
        }
        Some(&line[self.indent.min(leading)..])
    }

    /// `block` with its code, formula or extension text set to `content`,
    /// without one final line ending.
    fn with_content(block: &Block, mut content: String) -> Option<Block> {
        if content.ends_with('\n') {
            content.pop();
        }
        let mut block = block.clone();
        match &mut block {
            Block::CodeBlock(code) => code.code = content,
            Block::Math { tex, .. } => *tex = content,
            Block::Custom(node) => node.text = content,
            _ => return None,
        }
        Some(block)
    }
}

/// Whether `text` holds a numeric character reference that Markdown decodes
/// to the private emphasis mark. A fragment cannot tell that character from
/// one inserted before parsing, so the strict table path leaves such source
/// to the general parser. (Numeric references to the URL end, a C1 control,
/// decode to the replacement character instead.) With `streaming`, `[` and
/// `]` may come between the reference's parts: the repair deletes brackets
/// left open, so `&#[xFDD0;` reads as the reference once repaired.
fn private_entity(text: &str) -> bool {
    if !text.contains('&') {
        return false;
    }
    let bytes = text.as_bytes();
    text.match_indices('&')
        .any(|(at, _)| reference_is_mark(bytes, at))
}

/// Whether a numeric character reference decoding to the private emphasis
/// mark starts at `at` (whose byte is `&`): `&#`, an optional `x`, digits
/// and `;`. With `streaming`, brackets the repair may delete are allowed
/// between its parts.
fn reference_is_mark(bytes: &[u8], at: usize) -> bool {
    let mut i = at + 1;
    if bytes.get(i) != Some(&b'#') {
        return false;
    }
    i += 1;
    let (radix, max) = match bytes.get(i) {
        Some(b'x' | b'X') => {
            i += 1;
            (16, 6)
        }
        Some(b'0'..=b'9') => (10, 7),
        _ => return false,
    };
    let mut digits = 0;
    let mut value = 0u32;
    while digits < max {
        let digit = match bytes.get(i) {
            Some(b @ b'0'..=b'9') => u32::from(b - b'0'),
            Some(b @ b'a'..=b'f') if radix == 16 => u32::from(b - b'a') + 10,
            Some(b @ b'A'..=b'F') if radix == 16 => u32::from(b - b'A') + 10,
            _ => break,
        };
        value = value * radix + digit;
        digits += 1;
        i += 1;
    }
    digits > 0 && bytes.get(i) == Some(&b';') && value == super::cjk::MARK as u32
}

/// Whether `text` holds what the preprocessing can start an insertion
/// from: an emphasis delimiter (`*`, `~`) the CJK-friendly rule may move
/// or the start of a bare URL (`<scheme>://`, `www.`) CJK text can stop.
/// Broad on purpose — what is really inserted is decided in the parse —
/// but narrow enough that plain words never qualify.
fn insertion_trigger(text: &str) -> bool {
    if text.contains(['*', '~']) || text.contains("://") {
        return true;
    }
    let bytes = text.as_bytes();
    text.match_indices('.')
        .any(|(i, _)| i >= 3 && bytes[i - 3..i].eq_ignore_ascii_case(b"www"))
}

/// What a read of a text gives besides the blocks before the boundary.
enum Read {
    /// The whole document: the text, read from its start, defines a link
    /// or a footnote.
    Whole(Parsed),
    /// The blocks after the boundary.
    Open(Vec<Block>, Vec<Vec<Range<u64>>>),
}

impl Prefix {
    fn new(mapped: bool) -> Self {
        Self {
            mapped,
            ..Self::default()
        }
    }

    fn reset(&mut self) {
        *self = Self::new(self.mapped);
    }

    /// `text` read from the boundary on, which moves as far as the text
    /// allows. `None` when the whole text is to be parsed. `whole` is the
    /// text as parsed, for plugins (`settle`).
    fn read(
        &mut self,
        parser: &Parser,
        conversion: ConversionId,
        text: &str,
        whole: Option<&super::Source>,
    ) -> Option<Parsed> {
        let (open, mut rows) = match self.settle(parser, conversion, text, whole, true)? {
            Read::Whole(document) => return Some(document),
            Read::Open(open, rows) => (open, rows),
        };
        let mut blocks = Vec::with_capacity(self.blocks.len() + open.len());
        blocks.extend(self.blocks.iter().cloned());
        blocks.extend(open.into_iter().map(SharedBlock::new));
        if !self.rows.is_empty() {
            let mut all = self.rows.clone();
            all.append(&mut rows);
            rows = all;
        }
        Some(Parsed {
            blocks,
            footnotes: Vec::new(),
            rows,
        })
    }

    /// Moves the boundary through `text` past `read` (what an earlier
    /// read took), when that is long, in reads of lines of about `step`
    /// bytes past the last one, each from the boundary on (the module's
    /// documentation). What is left past the last of them, `step` bytes at
    /// least, is the next read's.
    fn advance(
        &mut self,
        parser: &Parser,
        conversion: ConversionId,
        text: &str,
        whole: Option<&super::Source>,
        read: usize,
        step: usize,
    ) {
        let mut cut = read.max(self.end);
        if text.len() - cut <= 2 * step || may_define(&text[self.end..]) {
            return;
        }
        let mut to = cut + step;
        let mut probed = false;
        while !self.whole {
            // A read ends where a boundary may: after a line that follows
            // a blank line. Lines with none between them (a long list, a
            // table, code) are not read for nothing. When there is no such
            // line ahead, one bounded look behind the step may still find
            // the start of a strict table or fenced block, whose own reader
            // can keep what it reads. It happens once: probing again where
            // the boundary did not move would defeat the doubling below.
            let next = match after_blank(text, to) {
                Some(next) => Some(next),
                None if !probed => {
                    probed = true;
                    block_probe(text, cut, to)
                }
                None => None,
            };
            let Some(next) = next else {
                return;
            };
            if text.len() - next < step {
                return;
            }
            cut = next;
            let end = self.end;
            match self.settle(parser, conversion, &text[..cut], whole, false) {
                Some(Read::Open(..)) => {}
                // What is read whole is the last read's.
                Some(Read::Whole(_)) | None => return,
            }
            // Where the boundary stayed, the next read goes twice as far.
            to = if self.end > end {
                cut + step
            } else {
                self.end + 2 * (cut - self.end)
            };
        }
    }

    /// `text` read from the boundary on, which moves as far as the text
    /// allows; the blocks after it converted when `open`. `None` when the
    /// whole text is to be parsed.
    ///
    /// Plugins are shown what one parse of the whole text shows them: the
    /// source `whole` (the text as parsed; `None` when `text` is all of
    /// it and read at once) and positions in it.
    fn settle(
        &mut self,
        parser: &Parser,
        conversion: ConversionId,
        text: &str,
        whole: Option<&super::Source>,
        open: bool,
    ) -> Option<Read> {
        let mapped = self.mapped;
        let tail = &text[self.end..];
        let first = self.end == 0;
        // A definition in the tail has the whole text read: when a line of
        // the tail looks like one, the tail's tree would be made only to be
        // dropped, so the text is read from its start at once.
        if !first && may_define(tail) {
            self.reset();
            return self.settle(parser, conversion, text, whole, open);
        }
        // Where the lines after a blank line start, for the repair's scan.
        let mut blanks = Vec::new();
        let source = super::Source::at(tail, if mapped { self.end } else { 0 });
        let repaired = if parser.options.streaming {
            repair_tail(source, &mut |at| blanks.push(at))?
        } else {
            blank_lines(tail, &mut |at| blanks.push(at));
            source
        };
        // The repair changes the last block alone: the text before its
        // first change is as written.
        let unchanged = if &*repaired == tail {
            tail.len()
        } else {
            tail.bytes()
                .zip(repaired.bytes())
                .take_while(|(a, b)| a == b)
                .count()
        };
        // Nothing rewritten anywhere: what a strict-shape failure means
        // here cannot be undone by a later repair, so it may be latched.
        let repair_clean = unchanged == tail.len() && repaired.len() == tail.len();
        // The same for the rewrite's scan, with where each is in what it
        // wrote.
        let (source, written) = if parser.options.math {
            let mut offsets = Vec::new();
            match latex::rewrite_blanks(&repaired, &mut |at, to| offsets.push((at, to))) {
                Some(source) => (source, Some(offsets)),
                None => (repaired, None),
            }
        } else {
            (repaired, None)
        };

        // The repair can make one (`[docs][: /guide`, its open `[` removed).
        if !first && may_define(&source) {
            self.reset();
            return self.settle(parser, conversion, text, whole, open);
        }
        // Strict pipe tables and fenced code are the large blocks whose
        // finished parts can be kept with confidence: a table row is one
        // explicit line of a fixed table, code is literal until its closing
        // fence, and no other block follows either shape. Anything outside
        // them falls through to the tree of the whole tail. A checkpoint is
        // append-only state, so it is reused while moving the boundary too.
        if parser.plugins.is_empty()
            && (!mapped
                || (tail == &*source && parser.extensions.iter().all(|e| e.after_byte.is_none())))
        {
            let code = |mut block, body_start| {
                if !open {
                    return Read::Open(Vec::new(), Vec::new());
                }
                let rows = if mapped {
                    // Open, unindented fences have no synthetic bytes or stripped indentation.
                    if let Block::CodeBlock(code) = &mut block {
                        code.source = super::source::literal(self.end + body_start, &code.code);
                    }
                    vec![std::iter::once(self.end as u64..text.len() as u64).collect()]
                } else {
                    Vec::new()
                };
                Read::Open(vec![block], rows)
            };
            let mut cached_code = self.code.take();
            if let Some(cache) = &mut cached_code
                && let Some(block) = cache.append(&source, mapped)
            {
                let read = code(block, cache.body_start);
                self.code = cached_code;
                return Some(read);
            }
            // A cache that failed while the tail still starts with its
            // canonical lines proved the tail mixed for good (a repair or
            // edit reaching the cached lines only means this cache is
            // unusable, not that the shape is wrong).
            if let Some(cache) = &cached_code
                && source.starts_with(cache.source.as_str())
                && repair_clean
            {
                self.code_failed = true;
            }
            if !self.code_failed {
                match CodePrefix::parse(parser, conversion, &source, mapped) {
                    CodeRead::Block(block, body_start, cache) => {
                        let read = code(*block, body_start);
                        self.code = cache.map(|cache| *cache);
                        return Some(read);
                    }
                    // A tail the repair rewrote is transient: what it
                    // fails for now may be valid once the constructs the
                    // repair closes are written. Only a failure in text
                    // read exactly as written is latched.
                    CodeRead::Mixed => self.code_failed |= repair_clean,
                    CodeRead::NoFence => {}
                }
            }
        }
        if !mapped && parser.plugins.is_empty() {
            let mut cached_table = self.table.take();
            if let Some(cache) = &mut cached_table
                && let Some(table) = cache.append(parser, conversion, &source)
            {
                self.table = cached_table;
                return Some(Read::Open(
                    if open {
                        vec![Block::Table(table)]
                    } else {
                        Vec::new()
                    },
                    Vec::new(),
                ));
            }
            if open && let Some((table, cache)) = TablePrefix::parse(parser, conversion, &source) {
                self.table = Some(cache);
                return Some(Read::Open(vec![Block::Table(table)], Vec::new()));
            }
            if open {
                let mut cached_list = self.list.take();
                if let Some(cache) = &mut cached_list
                    && let Some(list) = cache.append(parser, conversion, &source, unchanged)
                {
                    self.list = cached_list;
                    return Some(Read::Open(vec![list], Vec::new()));
                }
                if let Some((list, cache)) =
                    ListPrefix::parse(parser, conversion, &source, unchanged)
                {
                    self.list = Some(cache);
                    return Some(Read::Open(vec![list], Vec::new()));
                }
            }
        }
        let mut tree = tree(parser, source, first);
        let nodes = tree.root.children().map_or(&[][..], Vec::as_slice);
        if let Some((last, before)) = nodes.split_last() {
            // A definition in a block that is closed stays: so does the
            // need to read the whole text.
            self.whole = before.iter().any(defines);
            if self.whole || defines(last) {
                // A definition changes the blocks before the boundary too
                // (references to it resolve, footnotes are numbered): the
                // whole text is read, now and, from its start, next time.
                if !first {
                    self.reset();
                    return None;
                }
                // A read before the last one moves the boundary only.
                if !open {
                    return Some(Read::Whole(Parsed::default()));
                }
                // The tree is the whole text's, definitions included: it
                // is the document, with no second parse.
                let mut converter = Converter::new(
                    parser,
                    &tree.source,
                    std::slice::from_ref(&tree),
                    mapped,
                    conversion,
                );
                if !mapped
                    && let Some(read) = Edit::read(&mut converter, parser, &tree.source, nodes)
                {
                    let (document, edit) = read;
                    self.edit = Some(edit);
                    return Some(Read::Whole(document.into()));
                }
                let mut blocks = Vec::new();
                let mut rows = Vec::new();
                converter.blocks_with_rows(nodes, &mut blocks, mapped.then_some(&mut rows));
                let (footnotes, ranges) = converter.footnotes();
                if mapped && !footnotes.is_empty() {
                    rows.push(ranges);
                }
                return Some(Read::Whole(Parsed {
                    rows,
                    ..Document { blocks, footnotes }.into()
                }));
            }
        }
        // Front matter is the first lines up to its closing line: until
        // that arrives they are a rule and text.
        let matter = tail.strip_prefix('\u{feff}').unwrap_or(tail);
        let frontmatter = first
            && parser.options.frontmatter
            && (matter.starts_with("---") || matter.starts_with("+++"))
            && !matches!(nodes.first(), Some(Node::Yaml(_) | Node::Toml(_)));
        let boundary = if frontmatter {
            None
        } else {
            boundary(parser, tail, unchanged, &blanks, written.as_deref(), &tree)
        };
        let (at, to, count) = boundary.unwrap_or((0, 0, 0));
        let lines = tree.source[..to].bytes().filter(|&b| b == b'\n').count();

        // What a plugin reads is the whole text's: the tail's tree moved to
        // where the tail is in it (it starts a line, so columns stay).
        let converted = match whole {
            Some(whole) => {
                // The tail is repaired and rewritten as the end of the
                // whole text is (the module's documentation); a read before
                // the last one ends early, so only up to the boundary.
                debug_assert!(
                    if open {
                        whole[self.parsed..] == *tree.source
                    } else {
                        whole[self.parsed..].starts_with(&tree.source[..to])
                    },
                    "a tail is parsed as the whole text is"
                );
                shift(&mut tree.root, self.parsed, self.lines);
                whole
            }
            None => {
                debug_assert!(
                    parser.plugins.is_empty() || self.end == 0,
                    "plugins read a tail in the whole text"
                );
                &tree.source
            }
        };
        let nodes = tree.root.children().map_or(&[][..], Vec::as_slice);
        let mut converter = Converter::new(
            parser,
            converted,
            std::slice::from_ref(&tree),
            mapped,
            conversion,
        );
        converter.slugger = std::mem::take(&mut self.slugger);
        let mut done = Vec::new();
        converter.blocks_with_rows(&nodes[..count], &mut done, mapped.then_some(&mut self.rows));
        let mut after = Vec::new();
        let mut rows = Vec::new();
        if open {
            converter.slugger.mark();
            converter.blocks_with_rows(&nodes[count..], &mut after, mapped.then_some(&mut rows));
            converter.slugger.rewind();
        }
        if open
            && !mapped
            && parser.plugins.is_empty()
            && let [Block::Table(table)] = after.as_slice()
        {
            self.table = TablePrefix::from_read(&tree.source[to..], table);
        }
        self.slugger = std::mem::take(&mut converter.slugger);

        if at != 0 {
            self.code = None;
            self.code_failed = false;
        }
        self.end += at;
        self.parsed += to;
        self.lines += lines;
        self.blocks.extend(done.into_iter().map(SharedBlock::new));
        Some(Read::Open(after, rows))
    }
}

/// A text read whole because it defines a link or a footnote, kept so that
/// a text that changes a part of it (an edit, or more text at the end) is
/// read only around what changed: the top-level blocks from the paragraph
/// before the change to the paragraph after it, with the document's
/// definitions after them, as a part a container cut apart is read
/// (`super::parse_whole_in`). The blocks around them stay when what they
/// depend on did not change: the region defines nothing, before or after
/// the change, its headings have the same texts (the anchors of the
/// headings after it; a region that reaches the end has none after it, so
/// its headings may be new, unless the footnotes have headings, which are
/// slugged after every block's) and it refers to the same footnotes in the
/// same order (their numbers). Otherwise the text is read whole, as before.
struct Edit {
    /// The text as parsed (`super::prepare`).
    source: String,
    /// Its top-level nodes, in order.
    spans: Vec<Span>,
    blocks: Vec<SharedBlock>,
    footnotes: Vec<Footnote>,
    /// The source of its definitions, each followed by a blank line, and
    /// how many there are.
    definitions: String,
    defined: usize,
    /// Whether every definition in `definitions` is a link reference
    /// definition (no footnote definitions, which are containers).
    only_link_defs: bool,
    /// The texts of its headings and the identifiers of the footnotes its
    /// blocks refer to, in order (`super::Trace`).
    headings: Vec<String>,
    notes: Vec<String>,
    /// The footnotes' identifiers in the order of their first reference.
    order: Vec<String>,
    /// Whether its footnotes have headings: slugged after every block's,
    /// their anchors change with a heading added anywhere.
    noted_headings: bool,
}

/// A top-level node of an [`Edit`]'s text: where it is, and how many blocks,
/// headings and footnote references there are up to its end.
#[derive(Clone, Copy)]
struct Span {
    start: usize,
    end: usize,
    blocks: usize,
    headings: usize,
    notes: usize,
    clean_after: bool,
    defines: bool,
}

impl Edit {
    /// The document of the whole text `source`, its top-level `nodes`
    /// converted one at a time to know where each block comes from, and
    /// what an edit needs of it. `None` (nothing converted) when an edit
    /// could not keep its blocks: an HTML block may pair with another, a
    /// definition is not of the top level.
    fn read<'a>(
        converter: &mut Converter<'a>,
        parser: &Parser,
        source: &'a str,
        nodes: &'a [Node],
    ) -> Option<(Document, Edit)> {
        if !parser.plugins.is_empty() {
            return None;
        }
        let mut definitions = String::new();
        let mut defined = 0;
        let mut only_link_defs = true;
        let mut positions = Vec::with_capacity(nodes.len());
        for node in nodes {
            let p = node.position()?;
            positions.push((p.start.offset, p.end.offset));
            match node {
                Node::Html(_) => return None,
                Node::Definition(_) | Node::FootnoteDefinition(_) => {
                    if matches!(node, Node::FootnoteDefinition(_)) {
                        only_link_defs = false;
                    }
                    let p = node.position()?;
                    definitions.push_str(source.get(p.start.offset..p.end.offset)?);
                    definitions.push_str("\n\n");
                    defined += 1;
                }
                _ if defines(node) => return None,
                _ => {}
            }
        }
        converter.trace = Some(super::Trace::default());
        let clean = clean_boundaries(nodes, source);
        let mut blocks = Vec::new();
        let mut spans = Vec::with_capacity(nodes.len());
        for (i, (node, &(start, end))) in nodes.iter().zip(&positions).enumerate() {
            converter.blocks_into(std::slice::from_ref(node), &mut blocks);
            let (headings, notes) = traced(converter);
            spans.push(Span {
                start,
                end,
                blocks: blocks.len(),
                headings,
                notes,
                clean_after: clean[i + 1],
                defines: matches!(node, Node::Definition(_) | Node::FootnoteDefinition(_)),
            });
        }
        let trace = converter.trace.take().unwrap_or_default();
        let order = converter
            .footnote_order
            .iter()
            .map(|id| (*id).to_owned())
            .collect();
        // The footnotes' headings are slugged after every block's
        // (`Edit::apply`).
        converter.trace = Some(super::Trace::default());
        let (footnotes, _) = converter.footnotes();
        let noted_headings = converter
            .trace
            .take()
            .is_some_and(|trace| !trace.headings.is_empty());
        let edit = Edit {
            source: source.to_owned(),
            spans,
            blocks: blocks.iter().cloned().map(SharedBlock::new).collect(),
            footnotes: footnotes.clone(),
            definitions,
            defined,
            only_link_defs,
            headings: trace.headings,
            notes: trace.notes.into_iter().map(str::to_owned).collect(),
            order,
            noted_headings,
        };
        Some((Document { blocks, footnotes }, edit))
    }

    /// `text` (its line endings `\n`), which replaces this edit's text, read
    /// around what changed, and what the next edit needs. `None` when it is
    /// to be read whole (the type's documentation).
    fn apply(
        &self,
        parser: &Parser,
        conversion: ConversionId,
        text: &str,
    ) -> Option<(Parsed, Edit)> {
        if self.definitions.is_empty() {
            return None;
        }
        let new = super::prepare(parser, super::Source::original(text));
        let old = self.source.as_str();
        let (old_bytes, new_bytes) = (old.as_bytes(), new.as_bytes());
        let common = old_bytes.len().min(new_bytes.len());
        let before = old_bytes
            .iter()
            .zip(new_bytes)
            .take_while(|(a, b)| a == b)
            .count();
        let after = old_bytes
            .iter()
            .rev()
            .zip(new_bytes.iter().rev())
            .take(common - before)
            .take_while(|(a, b)| a == b)
            .count();
        let changed = old.len() - after;
        let spans = &self.spans;

        // The region starts at the line of a node after a clean block and a
        // blank line (or at the start), at or before the first change; it
        // ends at the line of a node after a clean block and a blank line (or
        // at the end), past the last change.
        let starts = |i: usize| {
            i == 0
                || spans[i - 1].clean_after
                    && blank_gap(&old[spans[i - 1].end..line_start(old, spans[i].start)])
        };
        let mut first = spans
            .partition_point(|s| line_start(old, s.start) <= before)
            .saturating_sub(1);
        while first > 0 && !starts(first) {
            first -= 1;
        }
        let mut last = spans
            .partition_point(|s| line_start(old, s.start) < changed)
            .max(first);
        while last < spans.len() && !starts(last) {
            last += 1;
        }
        let at = if first == 0 {
            0
        } else {
            line_start(old, spans[first].start)
        };
        let (old_end, new_end) = match spans.get(last) {
            Some(span) => {
                let end = line_start(old, span.start);
                (end, end + new.len() - old.len())
            }
            None => (old.len(), new.len()),
        };
        if old_end < changed || spans[first..last].iter().any(|s| s.defines) {
            return None;
        }

        // The region read with the document's definitions. When appending at
        // the end of a document whose definitions are link references only
        // (never container footnote definitions), placing them before the tail
        // keeps an unclosed fenced code block at EOF from swallowing them.
        let prepend_defs = self.only_link_defs && last == spans.len() && at > 0;
        let (region, prefix_len, defined_at) = if prepend_defs {
            let prefix_len = self.definitions.len();
            let mut region = String::with_capacity(prefix_len + (new_end - at));
            region.push_str(&self.definitions);
            region.push_str(&new[at..new_end]);
            (region, prefix_len, 0)
        } else {
            let mut region = new[at..new_end].to_owned();
            if last == spans.len() && !region.ends_with("\n\n") {
                region.push_str(if region.ends_with('\n') { "\n" } else { "\n\n" });
            }
            let defined_at = region.len();
            region.push_str(&self.definitions);
            (region, 0, defined_at)
        };
        let tree = tree(parser, super::Source::original(&region), at == 0);
        let nodes = tree.root.children().map_or(&[][..], Vec::as_slice);
        let (inside, defined) = if prepend_defs {
            if nodes.len() < self.defined {
                return None;
            }
            let (defined, inside) = nodes.split_at(self.defined);
            if !defined.iter().all(|n| {
                matches!(n, Node::Definition(_))
                    && n.position().is_some_and(|p| p.end.offset <= prefix_len)
            }) || inside.iter().any(|n| {
                matches!(n, Node::Html(_))
                    || defines(n)
                    || n.position().is_none_or(|p| p.start.offset < prefix_len)
            }) {
                return None;
            }
            (inside, defined)
        } else {
            let count = nodes
                .iter()
                .take_while(|n| n.position().is_some_and(|p| p.start.offset < defined_at))
                .count();
            let (inside, defined) = nodes.split_at(count);
            if defined.len() != self.defined
                || !defined
                    .iter()
                    .all(|n| matches!(n, Node::Definition(_) | Node::FootnoteDefinition(_)))
                || inside.iter().any(|n| {
                    matches!(n, Node::Html(_))
                        || defines(n)
                        || n.position().is_none_or(|p| p.end.offset > defined_at)
                })
            {
                return None;
            }
            (inside, defined)
        };
        let _ = defined;
        let inside_clean = clean_boundaries(inside, &region);
        // Before the blocks kept after it, the region ends in a clean block
        // and a blank line, as the text it replaces did.
        if last < spans.len() {
            let end = inside.last()?;
            let gap = &region[end.position()?.end.offset..defined_at];
            if !inside_clean[inside.len()] || !blank_gap(gap) {
                return None;
            }
        }

        // Its blocks, read with the anchors and footnote numbers of the
        // blocks before it.
        let kept = |i: usize, f: fn(&Span) -> usize| if i == 0 { 0 } else { f(&spans[i - 1]) };
        let headings = kept(first, |s| s.headings)..kept(last, |s| s.headings);
        let notes = kept(first, |s| s.notes)..kept(last, |s| s.notes);
        let blocks = kept(first, |s| s.blocks)..kept(last, |s| s.blocks);
        let mut converter = Converter::new(
            parser,
            &tree.source,
            std::slice::from_ref(&tree),
            false,
            conversion,
        );
        for heading in &self.headings[..headings.start] {
            converter.slugger.slug(heading);
        }
        for (i, id) in self.order.iter().enumerate() {
            converter.footnote_order.push(id.as_str());
            converter.footnote_index.insert(id.as_str(), i as u32 + 1);
        }
        converter.trace = Some(super::Trace::default());
        let mut read = Vec::new();
        let mut region_spans = Vec::with_capacity(inside.len());
        for (i, node) in inside.iter().enumerate() {
            converter.blocks_into(std::slice::from_ref(node), &mut read);
            let (h, n) = traced(&converter);
            let p = node.position()?;
            region_spans.push(Span {
                start: at + p.start.offset - prefix_len,
                end: at + p.end.offset - prefix_len,
                blocks: blocks.start + read.len(),
                headings: headings.start + h,
                notes: notes.start + n,
                clean_after: inside_clean[i + 1],
                defines: false,
            });
        }
        let trace = converter.trace.take().unwrap_or_default();
        // A region that reaches the end (more text at the end) has no blocks
        // after it whose anchors its headings would change: they may be
        // new, unless the footnotes, slugged after every block, have some.
        let new_headings = last == spans.len() && !self.noted_headings;
        if (!new_headings && trace.headings[..] != self.headings[headings.clone()])
            || !trace
                .notes
                .iter()
                .copied()
                .eq(self.notes[notes].iter().map(String::as_str))
        {
            return None;
        }

        let shift = |n: usize| n + new.len() - old.len();
        let moved = blocks.end;
        let read_len = read.len();
        let mut next_blocks = Vec::with_capacity(self.blocks.len() + read_len - blocks.len());
        next_blocks.extend(self.blocks[..blocks.start].iter().cloned());
        next_blocks.extend(read.into_iter().map(SharedBlock::new));
        next_blocks.extend(self.blocks[moved..].iter().cloned());
        let mut next_spans = Vec::with_capacity(first + region_spans.len() + spans.len() - last);
        next_spans.extend_from_slice(&spans[..first]);
        next_spans.extend(region_spans);
        next_spans.extend(spans[last..].iter().map(|s| Span {
            start: shift(s.start),
            end: shift(s.end),
            blocks: s.blocks - moved + blocks.start + read_len,
            ..*s
        }));
        let parsed = Parsed {
            blocks: next_blocks.clone(),
            footnotes: self.footnotes.clone(),
            rows: Vec::new(),
        };
        let next_headings = if new_headings {
            let mut kept = self.headings[..headings.start].to_vec();
            kept.extend(trace.headings);
            kept
        } else {
            self.headings.clone()
        };
        let next = Edit {
            source: (&*new).to_owned(),
            spans: next_spans,
            blocks: next_blocks,
            footnotes: self.footnotes.clone(),
            definitions: self.definitions.clone(),
            defined: self.defined,
            only_link_defs: self.only_link_defs,
            headings: next_headings,
            notes: self.notes.clone(),
            order: self.order.clone(),
            noted_headings: self.noted_headings,
        };
        Some((parsed, next))
    }
}

/// How many headings and footnote references `converter` traced so far.
fn traced(converter: &Converter<'_>) -> (usize, usize) {
    converter
        .trace
        .as_ref()
        .map_or((0, 0), |t| (t.headings.len(), t.notes.len()))
}

/// Whether `gap`, between two blocks, is blank and holds a blank line.
fn blank_gap(gap: &str) -> bool {
    gap.bytes().all(|b| matches!(b, b' ' | b'\t' | b'\n')) && gap.matches('\n').count() >= 2
}

/// Where the line of `at` starts in `text`.
fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |i| i + 1)
}

/// Whether `node` (a `Node::Code`) starts with a backtick or tilde fence
/// (0..=3 leading spaces), as opposed to an indented code block.
fn is_fenced_code(node: &Node, source: &str) -> bool {
    let Some(pos) = node.position() else {
        return false;
    };
    let Some(slice) = source.get(pos.start.offset..pos.end.offset) else {
        return false;
    };
    FenceOpen::read(slice).is_some()
}

/// Whether `node` contains a `Blockquote` at any depth.
fn has_blockquote(node: &Node) -> bool {
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        if matches!(n, Node::Blockquote(_)) {
            return true;
        }
        stack.extend(n.children().into_iter().flatten());
    }
    false
}

/// For each block count `0..=nodes.len()`, whether `markdown-rs` is back in
/// its clean start-of-document state after `nodes[..count]` and a blank line.
///
/// A `Blockquote` (or container holding one) can leave `markdown-rs` carrying
/// lazy-container state across later headings, fenced code, and rules until a
/// top-level `Paragraph` closes it and ends at a blank line. A `List` leaves
/// only the line immediately closing it lazy, so the boundary cannot sit right
/// after the list itself, while a clean non-container block (heading, closed
/// fenced code, table, rule, display math, frontmatter) after it restores a
/// valid split point once no blockquote state is dirty.
fn clean_boundaries(nodes: &[Node], source: &str) -> Vec<bool> {
    let mut clean = vec![false; nodes.len() + 1];
    clean[0] = true;
    let mut quote_dirty = false;
    for (i, node) in nodes.iter().enumerate() {
        match node {
            Node::Paragraph(_) => {
                quote_dirty = false;
                clean[i + 1] = true;
            }
            Node::Heading(_)
            | Node::ThematicBreak(_)
            | Node::Math(_)
            | Node::Table(_)
            | Node::Yaml(_)
            | Node::Toml(_) => {
                clean[i + 1] = !quote_dirty;
            }
            Node::Code(_) => {
                clean[i + 1] = !quote_dirty && is_fenced_code(node, source);
            }
            Node::Blockquote(_) | Node::FootnoteDefinition(_) => {
                quote_dirty = true;
                clean[i + 1] = false;
            }
            Node::List(_) => {
                if has_blockquote(node) {
                    quote_dirty = true;
                }
                clean[i + 1] = false;
            }
            _ => {
                clean[i + 1] = false;
            }
        }
    }
    clean
}

/// The last line of `tail` a boundary can move to (the module's
/// documentation): its offset in `tail` and in the tail as parsed, and how
/// many of the tree's blocks are before it.
fn boundary(
    parser: &Parser,
    tail: &str,
    unchanged: usize,
    blanks: &[usize],
    written: Option<&[(usize, usize)]>,
    tree: &Tree,
) -> Option<(usize, usize, usize)> {
    let nodes = tree.root.children()?;
    let splits = splits(parser, nodes);
    let clean = clean_boundaries(nodes, &tree.source);
    blanks.iter().rev().find_map(|&at| {
        // The line before is blank as written, not only a quote's or an
        // item's marker (which the scans read as blank).
        let before = &tail[..at.checked_sub(1)?];
        let blank = &before[before.rfind('\n').map_or(0, |i| i + 1)..];
        // The line has ended, shows text, and is as written. It does not
        // start with a byte-order mark: `markdown-rs` ignores one at the
        // start of what it parses, so cutting there would change the line.
        let end = at + tail[at..].find('\n')?;
        let line = &tail[at..end];
        if !is_blank_line(blank)
            || is_blank_line(line)
            || line.starts_with('\u{feff}')
            || end >= unchanged
        {
            return None;
        }
        // Where the line is in the text as parsed.
        let to = match written {
            Some(written) => {
                let i = written.binary_search_by_key(&at, |&(at, _)| at).ok()?;
                written[i].1
            }
            None => at,
        };
        // A block starts on the line, the blocks before it ended.
        let count = nodes.partition_point(|n| n.position().is_some_and(|p| p.start.offset < to));
        let start = nodes.get(count)?.position()?.start.offset;
        // The parser is back in the state it starts a text in after
        // `nodes[..count]` and the blank line (`clean_boundaries`).
        let ended = match count.checked_sub(1) {
            Some(last) => nodes[last].position()?.end.offset <= to && clean[count],
            None => true,
        };
        let on_line = !tree.source.get(to..start)?.contains('\n');
        (ended && on_line && splits[count]).then_some((at, to, count))
    })
}

/// Whether a line of `source` (a tail: it starts outside code) looks like
/// a definition of a link or a footnote: outside fenced code, at the start
/// of a block, a label and a colon (`[docs]:`, `[^a]:`), and after a
/// link's a destination with nothing but a title behind it.
///
/// A guess, to save reading a tail whose tree would be dropped. The tree
/// alone says whether there is a definition ([`defines`]): a wrong guess
/// costs time, never a block. It is narrow on purpose: `]:` is all over
/// code and prose (`if seen[key]:`, `[12:00]: build started`), and a guess
/// that took those would read every such reply whole.
fn may_define(source: &str) -> bool {
    if !source.contains("]:") {
        return false;
    }
    // The fence of the code a line is in: its character and length.
    let mut fence: Option<(u8, usize)> = None;
    // Whether a block can start on the line: the first line, one after a
    // blank line, after code, a heading or a rule (a definition does not
    // interrupt a paragraph).
    let mut starts = true;
    // How many quotes the line before is in: a quote interrupts.
    let mut quotes = 0;
    let mut at = 0;
    while at < source.len() {
        let end = source[at..].find('\n').map_or(source.len(), |i| at + i);
        let line = &source[at..end];
        let next = end + 1;
        // The markers of the quotes and items the line is in.
        let mut rest = line;
        let mut item = false;
        let mut depth = 0;
        loop {
            rest = rest.trim_start_matches([' ', '\t']);
            if let Some(quoted) = rest.strip_prefix('>') {
                rest = quoted;
                depth += 1;
            } else if fence.is_none()
                && let Some(marked) = list_marker(rest)
            {
                rest = marked;
                item = true;
            } else {
                break;
            }
        }
        let bytes = rest.as_bytes();
        let run = match bytes.first() {
            Some(&c @ (b'`' | b'~')) => {
                let n = bytes.iter().take_while(|&&b| b == c).count();
                // A backtick in what follows makes it a code span.
                (n >= 3 && (c == b'~' || fence.is_some() || !rest[n..].contains('`')))
                    .then_some((c, n))
            }
            _ => None,
        };
        match (fence, run) {
            (Some((c, n)), Some((d, m))) if c == d && m >= n && rest[m..].trim().is_empty() => {
                fence = None;
                starts = true;
            }
            (Some(_), _) => {}
            (None, Some(open)) => fence = Some(open),
            (None, None) => {
                if rest.trim().is_empty() {
                    starts = true;
                } else {
                    // A footnote's definition holds blocks, as an item
                    // does: it interrupts a paragraph, a link's does not.
                    let defined = (starts || item || depth > quotes || rest.starts_with("[^"))
                        && rest.starts_with('[')
                        && labelled(&source[end - rest.len()..]);
                    if defined {
                        return true;
                    }
                    // A heading, or a rule or a heading's underline.
                    let text = rest.trim();
                    starts = text.starts_with('#')
                        || ['-', '=', '*', '_']
                            .iter()
                            .any(|&c| text.chars().all(|d| d == c || d == ' '));
                }
            }
        }
        quotes = depth;
        at = next;
    }
    false
}

/// The end of the first line from `from` on that follows a blank line
/// (spaces and tabs at most), counted in bytes (`\n` is never inside a
/// character); `None` when there is none or it has not ended.
fn after_blank(text: &str, from: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let line_end = |at: usize| {
        bytes
            .get(at..)?
            .iter()
            .position(|&b| b == b'\n')
            .map(|i| at + i)
    };
    let mut at = from;
    loop {
        let start = line_end(at)? + 1;
        let blank = bytes[start..]
            .iter()
            .take_while(|&&b| b == b' ' || b == b'\t')
            .count();
        if bytes.get(start + blank) == Some(&b'\n') {
            return line_end(start + blank + 1).map(|end| end + 1);
        }
        at = start;
    }
}

/// Whether a pipe table starting with its header ending at `at` is still
/// open at `before` (or at the end of the text). This is only a probe shape:
/// the strict reader and markdown-rs make the real decision later.
fn table_reaches(text: &str, at: usize, before: usize) -> bool {
    let mut at = at;
    while at < before && at < text.len() {
        let end = text[at..].find('\n').map_or(text.len(), |i| at + i);
        let line = &text[at..end];
        if is_blank_line(line) || !line.starts_with('|') {
            return false;
        }
        at = (end + 1).min(text.len());
    }
    true
}

/// The end of the first line of what looks like a pipe table or a strict
/// fenced code block, found after a blank line no further than `before`;
/// `None` for the ordinary blocks the exponential scan alone reads. This is
/// a cheap syntactic probe only: the Markdown parse still decides what the
/// lines are, and the strict readers decide whether they can be kept.
fn block_probe(text: &str, from: usize, before: usize) -> Option<usize> {
    let mut fence: Option<(FenceOpen, usize)> = None;
    let mut blank_before = true;
    let mut at = from;
    while at < text.len() && at < before {
        let end = text[at..].find('\n').map_or(text.len(), |i| at + i);
        let line = &text[at..end];
        let next = (end + 1).min(text.len());
        // Lines are read in order, tracking whether a fence is open: a
        // fence may start the text or interrupt a paragraph, so it is seen
        // whatever is before it, and its content lines and closing fence
        // are the fence state's to read — a closing fence on a blank line
        // never reads as a new opening one.
        let in_fence = fence.is_some();
        if let Some((open, opener_next)) = fence.take() {
            if fence_closes(line, open.marker, open.len) {
                at = next;
                continue;
            }
            fence = Some((open, opener_next));
        }
        if is_blank_line(line) {
            blank_before = true;
            at = next;
            continue;
        }
        if !in_fence && let Some(open) = FenceOpen::read(line) {
            fence = Some((open, next));
            blank_before = false;
            at = next;
            continue;
        }
        // A table candidate is checked even inside a fence that has not
        // closed yet: the fence is only a guess (the scan cannot tell a
        // fence indented into a list item, or its closing fence read as an
        // opening one, from the real thing), while a table reaching the
        // step is exact. A real fence's content rarely shapes a table —
        // and a wrong guess costs only the checkpoint, never the parse.
        if blank_before
            && line.starts_with('|')
            && end < text.len()
            && let Some(rule_end) = text[end + 1..].find('\n').map(|i| end + 1 + i)
        {
            let rule = &text[end + 1..rule_end];
            if rule.contains('-')
                && rule
                    .trim()
                    .bytes()
                    .all(|b| matches!(b, b'|' | b':' | b'-' | b' ' | b'\t'))
                && table_reaches(text, end + 1, before)
            {
                return Some(end + 1);
            }
        }
        blank_before = false;
        at = next;
    }
    // Still inside a fence when the step is reached: the fence is the
    // large block the probe was for, read from its opening line's end.
    fence.map(|(_, opener_next)| opener_next)
}

/// `line` after the marker of a list item it starts with, if any.
fn list_marker(line: &str) -> Option<&str> {
    let bytes = line.as_bytes();
    let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
    let marker = match bytes.get(digits)? {
        b'-' | b'*' | b'+' if digits == 0 => 1,
        b'.' | b')' if (1..=9).contains(&digits) => digits + 1,
        _ => return None,
    };
    matches!(bytes.get(marker), Some(b' ' | b'\t')).then(|| &line[marker + 1..])
}

/// Whether `text`, which starts with `[`, starts with a label and a colon
/// that may be a definition's: a footnote's, or a link's with a
/// destination and at most a title after it on the line.
fn labelled(text: &str) -> bool {
    let bytes = text.as_bytes();
    // A label is 999 characters at most and holds no blank line.
    let mut i = 1;
    let close = loop {
        match bytes.get(i) {
            Some(b'\\') => i += 1,
            Some(b']') => break i,
            Some(b'[') | None => return false,
            Some(b'\n') if bytes.get(i + 1) == Some(&b'\n') => return false,
            _ => {}
        }
        i += 1;
        if i > 1000 {
            return false;
        }
    };
    if bytes.get(close + 1) != Some(&b':') || text[1..close].trim().is_empty() {
        return false;
    }
    if bytes[1] == b'^' {
        return true;
    }
    // The destination, which may be on the next line (after its markers).
    let after = text[close + 2..].trim_start_matches([' ', '\t']);
    let after = match after.strip_prefix('\n') {
        Some(line) => line.trim_start_matches([' ', '\t', '>']),
        None => after,
    };
    if after.starts_with('<') {
        return true;
    }
    let destination = after.find([' ', '\t', '\n']).unwrap_or(after.len());
    if destination == 0 {
        return false;
    }
    // After it the line ends, or a title starts.
    let behind = after[destination..].trim_start_matches([' ', '\t']);
    matches!(
        behind.as_bytes().first(),
        None | Some(b'\n' | b'"' | b'\'' | b'(')
    )
}

/// The positions in `node` moved `offset` bytes and `lines` lines on.
fn shift(node: &mut Node, offset: usize, lines: usize) {
    if offset == 0 && lines == 0 {
        return;
    }
    let mut stack = vec![node];
    while let Some(node) = stack.pop() {
        if let Some(position) = node.position_mut() {
            for point in [&mut position.start, &mut position.end] {
                point.offset += offset;
                point.line += lines;
            }
        }
        if let Some(children) = node.children_mut() {
            stack.extend(children.iter_mut());
        }
    }
}

/// Whether a definition of a link or a footnote is in `node`.
fn defines(node: &Node) -> bool {
    let mut stack = vec![node];
    while let Some(node) = stack.pop() {
        if matches!(node, Node::Definition(_) | Node::FootnoteDefinition(_)) {
            return true;
        }
        stack.extend(node.children().into_iter().flatten());
    }
    false
}

/// For each count of the first of `nodes` (blocks of the top level), whether
/// reading them alone gives the blocks that reading all of `nodes` starts
/// with, whatever nodes come after: no HTML element is open after them. An
/// element opened by a tag on lines of its own is closed by a later tag
/// (`Converter::html_element`), and holds the nodes between them.
fn splits(parser: &Parser, nodes: &[Node]) -> Vec<bool> {
    let mut splits = vec![false; nodes.len() + 1];
    // The first count after every element opened so far.
    let mut closed = 0;
    for (i, node) in nodes.iter().enumerate() {
        splits[i] = i >= closed;
        if parser.options.html
            && let Node::Html(html) = node
            && let Some(name) = unclosed_element(&html.value).filter(|n| is_element(parser, n))
        {
            match matching_close(nodes, i, name) {
                Some(close) => closed = closed.max(close + 1),
                // Its closing tag may still come: nothing after is final.
                None => return splits,
            }
        }
    }
    splits[nodes.len()] = nodes.len() >= closed;
    splits
}

#[cfg(test)]
mod tests {
    use super::{super::parse_whole, *};
    use crate::text_view::{
        CustomNode, Inline, MarkdownExtension, MarkdownOptions, MarkdownPlugin, ParseContext, mdast,
    };

    /// `text` as a view is given it.
    fn shared(text: &str) -> SharedString {
        text.to_owned().into()
    }

    fn parser(streaming: bool) -> Parser {
        Parser::new().options(MarkdownOptions {
            streaming,
            ..MarkdownOptions::default()
        })
    }

    #[test]
    fn mapped_stream_matches_fresh_source_coordinates() {
        let parser = Parser::new().options(MarkdownOptions {
            streaming: true,
            preserve_line_breaks: true,
            ..Default::default()
        });
        for source in [
            "Start with **bold** &amp; 😀.\n\nRepeated text.\n\nRepeated text.\n\nA [link](https://example.org) and **the tail**.",
            "Intro with **bold**.\n\n```rust title=main.rs\n  let 你好 = \"👩🏽‍💻\";\n\tprintln!(\"done\");\n\n```\n\nText after the fence.",
            "Intro with **bold**.\n\n    indented\n\n   ```rust\n   code\n   ```",
            "First [link][target].\n\nSecond paragraph.\n\nThird paragraph.\n\n[target]: https://example.org\n",
            "First[^note].\n\nSecond paragraph.\n\nThird paragraph.\n\n[^note]: Note &amp; text.\n",
            "Intro.\r\n\r\n**中🙂**\r\n\r\n```txt\r\nx\r\n```",
        ] {
            let parser = if let Some(offset) = source.find("Second paragraph.") {
                parser.clone().extension(MarkdownExtension {
                    name: "citation".into(),
                    after_byte: Some((offset + "Second".len()) as u32),
                    ..Default::default()
                })
            } else {
                parser.clone()
            };
            let mut stream = Incremental::default();
            for end in source.char_indices().map(|(i, _)| i).chain([source.len()]) {
                let prefix = &source[..end];
                assert_eq!(
                    stream.project(&parser, &shared(prefix)),
                    parser.markdown_projection(prefix),
                    "while reading {prefix:?}"
                );
            }
        }

        let mut stream = Incremental::default();
        let opening = "Intro paragraph.\n\n```rust\nlet x = 1;\n";
        let growing = format!("{opening}let y = 2;\n");
        let closed = format!(
            "{growing}```\n\nFormula {} here.\n\nMore prose.\n\n{}\n\nUnclosed **bold\nnext",
            r"\(x\)", r"\[y\]"
        );
        for source in [opening, &growing, &closed] {
            assert_eq!(
                stream.project(&parser, &shared(source)),
                parser.markdown_projection(source),
            );
        }

        let mut source = "A paragraph with **mapped** text.\n\n".repeat(2 * STEP / 32 + 1);
        let cut = source.len();
        source.push_str("Last paragraph with a citation.");
        let parser = parser.extension(MarkdownExtension {
            name: "citation".into(),
            after_byte: Some((cut + "Last paragraph".len()) as u32),
            ..Default::default()
        });
        let mut stream = Incremental::default();
        for source in [&source[..cut], &source] {
            assert_eq!(
                stream.project(&parser, &shared(source)),
                parser.markdown_projection(source),
            );
        }
    }

    #[test]
    fn a_stream_reuses_settled_blocks_and_returns_an_owned_document() {
        let parser = parser(true);
        let mut stream = MarkdownStream::new(parser.clone());
        let first = "See https://example.org.\n\nA settled paragraph.\n\nLast paragraph\ngrowing";
        let mut document = stream.update(shared(first));
        assert_eq!(document, parser.markdown(first));
        assert_eq!(
            stream.state.boundary(),
            first.find("Last paragraph").unwrap()
        );
        let stable = stream.state.prefix.blocks[0].clone();
        let Block::Paragraph { content, .. } = &mut document.blocks[0] else {
            panic!("expected the settled paragraph");
        };
        content.clear();

        let next = format!("{first}!");
        assert_eq!(stream.update(next.clone()), parser.markdown(&next));
        assert!(Arc::ptr_eq(&stream.state.prefix.blocks[0].0, &stable.0));

        let edited = next.replace("settled", "edited");
        assert_eq!(stream.update(edited.clone()), parser.markdown(&edited));
    }

    #[test]
    fn a_stream_tracks_references_footnotes_rewrites_and_plugin_context() {
        for parser in [parser(true), parser(true).plugin(Where)] {
            let mut stream = MarkdownStream::new(parser.clone());
            for source in [
                "[guide][r] and [^n].\n\nNext\nline",
                "[guide][r] and [^n].\n\nNext\nline\n\n[r]: /one\n\n[^n]: Note",
                "[guide][r] and [^n].\n\nNext\nline\n\n[r]: /two\n\n[^n]: Edit",
                "[guide][r]",
                "One.\n\nTwo\nlines",
                "One.\n\nTwo\nlines now.",
                "",
            ] {
                assert_eq!(stream.update(source), parser.markdown(source));
            }
        }
    }

    /// `source` arriving `step` bytes at a time, checked against one full
    /// parse of every prefix (not the optimized public entry point).
    #[track_caller]
    fn grow_whole(parser: &Parser, source: &str, step: usize) -> Incremental {
        let mut incremental = Incremental::default();
        let mut end = 0;
        while end < source.len() {
            end = (end + step).min(source.len());
            while !source.is_char_boundary(end) {
                end += 1;
            }
            let text = &source[..end];
            assert_eq!(
                incremental.parse(parser, &shared(text)).document(),
                parse_whole(parser, text),
                "after {end} bytes of {} in steps of {step}: {text:?}",
                source.len()
            );
        }
        incremental
    }

    /// A strict pipe table whose rows exercise inline constructs, escaped
    /// pipes, missing and extra cells, references and CJK preprocessing.
    fn varied_pipe_table(rows: usize) -> String {
        let mut source = String::from("| Name | Detail | Notes |\n|:---|---:|---|\n");
        for n in 0..rows {
            match n % 8 {
                0 => source.push_str(&format!("| `code_{n}` | a \\| b | **bold {n}** |\n")),
                1 => source.push_str(&format!(
                    "| [missing_{n}] | [link](https://example.com/{n} \"title\") | `a\\|b` |\n"
                )),
                2 => source.push_str(&format!("| short {n} |\n")),
                3 => source.push_str(&format!("| extra {n} | cells | here | beyond |\n")),
                4 => source.push_str(&format!(
                    "| 中文 **重点：** | https://example.com。下一句{n} | &vert; |\n"
                )),
                5 => source.push_str(&format!("| <em>html</em> | [^{n}] | *emphasis {n}* |\n")),
                6 => source.push_str(&format!("| `raw | pipe` | x {n} | y |\n")),
                _ => source.push_str(&format!("|| empty {n} ||\n")),
            }
        }
        source
    }

    /// Lists that a stream grows item by item: every prefix, in steps that
    /// cut lines and markers anywhere, read as one parse reads it.
    #[test]
    fn growing_lists_match_whole_parses() {
        let items = |n: usize, item: &dyn Fn(usize) -> String| {
            let mut text = String::from("Intro.\n\n");
            for i in 0..n {
                text.push_str(&item(i));
            }
            text
        };
        let sources = [
            items(40, &|i| {
                format!("- `item_{i}`: calls `foo()` then **bar**\n")
            }),
            items(30, &|i| format!("{}. step {i} with *emphasis\n", i + 3)),
            items(30, &|i| format!("{}) step {i}\n", i + 1)),
            items(20, &|i| {
                format!("* a {i}\n  continued line {i}\n  - nested {i}\n    - deeper\n")
            }),
            items(20, &|i| {
                format!("+ [{}] task {i}\n", if i % 2 == 0 { " " } else { "x" })
            }),
            items(12, &|i| {
                format!("- code {i}\n  ```rust\n  let a = {i};\n  ```\n")
            }),
            items(12, &|i| {
                format!("- quote {i}\n  > quoted\n  > # head {i}\n")
            }),
            items(12, &|i| format!("- lazy {i}\ncontinues here\n")),
            items(12, &|i| format!("- spaced {i}\n\n")),
            items(12, &|i| {
                format!("- {i} https://example.com/{i} and www.example.org\n")
            }),
            items(12, &|i| format!("- 中文 **重点：**{i}，下一句\n")),
            items(12, &|i| format!("- a {i}\n* b {i}\n")),
            items(12, &|i| format!("- a {i}\n- - -\n- ---\n")),
            items(12, &|i| format!("- <div>html {i}\n  </div>\n- `open {i}\n")),
            items(12, &|i| format!("- a {i}\n-\n- b\n")),
            items(12, &|i| format!("- # heading {i}\n- text\n")),
            items(12, &|i| format!("- a\n  ---\n- a {i}\n  ===\n")),
            items(12, &|i| format!("- <h2>a</h2>\n- b {i}\n  > a\n  > ---\n")),
            String::from("# a\n\n") + &items(12, &|i| format!("- a\n  ---\n- b {i}\n")),
            items(12, &|i| format!("- $x_{i}$ math\n")),
            items(12, &|i| format!("- a {i}\n\tb\n")),
            items(12, &|i| format!("- [link {i}][r]\n")) + "\n[r]: /x\n",
            items(12, &|i| format!("- item {i}\n")) + "\nAfter the list.\n\n- again\n",
            items(12, &|i| format!("- item {i}\n")) + "```\ncode\n```\n",
            items(12, &|i| format!("- item {i}\n")) + "# Heading\n",
        ];
        for streaming in [true, false] {
            let p = parser(streaming);
            for source in &sources {
                for step in [1, 5, 23] {
                    grow_whole(&p, source, step);
                }
            }
        }
    }

    /// The parse of a 400-item list streamed 24 bytes at a time, its own
    /// cost alone: the mean of the first and the last tenth of the updates.
    /// `cargo test --release -p nsh-base --lib bench_list_stream_parse --
    /// --ignored --nocapture`.
    #[test]
    #[ignore]
    fn bench_list_stream_parse() {
        let p = parser(true);
        let mut source = String::from("Intro.\n\n");
        for n in 0..400 {
            source.push_str(&format!("- `item_{n}`: calls `foo()` then `bar()`\n"));
        }
        let mut read = Incremental::default();
        let mut times = Vec::new();
        let mut end = 0;
        while end < source.len() {
            end = (end + 24).min(source.len());
            let text = shared(&source[..end]);
            let start = std::time::Instant::now();
            std::hint::black_box(read.parse(&p, &text));
            times.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        let tenth = times.len() / 10;
        let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
        println!(
            "{} updates, total {:.1} ms, mean first/last tenth {:.3} / {:.3} ms",
            times.len(),
            times.iter().sum::<f64>(),
            mean(&times[..tenth]),
            mean(&times[times.len() - tenth..])
        );
    }

    /// A long tight list keeps the items a later item closed.
    #[test]
    fn growing_lists_keep_closed_items() {
        let p = parser(true);
        let shapes: [&dyn Fn(usize) -> String; 4] = [
            &|i| format!("- `item_{i}`: calls `foo()`\n"),
            &|i| format!("{}. step {i} at https://example.com/{i}\n", i + 1),
            &|i| format!("* a {i}\n  more\n  - nested {i}\n"),
            &|i| format!("- code {i}\n  ```\n  x\n  ```\n"),
        ];
        for item in shapes {
            let mut source = String::from("Intro.\n\n");
            for i in 0..50 {
                source.push_str(&item(i));
            }
            let read = grow_whole(&p, &source, 7);
            let kept = read.prefix.list.as_ref().map_or(0, |l| l.items.len());
            assert_eq!(kept, 49, "{source}");
        }
    }

    #[test]
    fn table_row_appends_match_fresh_parses() {
        let p = parser(true);
        for intro in ["", "Earlier **paragraph**.\n\n", "[doc]: /resolved\n\n"] {
            let mut read = Incremental::default();
            let mut text = format!("{intro}| Name | Detail |\n| :--- | ---: |\n| A | 123 |\n");
            for part in [
                "| 中",
                "文 | **宽",
                "度** |\n",
                "| [链接](https://example.org) | `a\\|b` |\n",
                "| [doc] | $$$ |\n",
                "| incomplete",
                " |\n",
                "\n[doc]: /new\n",
                "\n# Next",
            ] {
                let got = read.parse(&p, &shared(&text)).document();
                assert_eq!(got, parse_whole(&p, &text), "{text}");
                if intro.is_empty() && text.ends_with("| A | 123 |\n") {
                    assert!(read.prefix.table.is_some());
                }
                text.push_str(part);
            }
            assert_eq!(
                read.parse(&p, &shared(&text)).document(),
                parse_whole(&p, &text)
            );
            for replacement in ["| H |\n|---|\n| different |", "plain text"] {
                assert_eq!(
                    read.parse(&p, &shared(replacement)).document(),
                    parse_whole(&p, replacement)
                );
            }
        }
    }

    /// A table of more than one row chunk has the document of the full
    /// parse, byte for byte in its cells (through their owned inline nodes).
    #[test]
    fn chunked_pipe_tables_match_whole_parses() {
        let source = varied_pipe_table(TABLE_CHUNK_ROWS * 2 + 17);
        for streaming in [false, true] {
            let parser = parser(streaming);
            let mut read = Incremental::default();
            assert_eq!(
                read.parse(&parser, &shared(&source)).document(),
                parse_whole(&parser, &source),
                "streaming {streaming}"
            );
            assert!(read.prefix.table.is_some());
        }
    }

    /// A strict pipe table is checked against full reparses while it grows
    /// byte by byte and in larger chunks, including the starts of rows.
    #[test]
    fn streaming_pipe_tables_match_whole_parses() {
        let source = format!("Earlier **paragraph**.\n\n{}", varied_pipe_table(14));
        for streaming in [false, true] {
            let parser = parser(streaming);
            for step in [1, 7, 24] {
                let read = grow_whole(&parser, &source, step);
                assert!(read.prefix.table.is_some(), "streaming {streaming}");
                grow(&parser.clone().plugin(Where), &source, step);
            }
        }
    }

    /// A long strict table after prose is still a strict table: the first
    /// boundary before its header is enough for the row chunks, even when
    /// the table itself has no blank line for the usual boundary scan.
    #[test]
    fn long_pipe_tables_after_prose_use_row_chunks() {
        let source = table(2_000);
        let table_at = source.find('|').unwrap();
        for streaming in [false, true] {
            let parser = parser(streaming);
            let mut read = Incremental::default();
            assert_eq!(
                read.parse(&parser, &shared(&source)).document(),
                parse_whole(&parser, &source),
                "streaming {streaming}"
            );
            assert_eq!(read.boundary(), table_at, "streaming {streaming}");
            assert!(read.prefix.table.is_some(), "streaming {streaming}");
        }
    }

    /// A GFM delimiter need not start with a pipe. Such a table is not
    /// fragmented before the parser confirms it, but completed rows are
    /// cached once it has been confirmed.
    #[test]
    fn delimiter_without_leading_pipe_keeps_completed_rows() {
        let make = |rows: usize| {
            let mut source = String::from("| a | b |\n---|---\n");
            for n in 0..rows {
                source.push_str(&format!("| value_{n} | {n} |\n"));
            }
            source
        };
        assert!(
            TablePrefix::parse(&parser(false), ConversionId::next(), &make(1_000)).is_none(),
            "a delimiter without a leading pipe is outside the strict fragments"
        );
        for streaming in [false, true] {
            let parser = parser(streaming);
            let mut read = Incremental::default();
            let source = make(1_000);
            assert_eq!(
                read.parse(&parser, &shared(&source)).document(),
                parse_whole(&parser, &source),
                "streaming {streaming}"
            );
            let cached = read
                .prefix
                .table
                .as_ref()
                .expect("the confirmed table caches its completed rows");
            assert_eq!(cached.rows.len(), 1_000, "streaming {streaming}");
            let source = make(1_030);
            assert_eq!(
                read.parse(&parser, &shared(&source)).document(),
                parse_whole(&parser, &source),
                "streaming {streaming}"
            );
            let cached = read
                .prefix
                .table
                .as_ref()
                .expect("the checkpoint survives an append");
            assert_eq!(cached.rows.len(), 1_030, "streaming {streaming}");
        }
    }

    /// A fragment converted as a top-level block keeps the depth accounting
    /// of one parse: deeply nested emphasis in a cell is text, as in the
    /// whole document, not a link one level shallower.
    #[test]
    fn fragmented_tables_keep_top_level_depth() {
        let marks = "*".repeat(62);
        let source = format!("| a |\n|---|\n| {marks}[click](url){marks} |\n");
        for streaming in [false, true] {
            let parser = parser(streaming);
            let whole = parse_whole(&parser, &source);
            let mut read = Incremental::default();
            let document = read.parse(&parser, &shared(&source)).document();
            assert_eq!(document, whole, "streaming {streaming}");
        }
    }

    /// An entity can decode to the private characters inserted for CJK
    /// emphasis and URL ends. Since a fragment cannot tell those from the
    /// characters it inserted itself, such a table stays on the general
    /// parser instead of stitching cells with different text.
    #[test]
    fn private_entities_in_tables_fall_back() {
        for entity in [
            "&#xFDD0;",
            "&#XFDD0;",
            "&#x00fdd0;",
            "&#64976;",
            "&#064976;",
        ] {
            assert!(private_entity(entity), "{entity}");
        }
        for entity in ["&#xFDD0", "&#x110000;", "&#133;", "&#x85;"] {
            assert!(!private_entity(entity), "{entity}");
        }
        let mut source = String::from("| a | b |\n|---|---|\n| a&#xFDD0;b | x |\n");
        for n in 0..127 {
            source.push_str(&format!("| value_{n} | x |\n"));
        }
        source.push_str("| https://a.dev。后 | x |\n");
        for streaming in [false, true] {
            let parser = parser(streaming);
            let mut read = Incremental::default();
            assert_eq!(
                read.parse(&parser, &shared(&source)).document(),
                parse_whole(&parser, &source),
                "streaming {streaming}"
            );
            assert!(
                read.prefix.table.is_none(),
                "streaming {streaming}: the table must not be fragmented"
            );
        }
    }

    /// Valid GFM shapes outside the strict fast path (lazy rows, blocks
    /// after the table, nesting, definitions and math) fall back to the
    /// general parser. The document is the full parse's either way.
    #[test]
    fn pipe_table_fallbacks_match_whole_parses() {
        let base = varied_pipe_table(8);
        let indented = base.replacen('|', " |", 1);
        let mismatched = base.replacen("|:---|---:|---|", "|:---|", 1);
        let with_math = format!("{base}| math | $x^2$ | **fallback** |\n");
        let cases = [
            format!("{base}still a row without pipes\n"),
            format!("{base}\nAfter the table.\n"),
            format!("{base}\n# After the table\n"),
            format!("{base}\n[docs]: /guide\n\nAfter [docs].\n"),
            format!("> A quote.\n\n{base}"),
            format!("- an item\n\n{base}"),
            "> | a | b |\n> |---|---|\n> | 1 | 2 |\n".to_owned(),
            "- | a | b |\n  |---|---|\n  | 1 | 2 |\n".to_owned(),
            format!("<details>\n\n{base}\n</details>\n"),
            "[docs]: /guide\n\n| Name |\n|---|\n| [docs] |\n".to_owned(),
            indented,
            mismatched,
            with_math,
        ];
        for source in cases {
            for streaming in [false, true] {
                grow_whole(&parser(streaming), &source, 13);
            }
        }
    }

    /// Replacing the header, the delimiter or an old row is not an append:
    /// the checkpoint is dropped and the replacement is read as a whole.
    #[test]
    fn pipe_table_edits_match_whole_parses() {
        let original = varied_pipe_table(40);
        let replacements = [
            original.replacen("| Name |", "| Renamed |", 1),
            original.replacen("|:---|---:|---|", "|---|:---:|---|", 1),
            original.replacen("`code_8`", "`changed`", 1),
            original.replacen("| short 10 |", "| short 10 | edited |", 1),
            "plain text".to_owned(),
        ];
        for streaming in [false, true] {
            let parser = parser(streaming);
            let mut read = Incremental::default();
            assert_eq!(
                read.parse(&parser, &shared(&original)).document(),
                parse_whole(&parser, &original)
            );
            assert!(read.prefix.table.is_some());
            for replacement in &replacements {
                assert_eq!(
                    read.parse(&parser, &shared(replacement)).document(),
                    parse_whole(&parser, replacement),
                    "streaming {streaming}: {replacement:?}"
                );
                let appended = format!("{replacement}| after | edit | row |\n");
                assert_eq!(
                    read.parse(&parser, &shared(&appended)).document(),
                    parse_whole(&parser, &appended),
                    "streaming {streaming}: {appended:?}"
                );
            }
        }
    }

    /// Fenced code whose strict shape is unchanged while it grows is checked
    /// against full reparses byte by byte: backtick and tilde fences, nested
    /// shorter fences, opening indentation, blank lines, TeX-looking text and
    /// strings that only look like definitions inside the code.
    #[test]
    fn strict_fenced_code_matches_whole_parses() {
        let mut cases = vec![
            "```rust\nlet a = 1;\nif seen[key]:\n    pass\nlet t = \"\\(x\\) $wise\";\n```\n"
                .to_owned(),
            "~~~rs`x meta\nprint('x')\n```\nstill code\n~~~\n".to_owned(),
            "````rust\n```\nnested\n```\n````\n".to_owned(),
            "```math\nx^2 + y^2\n```\n".to_owned(),
            "```rust\nlet url = \"https://example.com。下一句\";\n// **涨幅：**5%\n```\n"
                .to_owned(),
            "```rust&amp;x meta&amp;y\na\n```\n".to_owned(),
            "```rust\n\na\n\n\n```\n".to_owned(),
            "```rust\nnever closed\nlet x = 1;\n".to_owned(),
            "```rust\nclose at eof\n```".to_owned(),
        ];
        for spaces in 0..=3 {
            let pad = " ".repeat(spaces);
            cases.push(format!(
                "{pad}```rust meta\n{pad}a\n{pad} b\n{pad}  c\n{pad}``` \t\n"
            ));
        }
        for source in cases {
            for streaming in [false, true] {
                let parser = parser(streaming);
                for step in [1, 7, 24] {
                    let read = grow_whole(&parser, &source, step);
                    assert!(
                        read.prefix.code.is_some(),
                        "streaming {streaming}, step {step}: the strict block did not checkpoint"
                    );
                }
                grow(&parser.clone().plugin(Where), &source, 7);
            }
        }
    }

    /// Appends through a partial closing fence: streaming repair holds the
    /// incomplete line back, then the same checkpoint reads the completed one.
    #[test]
    fn fenced_code_appends_match_fresh_parses() {
        for streaming in [false, true] {
            let parser = parser(streaming);
            let mut read = Incremental::default();
            let mut text = String::from("Earlier **paragraph**.\n\n```rust meta\n");
            for part in [
                "fn",
                " main() {}\n",
                "  indented\n",
                "`",
                "`",
                "`\n",
                "  \t\n",
            ] {
                assert_eq!(
                    read.parse(&parser, &shared(&text)).document(),
                    parse_whole(&parser, &text),
                    "streaming {streaming}: {text:?}"
                );
                text.push_str(part);
            }
            assert_eq!(
                read.parse(&parser, &shared(&text)).document(),
                parse_whole(&parser, &text),
                "streaming {streaming}: {text:?}"
            );
            assert!(read.prefix.code.is_some(), "streaming {streaming}");
        }
    }

    /// Opening indentation is zero to three spaces; a tab there expands too
    /// far, and a tab before a closing fence makes that line content. The
    /// strict reader is checked byte by byte through space indentation,
    /// longer closers, mismatched fences and closers whose trailing text or
    /// leading tab makes them content.
    #[test]
    fn fenced_code_indentation_and_closers_match_whole_parses() {
        let open_indents = ["", " ", "   "];
        let close_indents = ["", " ", "   "];
        for open in open_indents {
            for close in close_indents {
                let source = format!(
                    "{open}```rust meta\n{open}a\n{open} b\n    c\n{open}\n{open} \n{close}```` \t\n"
                );
                for streaming in [false, true] {
                    let read = grow_whole(&parser(streaming), &source, 7);
                    assert!(
                        read.prefix.code.is_some(),
                        "streaming {streaming}: {source:?} did not checkpoint"
                    );
                }
            }
        }
        let content_closers = [
            "```rust\na\n~~`\n```\n",
            "```rust\na\n`` too short? no, two\n```\n",
            "````rust\na\n```\n````\n",
            "```rust\na\n``` trailing\n```\n",
            "```rust\na\n```\u{a0}\n```\n",
            "```rust\na\n\t```\n```\n",
            "```rust\na\n \t```\n```\n",
            "~~~rust\na\n```\n~~~\n",
        ];
        for source in content_closers {
            for streaming in [false, true] {
                let read = grow_whole(&parser(streaming), source, 11);
                assert!(
                    read.prefix.code.is_some(),
                    "streaming {streaming}: {source:?} did not checkpoint"
                );
            }
        }
    }

    /// Valid Markdown outside the strict one-block shape falls back to the
    /// general parser: blocks and definitions after an early close, invalid
    /// backtick info strings, indentation past the fence limit and byte-order marks.
    /// CRLF is normalized before either reader sees it.
    #[test]
    fn fenced_code_fallbacks_match_whole_parses() {
        let cases = [
            "```rust\na\n```\nAfter **there**.\n",
            "```rust\na\n```\n\n# After there\n",
            "```rust\na\n```\n\n[docs]: /guide\n\nAfter [docs].\n",
            "```ru`st\na\n```\n",
            "```rust `meta`\na\n```\n",
            "\t```rust\na\n```\n",
            " \t```rust\na\n```\n",
            "  ```rust\n\ta\n```\n",
            "\u{feff}```rust\na\n```\n",
            "```rust\r\na\r\n b\r\n```\r\n",
            "```rust\na\n```\n\u{00a0}\n",
            "```\na\n```\u{a0}\n\\(x\\) **b\n```\n",
            "```\na\n```\u{3000}\n\\(x\\) **b\n```\n",
        ];
        for source in cases {
            for streaming in [false, true] {
                grow_whole(&parser(streaming), source, 13);
            }
        }
    }

    /// Private preprocessing characters and entities that decode to them are
    /// literal in code but ambiguous with characters the general pipeline
    /// inserts itself, so these blocks conservatively stay on that pipeline.
    #[test]
    fn private_markers_in_fenced_code_fall_back() {
        for marked in ["\u{fdd0}", "\u{85}", "&#xFDD0;", "\u{feff}"] {
            let source = format!("```rust\nlet marker = \"{marked}\";\n```\n");
            for streaming in [false, true] {
                let parser = parser(streaming);
                let mut read = Incremental::default();
                assert_eq!(
                    read.parse(&parser, &shared(&source)).document(),
                    parse_whole(&parser, &source),
                    "streaming {streaming}: {marked:?}"
                );
                assert!(
                    read.prefix.code.is_none(),
                    "streaming {streaming}: {marked:?} entered the strict checkpoint"
                );
            }
        }
    }

    /// A language extension, GitHub's `math` fence conversion and a plugin
    /// (which conservatively reads whole texts) all keep the full parse's
    /// document through the same growing source.
    #[test]
    fn fenced_code_extensions_and_plugins_match_whole_parses() {
        let source = "```chart {\"w\":1}\nbar 1 2\n```\n\n```math\nx^2\n```\n";
        let with = parser(true).extension(MarkdownExtension::language("chart", "chart"));
        for step in [1, 9] {
            grow_whole(&with, source, step);
            grow(&with.clone().plugin(Where), source, step);
        }
        let strict = "```chart {\"w\":1}\nbar 1 2\n```\n";
        let mut read = Incremental::default();
        assert_eq!(
            read.parse(&with, &shared(strict)).document(),
            parse_whole(&with, strict)
        );
        assert!(read.prefix.code.is_some());
    }

    /// Replacing the opener, an old content line or the closing fence is not
    /// an append: the checkpoint is dropped and the replacement is read as a
    /// whole. Appending after each replacement still matches a fresh parse.
    #[test]
    fn fenced_code_edits_match_whole_parses() {
        let with_intro = program(40);
        let original = with_intro[with_intro.find("```rust").unwrap()..].to_owned();
        let replacements = [
            original.replacen("```rust", "```python", 1),
            original.replacen("let value_8", "let changed", 1),
            original.replacen("Some(\"x\")", "Some(\"y\")", 1),
            original.replacen("```\n", "```\n\nAfter.\n", 1),
            "plain text".to_owned(),
        ];
        for streaming in [false, true] {
            let parser = parser(streaming);
            let mut read = Incremental::default();
            assert_eq!(
                read.parse(&parser, &shared(&original)).document(),
                parse_whole(&parser, &original)
            );
            assert!(read.prefix.code.is_some(), "streaming {streaming}");
            for replacement in &replacements {
                assert_eq!(
                    read.parse(&parser, &shared(replacement)).document(),
                    parse_whole(&parser, replacement),
                    "streaming {streaming}: {replacement:?}"
                );
                let appended = format!("{replacement}// after the edit\n");
                assert_eq!(
                    read.parse(&parser, &shared(&appended)).document(),
                    parse_whole(&parser, &appended),
                    "streaming {streaming}: {appended:?}"
                );
            }
        }
    }

    /// TeX rewrites before and inside a fence, declared containers and MDX.
    /// The first stays byte-for-byte equal with the rewrite pipeline; the
    /// latter two read whole sources, as their parsers already require.
    #[test]
    fn fenced_code_tex_containers_and_mdx_match_whole_parses() {
        let inline = "Before \\(x+y\\).\n\n```rust\nlet s = \"\\(not_tex\\)\";\n```\n";
        let display = "Before.\n\n\\[\nz^2\n\\]\n\n```rust\nlet s = \"\\(not_tex\\)\";\n```\n";
        for streaming in [false, true] {
            let read = grow_whole(&parser(streaming), inline, 9);
            assert!(
                read.prefix.code.is_some(),
                "streaming {streaming}: TeX before code prevented the checkpoint"
            );
            // A display formula is not a paragraph, so the conservative
            // boundary stays before it; equality still holds without the checkpoint.
            grow_whole(&parser(streaming), display, 9);
        }
        let source = "```rust\nlet a = 1;\n```\n";
        for streaming in [false, true] {
            let container =
                parser(streaming).extension(MarkdownExtension::container("note", "note"));
            let mut read = Incremental::default();
            assert_eq!(
                read.parse(&container, &shared(source)).document(),
                parse_whole(&container, source)
            );
            assert!(
                read.prefix.code.is_none(),
                "a declared container checkpointed"
            );
            let mdx = Parser::new().options(MarkdownOptions {
                streaming,
                mdx: true,
                ..MarkdownOptions::default()
            });
            let mut read = Incremental::default();
            assert_eq!(
                read.parse(&mdx, &shared(source)).document(),
                parse_whole(&mdx, source)
            );
            assert!(read.prefix.code.is_none(), "MDX checkpointed");
        }
    }

    /// A long strict block after prose is reached through the ordinary
    /// boundary at its opening fence, then read by its own checkpoint even
    /// though it has no blank line the boundary scan can use.
    #[test]
    fn long_fenced_code_after_prose_uses_checkpoint() {
        let source = program(2_000);
        let fence_at = source.find("```rust").unwrap();
        use super::super::LONGEST_PARSE;
        for streaming in [false, true] {
            let parser = parser(streaming);
            let whole = parse_whole(&parser, &source);
            let mut read = Incremental::default();
            LONGEST_PARSE.with(|longest| longest.set(0));
            assert_eq!(
                read.parse(&parser, &shared(&source)).document(),
                whole,
                "streaming {streaming}"
            );
            let longest = LONGEST_PARSE.with(|longest| longest.get());
            assert!(
                longest < STEP,
                "streaming {streaming}: one Markdown parse read {longest} of {} bytes",
                source.len()
            );
            assert_eq!(read.boundary(), fence_at, "streaming {streaming}");
            assert!(read.prefix.code.is_some(), "streaming {streaming}");
        }
    }

    /// A plugin that shows what it is given. Paragraphs, headings, code,
    /// formulas and tables are custom nodes, inline code and formulas too,
    /// of the node's source as the context gives it, where the node starts
    /// and ends (offset, line, column) and how long the whole source is.
    /// Like an app's plugin, it configures what is read inside a paragraph.
    struct Where;

    impl MarkdownPlugin for Where {
        fn name(&self) -> &str {
            "where"
        }

        fn configure(&self, options: &mut markdown::ParseOptions) {
            options.gfm_strikethrough_single_tilde = true;
        }

        fn block(&self, node: &mdast::Node, cx: &mut ParseContext<'_>) -> Option<Block> {
            let content = match node {
                mdast::Node::Paragraph(p) => cx.inlines(&p.children),
                mdast::Node::Heading(h) => cx.inlines(&h.children),
                mdast::Node::Code(_) | mdast::Node::Math(_) | mdast::Node::Table(_) => Vec::new(),
                _ => return None,
            };
            Some(Block::Custom(where_node(node, cx).with_content(content)))
        }

        fn inline(&self, node: &mdast::Node, cx: &mut ParseContext<'_>) -> Option<Inline> {
            matches!(
                node,
                mdast::Node::InlineCode(_) | mdast::Node::InlineMath(_)
            )
            .then(|| Inline::Custom(where_node(node, cx)))
        }
    }

    fn where_node(node: &mdast::Node, cx: &ParseContext<'_>) -> CustomNode {
        let at = node.position().map_or(String::new(), |p| {
            format!(
                "{}:{}:{}-{}:{}:{} of {}",
                p.start.offset,
                p.start.line,
                p.start.column,
                p.end.offset,
                p.end.line,
                p.end.column,
                cx.source().len()
            )
        });
        CustomNode::new("where")
            .with_text(cx.node_source(node).unwrap_or_default())
            .with_attribute("at", at)
    }

    /// `source` arriving `step` bytes at a time (to the next character),
    /// read by one [`Incremental`] and, each time, by `parser` whole: the
    /// documents are the same. Returns where the boundary is at the end.
    #[track_caller]
    fn grow(parser: &Parser, source: &str, step: usize) -> usize {
        let mut incremental = Incremental::default();
        let mut end = 0;
        while end < source.len() {
            end = (end + step).min(source.len());
            while !source.is_char_boundary(end) {
                end += 1;
            }
            let text = &source[..end];
            let read = incremental.parse(parser, &shared(text)).document();
            assert_eq!(
                read,
                parser.markdown(text),
                "after {end} bytes of {} in steps of {step}: {text:?}",
                source.len()
            );
        }
        incremental.boundary()
    }

    /// [`grow`] in steps of several sizes, with and without the streaming
    /// repair. Returns the least the boundary reached.
    #[track_caller]
    fn grows(source: &str) -> usize {
        grows_with(|parser| parser, source)
    }

    #[track_caller]
    fn grows_with(with: impl Fn(Parser) -> Parser, source: &str) -> usize {
        let mut least = usize::MAX;
        for streaming in [true, false] {
            let parser = with(parser(streaming));
            for step in [1, 2, 3, 5, 7, 13, 24, 64] {
                least = least.min(grow(&parser, source, step));
                // With a plugin, which is shown what one parse shows it.
                grow(&parser.clone().plugin(Where), source, step);
            }
        }
        least
    }

    /// Where the boundary ends up in a document of paragraphs with a blank
    /// line between them: at the last line after a blank line that ended.
    fn last_block(source: &str) -> usize {
        let mut at = 0;
        let mut from = 0;
        while let Some(i) = source[from..].find("\n\n") {
            let start = from + i + 2;
            if !source[start..].starts_with('\n') && source[start..].contains('\n') {
                at = start;
            }
            from += i + 1;
        }
        at
    }

    const HEADINGS: &str = "# Intro\n\nSome text with **bold** and `code`.\n\n## Usage\n\nFirst.\n\n## Usage\n\nSecond, same name.\n\n### Usage\n\nThird.\n\nSetext\n======\n\nMore\n----\n\n## Intro\n\n#hashtag is text, # alone is a heading\n\npara\n#\n\npara\n#tag\n\n```\ncode\n```\n### After a fence\n\n## Usage\n\nThe end.\n";

    const LISTS: &str = "Tight:\n\n- one\n- two with *emphasis*\n- three\n\nLoose once a blank line comes:\n\n- one\n- two\n\n- three\n\nNested:\n\n1. first\n   - inner a\n   - inner b\n\n     a paragraph of inner b\n2. second\n\n   ```rust\n   let x = 1;\n\n   let y = 2;\n   ```\n3. third\n\nTasks:\n\n- [ ] open\n- [x] done\n\n* another list\n+ and another\n\n10. ten\n11. eleven\n\nAfter the lists.\n";

    const QUOTES: &str = "> A quote\n> on two lines\nand a lazy one.\n\n> First quote.\n\n> Second quote.\n>\n> > Nested **quote**\n> > more\n>\n> - item in a quote\n> - another\n\n> [!NOTE]\n> A note with `code`.\n\n> [!WARNING]\n> Careful.\n>\n> Second paragraph.\n\n> [!TIP]\n\nText after.\n";

    const TABLES: &str = "Here are the fields:\n\n| Name | Type | Notes |\n|:---|:---:|---:|\n| `a` | `u32` | see `docs` |\n| `b` | `Option<u32>` | a \\| pipe |\nstill a row\n\nA paragraph.\n\na | b\n--|--\n1 | 2\n\n| lonely header |\n\n| x |\n|---|\n\nDone.\n";

    const CODE: &str = "Here is the program:\n\n```rust\nfn main() {\n\n    println!(\"hi\");\n}\n```\n\n~~~\ntildes\n```\nstill tildes\n~~~\n\n    indented code\n\n    still the same block\n\nText.\n\n````md\n```\nnested\n```\n````\n\npara\n```js\nright after a paragraph\n```\nand text right after\n\n```\nnever closed\n\n# not a heading\n";

    const MATH: &str = "Inline $x^2$ and \\(y^2\\) and costs $5 and $10.\n\n$$\na = b\n\nc = d\n$$\n\nDisplay:\n\n\\[\nx = 1\n\\]\n\n\\[ e = mc^2 \\]\n\nRefs \\[1\\]\\[3\\] and `\\(code\\)`.\n\n$$ one line $$\n\n```math\nfenced\n```\n\n$$\n```\n$$\n\nAfter \\(a\n+ b\\) the end.\n";

    const HTML: &str = "<details>\n<summary>More</summary>\n\nHidden **text**.\n\n- a list\n\n</details>\n\nBetween.\n\n<div align=\"center\">\n\ncentered\n\n</div>\n\n<!-- a comment\n\nover a blank line -->\n\n<pre>\nkept\n\n  as written\n</pre>\n\nInline <b>bold *em*</b> and <kbd>K</kbd> and <US tech>.\n\n<blockquote>\n\nquoted\n\n</blockquote>\n\n<details>\n\nnever closed\n\n## A heading\n\ntext\n";

    const DEFINITIONS: &str = "See [the docs][docs] and [docs] and ![logo].\n\n## Part\n\nMore text about [docs].\n\n- a list\n\n[docs]: https://example.com \"Docs\"\n\nAfter the definition, [docs] again.\n\n[logo]: https://example.com/logo.png\n\nThe end.\n";

    const FOOTNOTES: &str = "First[^b] and second[^a] and unknown[^c].\n\n## Part\n\nAgain[^a].\n\n[^a]: The note a.\n\n    Its second paragraph.\n\n[^b]: The note b, with [^a].\n\nThe end[^b].\n";

    const CJK: &str = "# 标题\n\n这是**涨幅：**5%，还有*强调*和`代码`。\n\n## 标题\n\n链接 https://example.com。下一句，和 https://zh.wikipedia.org/wiki/中文 以及 www.example.com，结束。\n\n- 列表项一\n- 列表项二：**重点**内容\n\n| 名称 | 说明 |\n|---|---|\n| 甲 | 第一个 |\n\n> 引用的文字，～～不是删除～～，~~是删除~~。\n\n日本語のテキストと한국어 텍스트。\n\n## 标题\n\n公式 \\[注\\] 与 \\(x\\) 结束\n";

    const INLINE: &str = "A [link](https://example.com \"title\"), an ![image](a.png), <https://auto.link> and https://bare.link/path.\n\nHard  \nbreak and a\\\nbackslash break.\n\n***\n\n***bold italic*** and ~~gone~~ and ~old~ and a*b and _under_score.\n\n---\n\n1986\\. A great year.\n\n- \n\ntext\n- item after text\n\n2. starts at two\n\nline one\n===\n\n* * *\n\nEnd with an open **bold and `code\n";

    const TYPICAL: &str = "## Section\n\nSome **bold** text with `code`, a [link](https://example.com) and $x^2$.\n\n- item one\n- item two with *emphasis*\n\n```rust\nfn main() { println!(\"hi\"); }\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n> [!NOTE]\n> A note.\n\n## Section\n\nSome **bold** text with `code`, a [link](https://example.com) and $x^2$.\n\n1. first\n2. second\n\nThe last paragraph, still being written";

    #[test]
    fn headings() {
        // The last block after a clean boundary whose first line ended.
        assert_eq!(grows(HEADINGS), HEADINGS.rfind("The end.").unwrap());
    }

    #[test]
    fn lists() {
        // After that list every block follows a list: no boundary.
        assert_eq!(grows(LISTS), LISTS.find("- [ ] open").unwrap());
    }

    #[test]
    fn quotes_and_alerts() {
        // Every block but the first follows a quote: no boundary.
        assert_eq!(grows(QUOTES), 0);
        let source = format!("Before.\n\n{QUOTES}\nThe end.\n");
        assert_eq!(grows(&source), source.find("The end.").unwrap());
    }

    #[test]
    fn tables() {
        assert_eq!(grows(TABLES), TABLES.find("Done.").unwrap());
    }

    #[test]
    fn code() {
        // The last fence is never closed: the boundary stays before it.
        assert_eq!(grows(CODE), CODE.find("```\nnever closed").unwrap());
    }

    #[test]
    fn math() {
        // Advances past the closed fenced math block; after it comes a fence
        // inside `$$` that the rewrite's scan sees open, so no boundary past
        // that block.
        assert_eq!(grows(MATH), MATH.find("$$\n```\n$$").unwrap());
    }

    #[test]
    fn html() {
        // The last block after a paragraph. (The last `<details>` is never
        // closed: nothing after it would be final either.)
        assert_eq!(grows(HTML), HTML.find("<blockquote>").unwrap());
    }

    #[test]
    fn cjk() {
        assert_eq!(grows(CJK), CJK.rfind("公式").unwrap());
    }

    #[test]
    fn inline() {
        assert_eq!(grows(INLINE), INLINE.find("* * *").unwrap());
    }

    #[test]
    fn typical() {
        assert_eq!(grows(TYPICAL), TYPICAL.find("1. first").unwrap());
    }

    /// Where `markdown-rs` reads a block by what came before it, across a
    /// blank line: no boundary may stand between them (random documents
    /// found these).
    #[test]
    fn blocks_read_by_what_came_before() {
        // A list is closed by the paragraph after it, which `2)` then
        // interrupts (it does not interrupt the first paragraph of a text).
        grows("- [ ] item\n| --www.a.dev。<pre>\n\n。(| 1 | 2 |\n2) 标题：</b>\n\nEnd.\n");
        // A quote whose paragraph went on without `>` stays open over the
        // blank line: the HTML block after it ends before its blank lines.
        grows("> [!NOTE]\n**</details>\n**a | b\n| 1 | 2 |\n\n<pre>\n===\n- [ ] <pre>\n$\n\n<");
        // A row of cells cut short by a quote: the quote stays open across
        // the code after it, to the same effect.
        grows("|---|---|\n>\n```\ncode\n```\n\n<pre>\n| a | b |\n\n\n---");
        grows("| a |\n>\n# Title\n\n***\n\n<pre>\nx\n\n\n\nText.\n\nEnd.\n");
    }

    #[test]
    fn carriage_returns() {
        let source = TYPICAL.replace('\n', "\r\n");
        // The boundary is in the text with `\n` line endings.
        assert_eq!(grows(&source), TYPICAL.find("1. first").unwrap());
        grows(&HEADINGS.replace('\n', "\r"));
    }

    /// A definition changes the blocks before it: once one is in a closed
    /// block, the whole text is read.
    #[test]
    fn definitions_arriving_late() {
        let before = DEFINITIONS.find("[docs]:").unwrap();
        assert!(grows(DEFINITIONS) <= before);
        // Until then the boundary moves.
        assert_eq!(
            grows(&DEFINITIONS[..before]),
            DEFINITIONS.find("- a list").unwrap()
        );
    }

    #[test]
    fn footnotes_arriving_late() {
        let before = FOOTNOTES.find("[^a]:").unwrap();
        assert!(grows(FOOTNOTES) <= before);
        let read = Incremental::default().parse(&parser(true), &FOOTNOTES.into());
        assert_eq!(read.footnotes.len(), 2);
    }

    #[test]
    fn definitions_set_and_replaced() {
        let nested = "# Part\n\nSee [docs] and ![logo] and note[^b].\n\n## Part\n\nAgain[^a].\n\n> [docs]: /docs \"Docs\"\n>\n> - [logo]: /logo.png\n\n[^a]: # Part\n\n    Links [docs] and [^b].\n\n[^b]: Second note [^a].";
        let plain = "# Part\n\nText.\n\n## Part\n\nMore.\n\nEnd.\n";
        for streaming in [false, true] {
            let parser = parser(streaming);
            for source in [DEFINITIONS, FOOTNOTES, nested] {
                let read = Prefix::default()
                    .read(&parser, ConversionId::next(), source, None)
                    .expect("the tree read from the start can be converted");
                assert_eq!(read.document(), parser.markdown(source));
                let mut incremental = Incremental::default();
                for text in [source, plain, source] {
                    assert_eq!(
                        incremental.parse(&parser, &shared(text)).document(),
                        parser.markdown(text),
                        "streaming {streaming}: {text:?}"
                    );
                }
                let edited = source.replace("Part", "Changed");
                assert_eq!(
                    incremental.parse(&parser, &shared(&edited)).document(),
                    parser.markdown(&edited)
                );
                assert_eq!(
                    incremental.parse(&parser, &shared(plain)).document(),
                    parser.markdown(plain)
                );
                assert!(incremental.boundary() > 0);
            }
        }
        grows(nested);
    }

    #[test]
    fn definitions_in_the_open_tail() {
        for tail in [
            "[docs]: https://example.com/guide \"Docs\"",
            "[^a]: First [^b].\n\n[^b]: Second [^a].\n\n    More [docs].",
            // The streaming repair can turn this into a definition even
            // though the source has no adjacent closing bracket and colon.
            "[docs][: /guide",
        ] {
            grows(&format!(
                "See [docs] and [^a].\n\n## Part\n\nA paragraph.\n\n{tail}"
            ));
        }
    }

    /// The guess that saves a tail's tree takes what starts a block as a
    /// definition does, and leaves the `]:` of code and prose.
    #[test]
    fn lines_that_may_define() {
        for source in [
            "[docs]: /guide",
            "[docs]: /guide \"Docs\"\n",
            "[docs]: </a guide>",
            "[^a]: A note",
            "Text.\n\n   [docs]: /guide\n",
            "Text.\n\n[docs]:\n/guide\n",
            "Text.\n\n[do\ncs]: /guide\n",
            "> Quoted.\n>\n> [docs]: /guide",
            "> [docs]:\n> /guide",
            "- item\n- [logo]: /logo.png\n",
            "1. [^a]: note",
            "Text\n[^n]: note\n",
            "```\ncode\n```\n[docs]: /guide\n",
            "```a``` text\n\n[docs]: /guide\n",
            "# Heading\n[docs]: /guide\n",
            "Title\n===\n[docs]: /guide\n",
            "Text.\n\n---\n[^a]: note\n",
            "Paragraph.\n> [docs]: /guide\n",
            "[a]: /a\n[b]: /b invalid\n",
            DEFINITIONS,
            FOOTNOTES,
        ] {
            assert!(may_define(source), "{source:?}");
        }
        for source in [
            "No marker at all.",
            "```python\nif seen[key]:\n    total += counts[key]\n```\n",
            "```md\n[docs]: /guide\n```\n",
            "~~~\n[docs]: /guide\n",
            "Sources:\n[1]: https://example.com\n",
            "Text\n[n]: /url\n",
            "[12:00]: build started\n",
            "[docs]: /guide invalid\n",
            "[docs]:",
            "[docs]: ",
            "[]: /guide",
            "- [ ] task: later\n",
            "Text `[docs]: /guide`.\n",
            "items[0]: first\n",
            "[link](/url): text\n",
            "[a [b]: /c\n",
        ] {
            assert!(!may_define(source), "{source:?}");
        }
    }

    /// A definition arriving in a tail that the guess misses (indented
    /// code that looks like a fence's start, a table's last row before it)
    /// or takes for one that is none: the document is the whole text's
    /// either way.
    #[test]
    fn definitions_the_guess_misses() {
        let fence = "Text.\n\n    ```\n\n[docs]: /guide";
        assert!(!may_define(fence));
        for tail in [
            fence,
            "| a |\n|---|\n| 1 |\n[docs]: /guide",
            "- item\n\n  text\n  > [docs]: /guide \"Docs\"",
            "<div>\n\n[docs]: /guide\n\n</div>",
            "[12:00]: 'build started'",
        ] {
            grows(&format!(
                "See [docs] and [^a].\n\n## Part\n\nA paragraph.\n\nMore.\n\n{tail}\n\nEnd [docs].\n"
            ));
        }
    }

    /// `]:` in code or in a code span is no definition: what was kept of
    /// the text stays kept while it arrives.
    #[test]
    fn literal_markers_keep_the_boundary() {
        let source = "Intro.\n\nFirst.\n\n```python\nif seen[key]:\n    total += counts[key]\n```\n\nText `[docs]: /guide`.\n\nEnd.\n";
        for streaming in [false, true] {
            let parser = parser(streaming);
            let mut incremental = Incremental::default();
            let mut boundary = 0;
            for end in 1..=source.len() {
                let text = &source[..end];
                assert_eq!(
                    incremental.parse(&parser, &shared(text)).document(),
                    parser.markdown(text)
                );
                assert!(incremental.boundary() >= boundary, "{text:?}");
                boundary = incremental.boundary();
            }
            assert_eq!(boundary, source.find("End.").unwrap());
        }
    }

    #[test]
    fn temporary_definitions_and_literal_markers() {
        for source in [
            // The destination is valid until the unquoted text arrives.
            "See [docs].\n\nParagraph.\n\n[docs]: /guide invalid\n\nAfter.\n\nEnd.\n",
            "Before.\n\n```md\n[docs]: /guide\n```\n\nLiteral `]:` in a paragraph.\n\nAfter.\n\nEnd.\n",
        ] {
            grows(source);
            for streaming in [false, true] {
                let parser = parser(streaming);
                let mut incremental = Incremental::default();
                let initial = source.find(" invalid").map_or(source, |at| &source[..at]);
                for text in [
                    initial.to_owned(),
                    source.to_owned(),
                    format!("{source}\nMore.\n\nLast.\n"),
                ] {
                    assert_eq!(
                        incremental.parse(&parser, &shared(&text)).document(),
                        parser.markdown(&text)
                    );
                }
                assert!(!incremental.prefix.whole);
                assert!(incremental.boundary() > 0);
            }
        }
    }

    #[test]
    fn frontmatter() {
        let source = "---\ntitle: A\n\nauthor: B\n---\n\n# Title\n\nText.\n\nMore.\n";
        let with = |p: Parser| {
            let options = MarkdownOptions {
                frontmatter: true,
                ..p.options
            };
            p.options(options)
        };
        assert_eq!(grows_with(with, source), last_block(source));
        // Never closed: a rule and text, which a closing line would change.
        let open = "---\ntitle: A\n\nauthor: B\n\n# Title\n\nText.\n";
        assert_eq!(grows_with(with, open), 0);
        // Without the option the same lines are a rule and text for good,
        // and the boundary advances past the heading to the last paragraph.
        assert_eq!(grows(open), open.find("Text.").unwrap());
    }

    #[test]
    fn extensions() {
        let source = "Hi @ada and @bob.\n\n```chart\n1,2,3\n```\n\n<Callout kind=\"tip\">\n\nInside **it**.\n\n</Callout>\n\nAfter @eve.\n\nThe end.\n";
        let with = |p: Parser| {
            p.extension(MarkdownExtension::pattern("mention", r"@(\w+)"))
                .extension(MarkdownExtension::language("chart", "chart"))
                .extension(MarkdownExtension::tag("callout", "callout"))
        };
        assert_eq!(grows_with(with, source), last_block(source));
    }

    /// What reads the whole source is read whole: containers, MDX, plugins.
    #[test]
    fn whole_source_readers() {
        struct Shout;
        impl MarkdownPlugin for Shout {
            fn name(&self) -> &str {
                "shout"
            }
            fn inline(&self, node: &mdast::Node, cx: &mut ParseContext<'_>) -> Option<Inline> {
                matches!(node, mdast::Node::Strong(_))
                    .then(|| Inline::text(format!("{}", cx.source().len())))
            }
        }
        let source = "Intro **x**.\n\n:::note[Heads up]\n\nInside.\n\n:::\n\n<Tag a=\"b\">\n\ntext {1 + 1}\n\n</Tag>\n\nThe **end**.\n";
        // A plugin that turns a construct on or off: the text's blocks are
        // not the ones the parser's options make.
        struct Html;
        impl MarkdownPlugin for Html {
            fn name(&self) -> &str {
                "no-html"
            }
            fn configure(&self, options: &mut markdown::ParseOptions) {
                options.constructs.html_flow = false;
            }
        }
        let container = |p: Parser| p.extension(MarkdownExtension::container("note", "note"));
        assert_eq!(grows_with(container, source), 0);
        let mdx = |p: Parser| {
            let options = MarkdownOptions {
                mdx: true,
                ..p.options
            };
            p.options(options)
        };
        assert_eq!(grows_with(mdx, source), 0);
        assert_eq!(grows_with(|p| p.plugin(Html), source), 0);
        assert_eq!(steps_with(|p| p.plugin(Html), &source.repeat(4)), 0);
        // A plugin that reads the whole source: what it made of a text is
        // not kept for the next one (`Shout` counts the bytes: the first
        // paragraph changes with every byte), yet each text is read in
        // parts, its boundary where it is without the plugin.
        assert_eq!(grows_with(|p| p.plugin(Shout), source), grows(source));
        let long = source.repeat(4);
        assert_eq!(
            steps_with(|p| p.plugin(Shout), &long),
            steps_with(|p| p, &long)
        );
        assert!(steps_with(|p| p, &long) > 3 * source.len());
    }

    /// A text read in parts is one conversion for plugins, also when a
    /// definition has it read again from its start; each text a view reads
    /// is another.
    #[test]
    fn conversions_of_texts_read_in_parts() {
        use std::sync::{Arc, Mutex};

        use crate::text_view::ConversionId;

        #[derive(Clone, Default)]
        struct Ids(Arc<Mutex<Vec<ConversionId>>>);
        impl MarkdownPlugin for Ids {
            fn name(&self) -> &str {
                "ids"
            }
            fn block(&self, _: &mdast::Node, cx: &mut ParseContext<'_>) -> Option<Block> {
                self.0.lock().unwrap().push(cx.conversion_id());
                None
            }
            fn inline(&self, _: &mdast::Node, cx: &mut ParseContext<'_>) -> Option<Inline> {
                self.0.lock().unwrap().push(cx.conversion_id());
                None
            }
        }
        let ids = Ids::default();
        let parser = parser(true).plugin(ids.clone());
        let take = || std::mem::take(&mut *ids.0.lock().unwrap());
        let long = "Some *text* here.\n\n".repeat(20);
        // A definition the guess misses (`may_define`): found in a tail,
        // after parts were read, it has the text read again whole.
        let defined = format!("See [docs].\n\n{long}    ```\n\n[docs]: /guide\n\nEnd.\n");
        for (text, again) in [(&long, false), (&defined, true)] {
            parse_whole(&parser, text);
            let once = take().len();
            let mut incremental = Incremental::default();
            incremental.parse_in_steps(&parser, &shared(text), 40);
            let seen = take();
            if again {
                assert!(
                    seen.len() > once,
                    "{} callbacks, {once} in one parse",
                    seen.len()
                );
            } else {
                assert!(incremental.boundary() > 0, "{text:?}");
            }
            assert!(seen.iter().all(|id| *id == seen[0]), "{text:?}");
        }
        // A view's texts, each read once.
        let mut incremental = Incremental::default();
        incremental.parse(&parser, &shared(&long[..40]));
        let first = take();
        incremental.parse(&parser, &shared(&long));
        let second = take();
        assert_ne!(first[0], second[0]);
        assert!(second.iter().all(|id| *id == second[0]));
    }

    /// A text that is not the last one with more at its end, or another
    /// parser: read whole, and from there on incrementally again.
    #[test]
    fn replaced_text_and_changed_options() {
        let parser = parser(true);
        let mut incremental = Incremental::default();
        #[track_caller]
        fn read(incremental: &mut Incremental, parser: &Parser, text: &str) -> usize {
            assert_eq!(
                incremental.parse(parser, &shared(text)).document(),
                parser.markdown(text),
                "{text:?}"
            );
            incremental.boundary()
        }
        // Two headings of one name: the second's anchor counts the first.
        let text = "# One\n\nFirst.\n\n# One\n\nSecond.\n\nThird";
        let second = text.find("Second.").unwrap();
        assert_eq!(read(&mut incremental, &parser, text), second);
        // Shrinks.
        assert_eq!(
            read(&mut incremental, &parser, &text[..second]),
            text.rfind("# One").unwrap()
        );
        assert_eq!(read(&mut incremental, &parser, "# One"), 0);
        // Grows again, from the shorter text.
        assert_eq!(read(&mut incremental, &parser, text), second);
        // Replaced by a text of the same length, then one that only shares
        // its start.
        let other = text.replacen("One", "Two", 1);
        assert_eq!(
            read(&mut incremental, &parser, &other),
            other.find("Second.").unwrap()
        );
        let edited = "# Two\n\nFirst!\n\n# One\n\nSecond, and more.\n\nEnd.\n\nEnd";
        assert_eq!(
            read(&mut incremental, &parser, edited),
            edited.find("End.").unwrap()
        );
        // An option changed mid-stream: `$x$` is text now.
        let math = "Costs $x$ here.\n\nAnd $y$";
        assert_eq!(read(&mut incremental, &parser, math), last_block(math));
        let plain = Parser::new().options(MarkdownOptions {
            math: false,
            ..parser.options
        });
        let more = "Costs $x$ here.\n\nAnd $y$ too.\n\nEnd";
        assert_eq!(read(&mut incremental, &plain, more), last_block(more));
        assert_eq!(read(&mut incremental, &parser, more), last_block(more));
        // An extension changed.
        let mentions = parser
            .clone()
            .extension(MarkdownExtension::pattern("mention", r"@(\w+)"));
        let text = "Hi @ada.\n\nAnd @bob.\n\nEnd";
        assert_eq!(read(&mut incremental, &parser, text), last_block(text));
        assert_eq!(read(&mut incremental, &mentions, text), last_block(text));
        // Cleared: read whole again.
        incremental.clear();
        assert_eq!(read(&mut incremental, &mentions, text), last_block(text));
    }

    /// Blocks before the boundary are the same allocations from one read to
    /// the next: comparing two documents compares pointers there.
    #[test]
    fn blocks_are_shared() {
        let parser = parser(true);
        let mut incremental = Incremental::default();
        let first = incremental.parse(&parser, &"One.\n\nFirst.\n\nSecond".into());
        let second = incremental.parse(&parser, &"One.\n\nFirst.\n\nSecond, more.\n\nThird".into());
        let third = incremental.parse(
            &parser,
            &"One.\n\nFirst.\n\nSecond, more.\n\nThird.\n".into(),
        );
        assert_eq!(first.blocks.len(), 3);
        assert_eq!(second.blocks.len(), 4);
        assert!(Arc::ptr_eq(&first.blocks[0].0, &second.blocks[0].0));
        for (a, b) in second.blocks.iter().zip(&third.blocks).take(2) {
            assert!(Arc::ptr_eq(&a.0, &b.0));
        }
        // A block after the boundary is a new one each time, equal by value
        // when its text is the same.
        assert!(!Arc::ptr_eq(&second.blocks[2].0, &third.blocks[2].0));
        assert_eq!(second.blocks[2], third.blocks[2]);
        assert_ne!(second.blocks[3], third.blocks[3]);
        let again = incremental.parse(
            &parser,
            &"One.\n\nFirst.\n\nSecond, more.\n\nThird.\n".into(),
        );
        assert!(Arc::ptr_eq(&third.blocks[2].0, &again.blocks[2].0));
        assert!(!Arc::ptr_eq(&third.blocks[3].0, &again.blocks[3].0));
        assert_eq!(third, again);
    }

    /// `source` given at once and read a `step` of lines at a time, as a
    /// long text is, with and without the streaming repair: the document
    /// one parse of it makes, for each step. Returns the least the boundary
    /// reached.
    #[track_caller]
    fn steps(source: &str) -> usize {
        let least = steps_with(|parser| parser, source);
        // With a plugin, which is shown what one parse shows it.
        assert_eq!(steps_with(|parser| parser.plugin(Where), source), least);
        least
    }

    #[track_caller]
    fn steps_with(with: impl Fn(Parser) -> Parser, source: &str) -> usize {
        let mut least = usize::MAX;
        for streaming in [true, false] {
            let parser = with(parser(streaming));
            let whole = parse_whole(&parser, source);
            for step in [1, 2, 3, 5, 8, 13, 40, 100] {
                let mut incremental = Incremental::default();
                let read = incremental.parse_in_steps(&parser, &shared(source), step);
                assert_eq!(
                    read.document(),
                    whole,
                    "in steps of {step}, streaming {streaming}: {source:?}"
                );
                least = least.min(incremental.boundary());
            }
        }
        least
    }

    #[test]
    fn long_texts_read_in_steps() {
        for source in [
            HEADINGS,
            LISTS,
            QUOTES,
            TABLES,
            CODE,
            MATH,
            HTML,
            CJK,
            INLINE,
            DEFINITIONS,
            FOOTNOTES,
        ] {
            steps(&format!("{source}\n{source}\n{source}"));
        }
        // Read in parts: the boundary is at the last paragraph's list.
        let typical = format!("{TYPICAL}\n\n{TYPICAL}\n\n{TYPICAL}\n");
        assert_eq!(steps(&typical), typical.rfind("1. first").unwrap());
        // Steps that end inside a character go on to the end of its line.
        let cjk = format!("{CJK}\n{CJK}\n{CJK}");
        assert_eq!(steps(&cjk), cjk.rfind("公式").unwrap());
        // A definition anywhere has the text read whole, in one parse.
        assert_eq!(steps(&format!("{TYPICAL}\n\n{DEFINITIONS}")), 0);
    }

    /// `markdown-rs` ignores a byte-order mark only at the start of the
    /// text it is given. A boundary there would make the same line a
    /// heading in the tail although it is text in the whole document.
    #[test]
    fn boundaries_reject_leading_byte_order_marks() {
        let source = format!("Intro.\n\n\u{feff}# Result\n{}\n", "x".repeat(66_000));
        assert!(source.len() > 2 * STEP);
        for streaming in [false, true] {
            let parser = parser(streaming);
            let whole = parse_whole(&parser, &source);
            assert!(
                matches!(
                    whole.blocks.as_slice(),
                    [Block::Paragraph { .. }, Block::Paragraph { .. }]
                ),
                "streaming {streaming}: {:?}",
                whole.blocks
            );
            let mut read = Incremental::default();
            assert_eq!(
                read.parse(&parser, &shared(&source)).document(),
                whole,
                "streaming {streaming}"
            );
            assert_eq!(read.boundary(), 0, "streaming {streaming}");
        }
    }

    /// A short closed fence before a large table must not use the one
    /// backward probe the table needs. The largest markdown-rs parse stays
    /// bounded even though the mixed document itself is long.
    #[test]
    fn short_fence_does_not_hide_a_long_table_probe() {
        use super::super::LONGEST_PARSE;
        let source = format!("Intro.\n\n```rust\nshort();\n```\n\n{}", table(5_000));
        assert!(source.len() > 2 * STEP);
        for streaming in [false, true] {
            let parser = parser(streaming);
            let whole = parse_whole(&parser, &source);
            LONGEST_PARSE.with(|longest| longest.set(0));
            let document = super::super::parse(&parser, &source);
            assert_eq!(document, whole, "streaming {streaming}");
            let longest = LONGEST_PARSE.with(|longest| longest.get());
            assert!(
                longest <= 4 * STEP,
                "streaming {streaming}: one parse read {longest} of {} bytes",
                source.len()
            );
        }
    }

    /// A byte-order mark before front matter is still the document start:
    /// the unclosed front matter must hold the boundary rather than expose
    /// its inner fence-looking lines as blocks.
    #[test]
    fn byte_order_mark_before_frontmatter_holds_the_boundary() {
        let source = format!(
            "\u{feff}---\nexample: |\n\n  ~~~\n{}---\n",
            "  x=100;\n".repeat(8_000)
        );
        for streaming in [false, true] {
            let base = parser(streaming);
            let options = MarkdownOptions {
                frontmatter: true,
                ..base.options
            };
            let parser = base.options(options);
            let document = super::super::parse(&parser, &source);
            assert_eq!(
                document,
                parse_whole(&parser, &source),
                "streaming {streaming}"
            );
            assert!(
                matches!(
                    document.blocks.as_slice(),
                    [Block::Custom(node)] if node.name == "frontmatter"
                ),
                "streaming {streaming}: {:?}",
                document.blocks
            );
        }
    }

    /// Private characters decoded or written in one block and preprocessing
    /// insertions triggered in another cannot depend on where the text was
    /// split. Both coupling directions are read whole.
    #[test]
    fn private_markers_coupled_across_blocks_read_whole() {
        let entity_in_code = format!(
            "See https://a。b\n\n```math&#xFDD0;\nx\n{}```\n",
            "x=100;\n".repeat(11_000)
        );
        for streaming in [false, true] {
            let parser = parser(streaming);
            let document = super::super::parse(&parser, &entity_in_code);
            assert_eq!(
                document,
                parse_whole(&parser, &entity_in_code),
                "streaming {streaming}"
            );
            assert!(
                matches!(document.blocks.last(), Some(Block::Math { .. })),
                "streaming {streaming}: {:?}",
                document.blocks
            );
        }

        // The other direction: a raw private character in a block settled
        // before any insertion, then the trigger arrives in appended code.
        // Read whole, the insertion strips the character; kept apart, the
        // settled block was converted without stripping.
        // No `h`/`w`/`*`/`~` in the prefix: as yet nothing can insert, so
        // it is read in parts and its first block settles.
        let prefix = "\u{fdd0} first.\n\n```\nx=100;\n";
        let inserted_in_code = format!("{prefix}https://a。b\nx=1;\n```\n");
        for streaming in [false, true] {
            let parser = parser(streaming);
            let mut read = Incremental::default();
            assert_eq!(
                read.parse(&parser, &shared(prefix)).document(),
                parse_whole(&parser, prefix),
                "streaming {streaming}: prefix"
            );
            assert!(
                read.boundary() > 0,
                "streaming {streaming}: the first block is settled"
            );
            assert_eq!(
                read.parse(&parser, &shared(&inserted_in_code)).document(),
                parse_whole(&parser, &inserted_in_code),
                "streaming {streaming}: coupled append"
            );
        }
    }

    /// Once a closed code block is followed directly by text (without a blank
    /// line that can settle the closed code block), the tail is mixed for good:
    /// later appends neither resurrect nor reuse a code checkpoint. Once a
    /// blank line and completed line follow, the closed code block settles and
    /// advances the boundary.
    #[test]
    fn mixed_tail_after_closed_code_stays_off_the_checkpoint() {
        let bare = |lines: usize| {
            let mut text = String::from("```rust\n");
            for n in 0..lines {
                text.push_str(&format!("    let value_{n} = compute();\n"));
            }
            text.push_str("```\n");
            text
        };
        let mut no_blank = bare(80);
        no_blank.push_str("After the code.\n");
        let mut with_blank = bare(80);
        with_blank.push_str("\nAfter the code.\n");
        for streaming in [false, true] {
            let parser = parser(streaming);
            // Without a blank line, the boundary cannot advance past the fence.
            let mut read = Incremental::default();
            let strict = bare(80);
            assert_eq!(
                read.parse(&parser, &shared(&strict)).document(),
                parse_whole(&parser, &strict),
                "streaming {streaming}: strict prefix"
            );
            assert!(read.prefix.code.is_some(), "streaming {streaming}");
            for end in [no_blank.len() - 5, no_blank.len()] {
                let text = &no_blank[..end];
                assert_eq!(
                    read.parse(&parser, &shared(text)).document(),
                    parse_whole(&parser, text),
                    "streaming {streaming}: {end}"
                );
                assert!(read.prefix.code.is_none(), "streaming {streaming}");
                assert!(read.prefix.code_failed, "streaming {streaming}");
            }
            // With a blank line and completed line, the closed code block settles.
            let mut settled = Incremental::default();
            assert_eq!(
                settled.parse(&parser, &shared(&strict)).document(),
                parse_whole(&parser, &strict)
            );
            assert_eq!(
                settled.parse(&parser, &shared(&with_blank)).document(),
                parse_whole(&parser, &with_blank)
            );
            assert_eq!(
                settled.boundary(),
                with_blank.find("After the code.").unwrap(),
                "streaming {streaming}"
            );
        }
    }

    /// A closed fence is skipped whole by the backward probe: neither its
    /// content lines (a blank line, another fence's marker) nor its closing
    /// line may cost the probe a large table behind it needs.
    #[test]
    fn closed_fence_lines_do_not_hide_a_long_table_probe() {
        use super::super::LONGEST_PARSE;
        // A blank line before the closing fence; the closing line itself
        // reads as an opening fence unless the closed block is skipped.
        let blank_before_close = format!("Intro.\n\n~~~rs\nx\n\n~~~\n\n{}", table(5_000));
        // A different fence's marker after a blank line in the content.
        let marker_in_content = format!("Intro.\n\n~~~rs\nx\n\n```\n\n~~~\n\n{}", table(5_000));
        for source in [blank_before_close, marker_in_content] {
            assert!(source.len() > 2 * STEP);
            for streaming in [false, true] {
                let parser = parser(streaming);
                let whole = parse_whole(&parser, &source);
                LONGEST_PARSE.with(|longest| longest.set(0));
                let document = super::super::parse(&parser, &source);
                assert_eq!(document, whole, "streaming {streaming}");
                let longest = LONGEST_PARSE.with(|longest| longest.get());
                assert!(
                    longest <= 4 * STEP,
                    "streaming {streaming}: one parse read {longest} of {} bytes",
                    source.len()
                );
            }
        }
    }

    /// The streaming repair deletes brackets left open, which can assemble
    /// a numeric reference to a private character (`&#[xFDD0;`). Coupling
    /// is decided on the text as read, brackets or not.
    #[test]
    fn repair_assembled_private_entity_reads_whole() {
        let parser = parser(true);
        let first = "See https://a。b\n\n~~~rs\na\n~~~\n";
        let mut read = Incremental::default();
        assert_eq!(
            read.parse(&parser, &shared(first)).document(),
            parse_whole(&parser, first),
            "prefix"
        );
        let text = format!("{first}&#[xFDD0;");
        let document = read.parse(&parser, &shared(&text)).document();
        assert_eq!(document, parse_whole(&parser, &text), "assembled entity");

        // The same assembly in a text long enough to be read in steps.
        let long = format!(
            "See https://a。b\n\n~~~rs\n{}\n~~~\n&#[xFDD0;",
            "x=100;\n".repeat(11_500)
        );
        assert!(long.len() > 2 * STEP);
        assert_eq!(
            super::super::parse(&parser, &long),
            parse_whole(&parser, &long),
            "one-shot long text"
        );
    }

    /// A strict-shape failure in text the streaming repair rewrote is
    /// transient: once the bracket is finished the repair changes nothing
    /// and the checkpoint engages again.
    #[test]
    fn transient_repair_failure_does_not_latch_the_checkpoint_off() {
        let parser = parser(true);
        let mut read = Incremental::default();
        let one = "  ~~~rs\none\n    ~~~\n";
        let two = format!("{one}[\tx");
        let three = format!("{two}](u)\n    ~~~rs\n");
        for text in [one, &two, &three] {
            assert_eq!(
                read.parse(&parser, &shared(text)).document(),
                parse_whole(&parser, text),
                "step: {text:?}"
            );
        }
        // The link complete, more literal lines stream in: the checkpoint
        // is rebuilt rather than latched off by the transient failure.
        let mut text = three.clone();
        for n in 0..400 {
            text.push_str(&format!("    let value_{n} = compute();\n"));
            if n % 40 == 39 {
                assert_eq!(
                    read.parse(&parser, &shared(&text)).document(),
                    parse_whole(&parser, &text),
                    "line {n}"
                );
            }
        }
        assert_eq!(
            read.parse(&parser, &shared(&text)).document(),
            parse_whole(&parser, &text)
        );
        assert!(
            read.prefix.code.is_some(),
            "the checkpoint engages again: code_failed {}",
            read.prefix.code_failed
        );
    }

    /// Plain words (`with` and its `h`/`w`) are no insertion trigger: a raw
    /// private character in prose does not read a long ASCII table whole.
    #[test]
    fn plain_words_do_not_couple_private_characters() {
        use super::super::LONGEST_PARSE;
        let source = format!("C\u{85}D with me.\n\n{}", table(5_000));
        for streaming in [false, true] {
            let parser = parser(streaming);
            let whole = parse_whole(&parser, &source);
            LONGEST_PARSE.with(|longest| longest.set(0));
            let document = super::super::parse(&parser, &source);
            assert_eq!(document, whole, "streaming {streaming}");
            let longest = LONGEST_PARSE.with(|longest| longest.get());
            assert!(
                longest <= 4 * STEP,
                "streaming {streaming}: one parse read {longest} of {} bytes",
                source.len()
            );
        }
    }

    /// An entity the repair assembles is caught however the appends split
    /// it and however many brackets are typed inside it: the scan reads
    /// the text the repair makes of the source.
    #[test]
    fn repair_assembled_entity_is_caught_across_brackets() {
        let parser = parser(true);
        let mut read = Incremental::default();
        let a = format!(
            "See https://a。b\n\n~~~rs\na\n~~~\n&#{}xFDD0",
            "[".repeat(16)
        );
        assert_eq!(
            read.parse(&parser, &shared(&a)).document(),
            parse_whole(&parser, &a),
            "before the semicolon"
        );
        let b = format!("{a};");
        assert_eq!(
            read.parse(&parser, &shared(&b)).document(),
            parse_whole(&parser, &b),
            "semicolon appended"
        );
    }

    /// What the repair deletes also assembles URL starts the preprocessing
    /// inserts at: `http:[//` reads as `http://`, `www[.` as `www.`.
    #[test]
    fn repair_assembled_url_starts_are_coupling_triggers() {
        let parser = parser(true);
        for tail in ["http:[//a。b", "www[.a。b"] {
            let mut read = Incremental::default();
            let first = "A\u{fdd0}B.\n\n```rs\na\n```\n";
            assert_eq!(
                read.parse(&parser, &shared(first)).document(),
                parse_whole(&parser, first),
                "{tail}: prefix"
            );
            let text = format!("{first}{tail}");
            assert_eq!(
                read.parse(&parser, &shared(&text)).document(),
                parse_whole(&parser, &text),
                "{tail}: assembled"
            );
        }
    }

    /// A fence at the text start, or one interrupting a paragraph, is
    /// tracked by the probe: its closing fence never reads as a new
    /// opening one and the large table behind it keeps its probe.
    #[test]
    fn leading_and_interrupting_fences_do_not_hide_a_table_probe() {
        use super::super::LONGEST_PARSE;
        let leading = format!("~~~rs\nx\n\n~~~\n\n{}", table(5_000));
        let interrupting = format!("Intro.\n~~~rs\nx\n\n~~~\n\n{}", table(5_000));
        for source in [leading, interrupting] {
            assert!(source.len() > 2 * STEP);
            for streaming in [false, true] {
                let parser = parser(streaming);
                let whole = parse_whole(&parser, &source);
                LONGEST_PARSE.with(|longest| longest.set(0));
                let document = super::super::parse(&parser, &source);
                assert_eq!(document, whole, "streaming {streaming}");
                let longest = LONGEST_PARSE.with(|longest| longest.get());
                assert!(
                    longest <= 4 * STEP,
                    "streaming {streaming}: one parse read {longest} of {} bytes",
                    source.len()
                );
            }
        }
    }

    /// A fence the scan cannot confirm (a closing fence at the scan's
    /// start, or one indented into a list item) does not hide the large
    /// table behind it.
    #[test]
    fn unconfirmed_fences_do_not_hide_a_table_probe() {
        use super::super::LONGEST_PARSE;
        for source in [
            format!("Intro.\n\n~~~rs\nx\n~~~\n\n{}", table(5_000)),
            format!("- ~~~rs\n  x\n  ~~~\n\n{}", table(5_000)),
        ] {
            for streaming in [false, true] {
                let parser = parser(streaming);
                let whole = parse_whole(&parser, &source);
                LONGEST_PARSE.with(|longest| longest.set(0));
                let document = super::super::parse(&parser, &source);
                assert_eq!(document, whole, "streaming {streaming}");
                let longest = LONGEST_PARSE.with(|longest| longest.get());
                assert!(
                    longest <= 4 * STEP,
                    "streaming {streaming}: one parse read {longest} of {} bytes",
                    source.len()
                );
                // The fragmented shape of the first case: the closing
                // fence arrives at the start of a scan.
                let mut read = Incremental::default();
                let first = source.find("~~~\n\n").unwrap_or(0);
                if first > 0 && first < source.len() {
                    // Cut right before the closing fence: it arrives at
                    // the start of a scan.
                    let text = source[..first].to_string();
                    assert_eq!(
                        read.parse(&parser, &shared(&text)).document(),
                        parse_whole(&parser, &text),
                        "fragmented prefix"
                    );
                    LONGEST_PARSE.with(|longest| longest.set(0));
                    assert_eq!(
                        read.parse(&parser, &shared(&source)).document(),
                        whole,
                        "fragmented whole"
                    );
                    let longest = LONGEST_PARSE.with(|longest| longest.get());
                    assert!(
                        longest <= 4 * STEP,
                        "streaming {streaming}: fragmented read parsed {longest} at once",
                    );
                }
            }
        }
    }

    /// The scan's tail rolls over the old tail and the new text together:
    /// a sequence split byte by byte over appends is still caught.
    #[test]
    fn coupling_tail_rolls_over_single_byte_appends() {
        let parser = parser(true);
        let mut read = Incremental::default();
        let a = "See https://a。b\n\n```rs\na\n```\n&#xFD";
        assert_eq!(
            read.parse(&parser, &shared(a)).document(),
            parse_whole(&parser, a),
            "prefix"
        );
        let b = format!("{a}D");
        assert_eq!(
            read.parse(&parser, &shared(&b)).document(),
            parse_whole(&parser, &b),
            "one byte"
        );
        let c = format!("{a}D0;");
        assert_eq!(
            read.parse(&parser, &shared(&c)).document(),
            parse_whole(&parser, &c),
            "completed"
        );
    }

    /// A junction window cut inside a wide character still scans its valid
    /// prefix: the `://` in it is not lost with the cut bytes.
    #[test]
    fn junction_cut_in_a_wide_character_keeps_its_valid_prefix() {
        let parser = parser(true);
        let mut read = Incremental::default();
        let a = "A\u{fdd0}B.\n\n```rs\na\n```\nhttp:";
        assert_eq!(
            read.parse(&parser, &shared(a)).document(),
            parse_whole(&parser, a),
            "prefix"
        );
        let b = format!("{a}//a{}。b", "x".repeat(12));
        assert_eq!(
            read.parse(&parser, &shared(&b)).document(),
            parse_whole(&parser, &b),
            "wide character at the cut"
        );
    }

    fn blanked_code(start: &str) -> String {
        let mut source = format!("{start}```rust\n");
        for _ in 0..3_000 {
            source.push_str("    value += compute();\n\n");
        }
        for _ in 0..4_500 {
            source.push_str("    xx += 1;\n");
        }
        source.push_str("```\n");
        source
    }

    /// Blank lines inside a strict fenced block are no boundaries either:
    /// its checkpoint reads the completed lines without parsing them again.
    #[test]
    fn blanked_strict_code_uses_checkpoint() {
        use super::super::PARSED_BYTES;
        let source = blanked_code("Intro.\n\n");
        assert!(source.len() > 2 * STEP, "{} bytes", source.len());
        for streaming in [false, true] {
            let parser = parser(streaming);
            let whole = parse_whole(&parser, &source);
            PARSED_BYTES.with(|bytes| bytes.set(0));
            assert_eq!(super::super::parse(&parser, &source), whole);
            let parsed = PARSED_BYTES.with(|bytes| bytes.get());
            assert!(
                parsed <= 4 * source.len(),
                "streaming {streaming}: parses read {parsed} of {} bytes in all",
                source.len()
            );
            let mut read = Incremental::default();
            assert_eq!(
                read.parse(&parser, &shared(&source)).document(),
                whole,
                "streaming {streaming}"
            );
            assert!(
                read.prefix.code.is_some(),
                "streaming {streaming}: the strict block did not checkpoint"
            );
        }
    }

    /// Blank lines inside a fenced block are no boundaries. This block is
    /// outside the strict checkpoint shape (its byte-order mark needs the
    /// general parser), so probing behind the exponential scan must not turn
    /// the parse attempts back into a linear walk of the block.
    #[test]
    fn blanked_code_keeps_exponential_backoff() {
        use super::super::PARSED_BYTES;
        let source = blanked_code("\u{feff}");
        assert!(source.len() > 2 * STEP, "{} bytes", source.len());
        for streaming in [false, true] {
            let parser = parser(streaming);
            let whole = parse_whole(&parser, &source);
            assert!(
                matches!(whole.blocks.as_slice(), [Block::CodeBlock(_)]),
                "streaming {streaming}: {:?}",
                whole.blocks
            );
            PARSED_BYTES.with(|bytes| bytes.set(0));
            assert_eq!(super::super::parse(&parser, &source), whole);
            let parsed = PARSED_BYTES.with(|bytes| bytes.get());
            assert!(
                parsed > source.len(),
                "streaming {streaming}: no intermediate boundary was parsed"
            );
            assert!(
                parsed <= 4 * source.len(),
                "streaming {streaming}: parses read {parsed} of {} bytes in all",
                source.len()
            );
            let mut read = Incremental::default();
            assert_eq!(
                read.parse(&parser, &shared(&source)).document(),
                whole,
                "streaming {streaming}"
            );
            assert!(
                read.prefix.code.is_none(),
                "streaming {streaming}: the byte-order mark entered the strict checkpoint"
            );
        }
    }

    /// A long text is never parsed whole: one parse grows faster than the
    /// text does, so each parse reads about a [`STEP`] of it.
    #[test]
    fn long_texts_are_parsed_a_part_at_a_time() {
        use super::super::LONGEST_PARSE;
        for (name, source) in [("sections", sections(8 * STEP)), ("reply", reply(8 * STEP))] {
            for parser in [
                parser(false),
                parser(true),
                parser(false).plugin(Where),
                parser(true).plugin(Where),
            ] {
                LONGEST_PARSE.with(|longest| longest.set(0));
                let document = super::super::parse(&parser, &source);
                let longest = LONGEST_PARSE.with(|longest| longest.get());
                assert!(
                    longest <= 4 * STEP,
                    "{name}: one parse read {longest} of {} bytes",
                    source.len()
                );
                assert_eq!(document, parse_whole(&parser, &source), "{name}");
            }
        }
    }

    /// A text past twice the step is read in steps by `Parser::markdown`
    /// too; a shorter one, one with a definition and one of a parser that
    /// reads the whole source in one parse.
    #[test]
    fn long_texts_are_read_in_steps_when_they_can_be() {
        // A read ends after a line after a blank line.
        assert_eq!(after_blank("a\nb\n\nc\nd\n", 0), Some(7));
        assert_eq!(after_blank("a\nb\n \t\nc\nd\n", 3), Some(9));
        assert_eq!(after_blank("a\nb\nc\n", 0), None);
        assert_eq!(after_blank("a\n\nc", 0), None);
        let table_text = "One.\n\nTwo.\n\n| a |\n|---|\n| 1 |\n";
        assert_eq!(
            block_probe(table_text, 0, table_text.len()),
            Some(table_text.find("|---|").unwrap())
        );
        assert_eq!(block_probe("One.\n\nTwo.\n\nThree.\n", 0, 24), None);
        let parser = parser(false);
        let typical = TYPICAL.repeat(4);
        let step = typical.len() / 3;
        assert_eq!(
            parse_long_in_steps(&parser, &typical, step),
            Some(parse_whole(&parser, &typical))
        );
        assert_eq!(parse_long_in_steps(&parser, TYPICAL, step), None);
        let with = parser
            .clone()
            .extension(MarkdownExtension::container("note", "note"));
        assert_eq!(parse_long_in_steps(&with, &typical, step), None);
        // A long document of every kind of block, read by `parse` in steps
        // of [`STEP`].
        let mut long = String::new();
        while long.len() < 4 * STEP {
            for source in [HEADINGS, LISTS, QUOTES, TABLES, MATH, HTML, CJK, TYPICAL] {
                long.push_str(source);
                long.push_str("\n\n");
            }
        }
        for parser in [self::parser(false), self::parser(true)] {
            assert_eq!(
                super::super::parse(&parser, &long),
                parse_whole(&parser, &long)
            );
        }
    }

    /// Random documents of [`FRAGMENTS`] given at once and read in random
    /// steps, as long texts are, and whole: the documents are the same.
    #[test]
    fn random_documents_read_in_steps() {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        let mut rng = Rng(0x2545_F491_4F6C_DD1D);
        let parsers = [
            parser(true),
            parser(false),
            parser(true).plugin(Where),
            parser(false).plugin(Where),
        ];
        let mut moved = 0;
        for _ in 0..800 {
            let parser = &parsers[rng.below(parsers.len())];
            let count = 40 + rng.below(200);
            let source: String = (0..count)
                .map(|_| FRAGMENTS[rng.below(FRAGMENTS.len())])
                .collect();
            let step = 1 + rng.below(24);
            // `markdown-rs` panics on a few inputs (see `random`).
            let Ok(whole) = catch_unwind(AssertUnwindSafe(|| parse_whole(parser, &source))) else {
                continue;
            };
            let mut incremental = Incremental::default();
            let read = catch_unwind(AssertUnwindSafe(|| {
                incremental
                    .parse_in_steps(parser, &shared(&source), step)
                    .document()
            }));
            assert_eq!(
                read.ok().as_ref(),
                Some(&whole),
                "in steps of {step}, {:?}: {source:?}",
                parser.options
            );
            moved += usize::from(incremental.boundary() > 0);
        }
        assert!(moved > 100, "the boundary moved in {moved} documents");
    }

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    /// Pieces of Markdown, of blocks and of the syntax inside them: put
    /// together at random they make documents no one would write, which is
    /// the point.
    const FRAGMENTS: &[&str] = &[
        "\n",
        "\n",
        "\n\n",
        "\n\n",
        "\n\n",
        " ",
        " ",
        "  \n",
        "    ",
        "\t",
        "word",
        "text here",
        "a",
        "中文",
        "标题：",
        "。",
        "é",
        "# ",
        "## ",
        "# Title\n",
        "## Title\n",
        "#",
        "===\n",
        "---\n",
        "---",
        "***\n",
        "- ",
        "- item\n",
        "* ",
        "+ item\n",
        "1. ",
        "2) ",
        "10. item\n",
        "- [ ] ",
        "- [x] task\n",
        "  - nested\n",
        "   continued\n",
        "> ",
        "> quote\n",
        ">\n",
        "> [!NOTE]\n",
        "> > ",
        "```\n",
        "```rust\n",
        "```",
        "~~~\n",
        "````\n",
        "``",
        "`",
        "`code`",
        "$$\n",
        "$$",
        "$",
        "$x$",
        "$5",
        "\\(",
        "\\)",
        "\\[",
        "\\]",
        "\\[\n",
        "\\]\n",
        "\\[1\\]",
        "| a | b |\n",
        "|---|---|\n",
        "| 1 | 2 |\n",
        "|",
        "| --",
        "a | b\n",
        ":-:|",
        "**",
        "*",
        "__",
        "_",
        "~~",
        "**bold**",
        "*em*",
        "[",
        "]",
        "(",
        ")",
        "[link](https://a.dev)",
        "[ref]",
        "[ref][id]",
        "![img](a.png)",
        "![",
        "](",
        "https://example.com",
        "www.a.dev。",
        "<",
        ">",
        "<b>",
        "</b>",
        "<div>\n",
        "</div>\n",
        "<details>\n",
        "</details>\n",
        "<summary>s</summary>\n",
        "<!-- ",
        " -->",
        "<pre>\n",
        "</pre>\n",
        "<br>",
        "<US tech>",
        "&amp;",
        "\\",
        "\\*",
        "[id]: https://a.dev\n",
        "[id]: ",
        "[^n]",
        "[^n]: note\n",
        "    code\n",
        "Setext\n",
        "=",
        "-",
        "+",
        "1",
        ".",
        ":",
        "!",
        "\r\n",
        "@ada",
    ];

    /// Random documents of [`FRAGMENTS`] arriving in random steps, read
    /// both ways after every step. Returns how many reads there were, how
    /// many documents moved the boundary and how many the parser cannot
    /// read.
    fn random(seed: u64, documents: usize) -> (usize, usize, usize) {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        let mut rng = Rng(seed);
        let parsers = [
            parser(true),
            parser(true),
            parser(false),
            Parser::new().options(MarkdownOptions {
                streaming: true,
                math: false,
                html: false,
                alerts: false,
                frontmatter: true,
                ..MarkdownOptions::default()
            }),
            parser(true).extension(MarkdownExtension::pattern("mention", r"@(\w+)")),
        ];
        let (mut reads, mut moved, mut panicked) = (0, 0, 0);
        for _ in 0..documents {
            let parser = &parsers[rng.below(parsers.len())];
            let count = 4 + rng.below(60);
            let source: String = (0..count)
                .map(|_| FRAGMENTS[rng.below(FRAGMENTS.len())])
                .collect();
            let longest = 1 + rng.below(16);
            let mut incremental = Incremental::default();
            let mut advanced = false;
            let mut end = 0;
            while end < source.len() {
                end = (end + 1 + rng.below(longest)).min(source.len());
                while !source.is_char_boundary(end) {
                    end += 1;
                }
                let text = &source[..end];
                // `markdown-rs` panics on a few inputs (an unwrap in its
                // tree builder): a text it cannot read whole says nothing
                // about reading it in parts, and the text after it is
                // another document.
                let Ok(whole) = catch_unwind(AssertUnwindSafe(|| parser.markdown(text))) else {
                    panicked += 1;
                    break;
                };
                let read = catch_unwind(AssertUnwindSafe(|| {
                    incremental.parse(parser, &shared(text)).document()
                }));
                assert_eq!(
                    read.ok().as_ref(),
                    Some(&whole),
                    "seed {seed}, {:?}: {text:?} of {source:?}",
                    parser.options
                );
                reads += 1;
                // A later definition may discard a boundary reached earlier.
                advanced |= incremental.boundary() > 0;
            }
            moved += usize::from(advanced);
        }
        (reads, moved, panicked)
    }

    /// `before`, then `after` that replaces part of it, read by one
    /// [`Incremental`] and by `parser` whole: the documents are the same.
    #[track_caller]
    fn edit(parser: &Parser, incremental: &mut Incremental, before: &str, after: &str) {
        for text in [before, after] {
            assert_eq!(
                incremental.parse(parser, &shared(text)).document(),
                parser.markdown(text),
                "{text:?} after {before:?}"
            );
        }
    }

    /// Texts with definitions edited anywhere, each edit read around what
    /// changed when it can be (`Edit`), as one parse of the whole text.
    #[test]
    fn edits_of_texts_with_definitions() {
        let footnotes_first = format!("{FOOTNOTES}\n{DEFINITIONS}");
        let typical = format!(
            "{TYPICAL}.\n\n{DEFINITIONS}\n## Section\n\nNote[^a] and [docs].\n\n[^a]: A [docs] note.\n\nLast.\n"
        );
        let edits: [fn(&str, usize) -> String; 6] = [
            |t, at| format!("{}x{}", &t[..at], &t[at..]),
            |t, at| format!("{}\n\n{}", &t[..at], &t[at..]),
            |t, at| format!("{}[docs]{}", &t[..at], &t[at..]),
            |t, at| format!("{}[^a]{}", &t[..at], &t[at..]),
            |t, at| format!("{}# {}", &t[..at], &t[at..]),
            |t, at| {
                let end = (at + 7).min(t.len());
                let end = (end..=t.len()).find(|&e| t.is_char_boundary(e)).unwrap();
                format!("{}{}", &t[..at], &t[end..])
            },
        ];
        for source in [
            DEFINITIONS,
            FOOTNOTES,
            footnotes_first.as_str(),
            typical.as_str(),
        ] {
            for streaming in [true, false] {
                let parser = parser(streaming);
                let mut incremental = Incremental::default();
                for at in (0..=source.len()).filter(|&at| source.is_char_boundary(at)) {
                    for edited in &edits {
                        edit(&parser, &mut incremental, source, &edited(source, at));
                    }
                }
            }
        }
    }

    /// Random documents of [`FRAGMENTS`] with a definition, a random part
    /// replaced by random fragments, read both ways.
    #[test]
    fn random_edits() {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        let mut rng = Rng(0x2545_F491_4F6C_DD1D);
        for _ in 0..3000 {
            let parser = parser(rng.below(2) == 0);
            let piece = |rng: &mut Rng, count: usize| -> String {
                (0..count)
                    .map(|_| FRAGMENTS[rng.below(FRAGMENTS.len())])
                    .collect()
            };
            let count = 4 + rng.below(40);
            let mut source = piece(&mut rng, count);
            source.push_str("\n\n[id]: https://a.dev\n\n[^n]: note\n");
            let mut incremental = Incremental::default();
            for _ in 0..4 {
                let mut at = rng.below(source.len() + 1);
                while !source.is_char_boundary(at) {
                    at -= 1;
                }
                let mut end = (at + rng.below(12)).min(source.len());
                while !source.is_char_boundary(end) {
                    end += 1;
                }
                let count = rng.below(3);
                let replaced = format!(
                    "{}{}{}",
                    &source[..at],
                    piece(&mut rng, count),
                    &source[end..]
                );
                let Ok(whole) = catch_unwind(AssertUnwindSafe(|| parser.markdown(&replaced)))
                else {
                    break;
                };
                let read = incremental.parse(&parser, &shared(&source)).document();
                assert_eq!(read, parser.markdown(&source), "{source:?}");
                let read = incremental.parse(&parser, &shared(&replaced)).document();
                assert_eq!(read, whole, "{replaced:?} after {source:?}");
                source = replaced;
            }
        }
    }

    /// An edit of a long text with definitions parses the blocks around it
    /// and the definitions, not the whole text (the `MarkdownDefinitions`
    /// bench: 40 KB, a word near its start replaced back and forth).
    #[test]
    fn edits_parse_around_the_change() {
        use super::super::LONGEST_PARSE;
        let section = "## Part\n\nSome **bold** text with `code`, [docs] and a note[^a].\n\n";
        let body = section.repeat(40_000 / section.len() + 1);
        let source =
            format!("{body}[docs]: https://example.com/guide\n\n[^a]: A note with [docs].");
        let middle = source.len() / 2;
        let middle = middle + source[middle..].find("Some").unwrap();
        let near_end = source.rfind("Some").unwrap();
        for streaming in [true, false] {
            let parser = parser(streaming);
            let mut incremental = Incremental::default();
            incremental.parse(&parser, &shared(&source));
            for at in [source.find("Some").unwrap(), middle, near_end] {
                let replaced = format!("{}More{}", &source[..at], &source[at + 4..]);
                for text in [&replaced, &source] {
                    LONGEST_PARSE.with(|longest| longest.set(0));
                    let read = incremental.parse(&parser, &shared(text)).document();
                    let longest = LONGEST_PARSE.with(|longest| longest.get());
                    assert!(
                        longest < 300,
                        "one parse read {longest} of {} bytes",
                        text.len()
                    );
                    assert_eq!(read, parser.markdown(text));
                }
            }
        }
    }

    /// More text at the end of a long text with definitions is read around
    /// the end (`Edit`), a new heading included, not the whole text on every
    /// update.
    #[test]
    fn appends_after_definitions_parse_around_the_end() {
        use super::super::LONGEST_PARSE;
        let section = "## Part\n\nSome **bold** text with `code`, [docs] and a note[^a].\n\n";
        let body = section.repeat(40_000 / section.len() + 1);
        let source =
            format!("[docs]: https://example.com/guide\n\n[^a]: A note with [docs].\n\n{body}");
        let more =
            "## Late part\n\nMore text about [docs], arriving a few bytes at a time.\n\nThe end.";
        for streaming in [true, false] {
            let parser = parser(streaming);
            let mut incremental = Incremental::default();
            incremental.parse(&parser, &shared(&source));
            let mut end = 0;
            while end < more.len() {
                end = (end + 5).min(more.len());
                let text = format!("{source}{}", &more[..end]);
                LONGEST_PARSE.with(|longest| longest.set(0));
                let read = incremental.parse(&parser, &shared(&text)).document();
                let longest = LONGEST_PARSE.with(|longest| longest.get());
                assert!(
                    longest < 1_000,
                    "one parse read {longest} of {} bytes at {end}",
                    text.len()
                );
                assert_eq!(read, parser.markdown(&text), "{:?}", &more[..end]);
            }
        }
    }

    /// A footnote's headings are slugged after every block's: a heading
    /// added at the end changes their anchors, so the text is read whole.
    #[test]
    fn appended_headings_renumber_the_footnotes_headings() {
        let source = "See the note[^a].\n\n[^a]: # Part\n\n    Its text.\n\nText.\n\n";
        for streaming in [true, false] {
            let parser = parser(streaming);
            let mut incremental = Incremental::default();
            for more in [
                "",
                "# Pa",
                "# Part",
                "# Part\n\nAfter.",
                "# Part\n\nAfter.\n\n## Part",
            ] {
                let text = format!("{source}{more}");
                assert_eq!(
                    incremental.parse(&parser, &shared(&text)).document(),
                    parser.markdown(&text),
                    "{text:?}"
                );
            }
        }
        grows(&format!("{source}# Part\n\nAfter.\n\n## Part\n\nEnd."));
    }

    #[test]
    fn random_documents() {
        let (reads, moved, _) = random(0x9E37_79B9_7F4A_7C15, 400);
        assert!(reads > 4000 && moved > 100, "{reads} reads, {moved} moved");
    }

    /// The same over many more documents (`cargo test --release -p nsh-base
    /// random_documents_at_length -- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn random_documents_at_length() {
        // The parser's own panics are expected here: not printed.
        let hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        let mut failed = None;
        for seed in 1..=16u64 {
            let run = std::panic::catch_unwind(|| {
                random(seed.wrapping_mul(0x2545_F491_4F6C_DD1D), 20_000)
            });
            match run {
                Ok((reads, moved, panicked)) => println!(
                    "seed {seed}: {reads} reads, the boundary moved in {moved} documents, the \
                     parser panicked on {panicked}"
                ),
                Err(failure) => {
                    // The hook that prints it is off.
                    if let Some(message) = failure.downcast_ref::<String>() {
                        println!("seed {seed}: {message}");
                    }
                    failed = Some(failure);
                    break;
                }
            }
        }
        std::panic::set_hook(hook);
        if let Some(failure) = failed {
            std::panic::resume_unwind(failure);
        }
    }

    fn reply(bytes: usize) -> String {
        let section = "## Section\n\nSome **bold** text with `code`, a [link](https://example.com) and $x^2$.\n\n- item one\n- item two with *emphasis*\n\n```rust\nfn main() { println!(\"hi\"); }\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n> [!NOTE]\n> A note.\n\n";
        section.repeat(bytes / section.len() + 1)[..bytes].to_owned()
    }

    /// A reply whose code has `]:`, which is no definition.
    fn python(bytes: usize) -> String {
        let section = "## Section\n\nSome **bold** text with `code`, a [link](https://example.com) and $x^2$.\n\n- item one\n- item two with *emphasis*\n\n```python\nfor key in keys:\n    if seen[key]:\n        total += counts[key]\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n> [!NOTE]\n> A note.\n\n";
        section.repeat(bytes / section.len() + 1)[..bytes].to_owned()
    }

    fn table(rows: usize) -> String {
        let mut text =
            String::from("Here are the fields:\n\n| Name | Type | Notes |\n|---|---|---|\n");
        for n in 0..rows {
            text.push_str(&format!("| `field_{n}` | `Option<u32>` | see `docs` |\n"));
        }
        text
    }

    fn list(items: usize) -> String {
        let mut text = String::from("Intro.\n\n");
        for n in 0..items {
            text.push_str(&format!("- `item_{n}`: calls `foo()` then `bar()`\n"));
        }
        text
    }

    fn program(lines: usize) -> String {
        let mut text = String::from("Here is the program:\n\n```rust\n");
        for n in 0..lines {
            text.push_str(&format!(
                "    let value_{n} = compute(&items[{n}], Some(\"x\"))?;\n"
            ));
        }
        text.push_str("```\n");
        text
    }

    /// The time of a stream's updates: all of them, and the last ten.
    #[derive(Default)]
    struct Updates {
        total: f64,
        last: Vec<f64>,
    }

    impl Updates {
        fn add(&mut self, start: std::time::Instant) {
            let ms = start.elapsed().as_secs_f64() * 1000.0;
            self.total += ms;
            self.last.push(ms);
            if self.last.len() > 10 {
                self.last.remove(0);
            }
        }

        fn cell(&self) -> String {
            let last = self.last.iter().sum::<f64>() / self.last.len().max(1) as f64;
            format!("{:>8.1} / {:>6.3}", self.total, last)
        }
    }

    /// A fresh set or one update after an untimed set. Alternate the two
    /// readers, and keep document comparison and destruction out of timing.
    fn bench_set(parser: &Parser, before: Option<&str>, source: &str) -> [f64; 2] {
        use std::{hint::black_box, time::Instant};
        let source = shared(source);
        let before = before.map(shared);
        let prepare = || {
            let mut incremental = Incremental::default();
            if let Some(before) = &before {
                black_box(incremental.parse(parser, before));
            }
            incremental
        };
        assert_eq!(
            prepare().parse(parser, &source).document(),
            parser.markdown(&source)
        );
        let mut ms = [0.0; 2];
        for run in 0..30 {
            let mut incremental = prepare();
            for reader in [run % 2, 1 - run % 2] {
                let start = Instant::now();
                if reader == 0 {
                    let read = black_box(parser.markdown(black_box(&source)));
                    ms[reader] += start.elapsed().as_secs_f64() * 1000.0;
                    drop(read);
                } else {
                    let read = black_box(incremental.parse(parser, black_box(&source)));
                    ms[reader] += start.elapsed().as_secs_f64() * 1000.0;
                    drop(read);
                }
            }
        }
        ms.map(|ms| ms / 30.0)
    }

    /// An edit of a 40 KB text with definitions (the `MarkdownDefinitions`
    /// bench), read whole and around the change (`Edit`).
    /// `cargo test --release -p nsh-base --lib bench_edit -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_edit() {
        let section = "## Part\n\nSome **bold** text with `code`, [docs] and a note[^a].\n\n";
        let body = section.repeat(40_000 / section.len() + 1);
        let source =
            format!("{body}[docs]: https://example.com/guide\n\n[^a]: A note with [docs].");
        let middle = source.len() / 2;
        let middle = middle + source[middle..].find("Some").unwrap();
        println!("mean ms of 30 runs; setup, comparison and drop excluded");
        for streaming in [true, false] {
            let parser = parser(streaming);
            for (name, at) in [
                ("near the start", source.find("Some").unwrap()),
                ("in the middle", middle),
                ("near the end", source.rfind("Some").unwrap()),
            ] {
                let replaced = format!("{}More{}", &source[..at], &source[at + 4..]);
                let [whole, kept] = bench_set(&parser, Some(&source), &replaced);
                println!(
                    "{name:<15} streaming {streaming:<5} | whole {whole:>7.3} | edit {kept:>7.3}"
                );
            }
        }
    }

    /// `cargo test --release -p nsh-base --lib bench_streaming_set -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_streaming_set() {
        let mut body = reply(40_000);
        // End at a complete section: a truncated fence would hide the
        // definitions from both readers and measure the wrong case.
        body.truncate(body.rfind("\n\n## Section\n").unwrap());
        body.push_str("\n\nSee [docs] and note[^a].\n\nBefore definitions.\n\n");
        println!("mean ms of 30 runs; setup, comparison and drop excluded");
        println!(
            "{:<15} {:<16} {:>9} {:>7} | {:>11} | {:>11}",
            "definitions", "update", "streaming", "bytes", "whole", "kept"
        );
        for streaming in [false, true] {
            let parser = parser(streaming);
            for (name, definitions) in [
                ("none", ""),
                ("literal markers", "`[docs]: /guide` and `[^a]: note`"),
                ("link", "[docs]: https://example.com/guide"),
                ("footnote", "[^a]: A note"),
                (
                    "link + footnote",
                    "[docs]: https://example.com/guide\n\n[^a]: A note",
                ),
            ] {
                let source = format!("{body}{definitions}");
                let replaced = format!("# Previous\n\n{source}");
                let continued = format!("{source}/more");
                for (update, before, text) in [
                    ("first set", None, source.as_str()),
                    ("replace", Some(replaced.as_str()), source.as_str()),
                    ("late definition", Some(body.as_str()), source.as_str()),
                    ("tail grows", Some(source.as_str()), continued.as_str()),
                ] {
                    if definitions.is_empty() && matches!(update, "late definition" | "tail grows")
                    {
                        continue;
                    }
                    let [whole, kept] = bench_set(&parser, before, text);
                    println!(
                        "{name:<15} {update:<16} {streaming:>9} {:>7} | {whole:>11.3} | {kept:>11.3}",
                        text.len()
                    );
                }
            }
            // The first late definition can follow a large tail that
            // cannot be split: the tail is not read before the whole text.
            let before = format!("{body}{}", "> A quoted paragraph.\n>\n".repeat(1600));
            let source = format!("{before}> [docs]: /guide");
            let [whole, kept] = bench_set(&parser, Some(&before), &source);
            println!(
                "{:<15} {:<16} {streaming:>9} {:>7} | {whole:>11.3} | {kept:>11.3}",
                "link in quote",
                "late definition",
                source.len()
            );
        }
    }

    /// What a `TextView` does with its Markdown on each update of a reply
    /// arriving 24 bytes at a time, up to the rows: reading the text, then
    /// the document's and the blocks' memos (their value made and compared
    /// with the one before). `whole` is what it did before it kept what it
    /// read: every update parses the whole text, copies its blocks and
    /// compares them all.
    ///
    /// `cargo test --release -p nsh-base bench_streaming -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_streaming() {
        use std::{hint::black_box, time::Instant};
        let parser = parser(true);
        println!("total ms over the stream / average ms of the last 10 updates");
        println!(
            "{:<26} {:>7} | {:>17} | {:>17} | {:>17} | {:>17}",
            "reply", "updates", "whole: parse", "whole: all", "kept: parse", "kept: all"
        );
        for (name, source) in [
            ("typical, 20 KB", reply(20_000)),
            ("typical, 40 KB", reply(40_000)),
            (
                "a definition first, 40 KB",
                format!("[docs]: https://example.com/guide\n\n{}", reply(40_000)),
            ),
            ("`]:` in its code, 20 KB", python(20_000)),
            ("`]:` in its code, 40 KB", python(40_000)),
            ("ends in a 400-row table", table(400)),
            ("ends in a 400-item list", list(400)),
            ("ends in 400 lines of code", program(400)),
        ] {
            let mut cuts: Vec<usize> = (24..source.len()).step_by(24).collect();
            cuts.push(source.len());
            let mut whole_parse = Updates::default();
            let mut whole = Updates::default();
            let mut document = Document::default();
            let mut blocks: Vec<(usize, Block)> = Vec::new();
            for &cut in &cuts {
                let text = &source[..cut];
                let start = Instant::now();
                let read = parser.markdown(text);
                whole_parse.add(start);
                black_box(read == document);
                let rows: Vec<(usize, Block)> = read.blocks.iter().cloned().enumerate().collect();
                black_box(rows == blocks);
                whole.add(start);
                document = read;
                blocks = rows;
            }
            let mut kept_parse = Updates::default();
            let mut kept = Updates::default();
            let mut incremental = Incremental::default();
            let mut document = Parsed::default();
            let mut blocks: Vec<(usize, SharedBlock)> = Vec::new();
            for &cut in &cuts {
                // The view is given a string that is shared already.
                let text = shared(&source[..cut]);
                let start = Instant::now();
                let read = incremental.parse(&parser, &text);
                kept_parse.add(start);
                black_box(read == document);
                let rows: Vec<(usize, SharedBlock)> =
                    read.blocks.iter().cloned().enumerate().collect();
                black_box(rows == blocks);
                kept.add(start);
                document = read;
                blocks = rows;
            }
            assert_eq!(document.document(), parser.markdown(&source));
            println!(
                "{name:<26} {:>7} | {} | {} | {} | {}",
                cuts.len(),
                whole_parse.cell(),
                whole.cell(),
                kept_parse.cell(),
                kept.cell()
            );
        }
    }

    /// Sections of a heading, a paragraph with bold words and a link, and
    /// a list of two items, about 50 bytes a block.
    fn sections(bytes: usize) -> String {
        let mut text = String::with_capacity(bytes + 200);
        let mut n = 0;
        while text.len() < bytes {
            n += 1;
            text.push_str(&format!(
                "## Section {n}\n\nSome **bold** text and a [link](https://example.com/{n}), with a few more words in each paragraph.\n\n- the first item of the list\n- the second item\n\n"
            ));
        }
        text
    }

    /// `cargo test --release -p nsh-base --lib bench_long_texts -- --ignored
    /// --nocapture`: a long text given at once, read in one parse and in
    /// steps (`Parser::markdown`), ms, the minimum of three; without a
    /// plugin and with one that reads paragraphs, headings, code, formulas
    /// and tables ([`Where`]). The numbers are in `docs/dev/performance.md`.
    #[test]
    #[ignore]
    fn bench_long_texts() {
        use std::time::Instant;
        let bare = Parser::new();
        let plugged = Parser::new().plugin(Where);
        println!("ms to read, in one parse / in steps: without a plugin | with one");
        let mut cases: Vec<(String, String)> = [190, 475, 950, 1_900]
            .into_iter()
            .map(|kb| (format!("sections, {kb} KB"), sections(kb * 1_000)))
            .collect();
        cases.extend([
            ("typical reply, 950 KB".to_owned(), reply(950_000)),
            ("typical reply, 1,900 KB".to_owned(), reply(1_900_000)),
            ("one table, 20,000 rows".to_owned(), table(20_000)),
            ("one list, 20,000 items".to_owned(), list(20_000)),
            ("one code block, 20,000 lines".to_owned(), program(20_000)),
            (
                "short code, then 20,000 rows".to_owned(),
                format!("Intro.\n\n```rust\nshort();\n```\n\n{}", table(20_000)),
            ),
        ]);
        for (name, source) in cases {
            let time = |read: &dyn Fn() -> Document| {
                (0..3)
                    .map(|_| {
                        let start = Instant::now();
                        let document = read();
                        let ms = start.elapsed().as_secs_f64() * 1000.0;
                        drop(document);
                        ms
                    })
                    .fold(f64::MAX, f64::min)
            };
            let mut cells = Vec::new();
            for parser in [&bare, &plugged] {
                let whole = time(&|| parse_whole(parser, &source));
                let steps = time(&|| super::super::parse(parser, &source));
                assert_eq!(
                    super::super::parse(parser, &source),
                    parse_whole(parser, &source)
                );
                cells.push(format!("{whole:>9.1} / {steps:>9.1}"));
            }
            println!(
                "{name:<30} {:>5} KB | {} | {}",
                source.len() / 1000,
                cells[0],
                cells[1]
            );
        }
    }

    #[test]
    #[ignore = "a benchmark"]
    fn bench_streaming_non_paragraph() {
        use std::{hint::black_box, time::Instant};

        let parser = parser(true);
        let heading_code = {
            let sec = "## Section\n\n```rust\nfn main() {\n    println!(\"hello\");\n}\n```\n\n";
            sec.repeat(40_000 / sec.len() + 1)[..40_000].to_owned()
        };
        let heading_list = {
            let sec =
                "## Section\n\n- item one with `code`\n- item two with **bold**\n- item three\n\n";
            sec.repeat(40_000 / sec.len() + 1)[..40_000].to_owned()
        };
        let heading_then_code = {
            let mut s = String::from("## Implementation\n\n```rust\n");
            for n in 0..400 {
                s.push_str(&format!(
                    "    let value_{n} = compute(&items[{n}], Some(\"x\"))?;\n"
                ));
            }
            s.push_str("```\n");
            s
        };
        let heading_then_list = {
            let mut s = String::from("## Checklist\n\n");
            for n in 0..400 {
                s.push_str(&format!("- `item_{n}`: calls `foo()` then `bar()`\n"));
            }
            s
        };
        let heading_then_table = {
            let mut s = String::from("## Fields\n\n| Name | Type | Notes |\n|---|---|---|\n");
            for n in 0..400 {
                s.push_str(&format!("| `field_{n}` | `Option<u32>` | see `docs` |\n"));
            }
            s
        };
        let def_heading_code = format!("[docs]: https://example.com/guide\n\n{heading_code}");

        println!("non-paragraph streaming (24-byte chunks): total ms / avg last 10 updates ms");
        for (name, source) in [
            ("heading+code 40 KB", heading_code),
            ("heading+list 40 KB", heading_list),
            ("heading -> 400-line code", heading_then_code),
            ("heading -> 400-item list", heading_then_list),
            ("heading -> 400-row table", heading_then_table),
            ("def + heading+code 40 KB", def_heading_code),
        ] {
            let mut cuts: Vec<usize> = (24..source.len()).step_by(24).collect();
            cuts.push(source.len());
            let mut updates = Updates::default();
            let mut incremental = Incremental::default();
            let mut document = Parsed::default();
            for &cut in &cuts {
                let text = shared(&source[..cut]);
                let start = Instant::now();
                let read = incremental.parse(&parser, &text);
                black_box(&read);
                updates.add(start);
                document = read;
            }
            assert_eq!(document.document(), parser.markdown(&source));
            println!(
                "{name:<26} {:>6} updates | {} ms | boundary={}",
                cuts.len(),
                updates.cell(),
                incremental.boundary()
            );
        }
    }

    #[test]
    fn non_paragraph_blocks_advance_boundary_and_activate_tail_checkpoints() {
        // Alternating headings and fenced code blocks settle continuously.
        let heading_code =
            "## One\n\n```rust\nfn a() {}\n```\n\n## Two\n\n```rust\nfn b() {}\n```\n\n## Three\n";
        assert_eq!(grows(heading_code), heading_code.find("## Three").unwrap());

        // Alternating headings and lists settle once the next heading closes the list.
        let heading_list = "## One\n\n- a\n- b\n\n## Two\n\n- c\n- d\n";
        assert_eq!(grows(heading_list), heading_list.find("- c").unwrap());

        // A heading before a long fenced code block, list, or table settles so
        // the strict tail checkpoint activates.
        let p = parser(true);
        let mut inc_code = Incremental::default();
        let code_src = "## Code\n\n```rust\nlet x = 1;\nlet y = 2;\n";
        assert_eq!(
            inc_code.parse(&p, &shared(code_src)).document(),
            parse_whole(&p, code_src)
        );
        assert_eq!(inc_code.boundary(), code_src.find("```rust").unwrap());
        let code_more = format!("{code_src}let z = 3;\n");
        assert_eq!(
            inc_code.parse(&p, &shared(&code_more)).document(),
            parse_whole(&p, &code_more)
        );
        assert!(inc_code.prefix.code.is_some());

        let mut inc_list = Incremental::default();
        let list_src = "## Items\n\n- first\n- second\n";
        assert_eq!(
            inc_list.parse(&p, &shared(list_src)).document(),
            parse_whole(&p, list_src)
        );
        assert_eq!(inc_list.boundary(), list_src.find("- first").unwrap());
        let list_more = format!("{list_src}- third\n");
        assert_eq!(
            inc_list.parse(&p, &shared(&list_more)).document(),
            parse_whole(&p, &list_more)
        );
        assert!(inc_list.prefix.list.is_some());

        let mut inc_table = Incremental::default();
        let table_src = "## Table\n\n| A | B |\n|---|---|\n| 1 | 2 |\n";
        assert_eq!(
            inc_table.parse(&p, &shared(table_src)).document(),
            parse_whole(&p, table_src)
        );
        assert_eq!(inc_table.boundary(), table_src.find("| A |").unwrap());
        let table_more = format!("{table_src}| 3 | 4 |\n");
        assert_eq!(
            inc_table.parse(&p, &shared(&table_more)).document(),
            parse_whole(&p, &table_more)
        );
        assert!(inc_table.prefix.table.is_some());
    }

    #[test]
    fn definition_doc_with_headings_and_code_edits_incrementally() {
        use super::super::LONGEST_PARSE;

        let sec = "## Section\n\n```rust\nfn main() {}\n```\n\n";
        let body = sec.repeat(200);
        let source =
            format!("[docs]: https://example.com/guide\n\n{body}## Tail\n\n```rust\nlet a = 1;\n");
        let more = format!("{source}let b = 2;\n```\n");
        for streaming in [false, true] {
            let p = parser(streaming);
            let mut inc = Incremental::default();
            assert_eq!(
                inc.parse(&p, &shared(&source)).document(),
                p.markdown(&source)
            );
            LONGEST_PARSE.with(|longest| longest.set(0));
            let doc = inc.parse(&p, &shared(&more)).document();
            let longest = LONGEST_PARSE.with(|longest| longest.get());
            assert_eq!(doc, p.markdown(&more));
            assert!(
                longest < 400,
                "streaming {streaming}: parsed {longest} of {} bytes",
                more.len()
            );
        }
    }

    #[test]
    #[ignore]
    fn random_non_definition_documents_at_length() {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        let mut hook = Some(std::panic::take_hook());
        std::panic::set_hook(Box::new(|_| {}));
        let non_def: Vec<&str> = FRAGMENTS
            .iter()
            .copied()
            .filter(|f| !f.contains("]:"))
            .collect();
        let mut rng = Rng(0x2545_F491_4F6C_DD1D);
        let parsers = [parser(true), parser(false)];
        let (mut reads, mut moved, mut panicked) = (0usize, 0usize, 0usize);
        for _ in 0..50_000 {
            let count = 4 + rng.below(36);
            let mut source = String::new();
            for _ in 0..count {
                source.push_str(non_def[rng.below(non_def.len())]);
            }
            let parser = &parsers[rng.below(parsers.len())];
            let mut incremental = Incremental::default();
            let mut advanced = false;
            let mut end = 0;
            let longest = 1 + rng.below(24);
            while end < source.len() {
                end = (end + 1 + rng.below(longest)).min(source.len());
                while !source.is_char_boundary(end) {
                    end += 1;
                }
                let text = &source[..end];
                let Ok(whole) = catch_unwind(AssertUnwindSafe(|| parser.markdown(text))) else {
                    panicked += 1;
                    break;
                };
                let read = incremental.parse(parser, &shared(text)).document();
                if read != whole {
                    if let Some(h) = hook.take() {
                        std::panic::set_hook(h);
                    }
                    assert_eq!(read, whole, "{:?}: {text:?} of {source:?}", parser.options);
                }
                reads += 1;
                advanced |= incremental.boundary() > 0;
            }
            moved += usize::from(advanced);
        }
        if let Some(h) = hook.take() {
            std::panic::set_hook(h);
        }
        println!(
            "50,000 non-def random docs: {reads} reads, boundary moved in {moved} docs, parser panicked on {panicked}"
        );
    }

    #[test]
    fn math_streaming_without_tex_delimiters_matches_whole_parse() {
        let prose = "Intro paragraph.\n\nSecond paragraph with **bold** and `code`.\n\n```rust\nlet x = 1;\n```\n\nFinal paragraph.\n";
        for streaming in [true, false] {
            let p = parser(streaming);
            let read = grow_whole(&p, prose, 5);
            assert_eq!(read.boundary(), prose.rfind("Final paragraph.").unwrap());
        }

        // A fence inside `$$` is seen as open by `latex::rewrite_lines`, so
        // even before `\(` arrives the boundary must not move past `$$`.
        let fenced_math = "Intro.\n\n$$\n```\n$$\n\nAfter.\n\n\\(x\\)\n";
        for streaming in [true, false] {
            let p = parser(streaming);
            let read = grow_whole(&p, fenced_math, 3);
            assert_eq!(read.boundary(), fenced_math.find("$$\n```\n$$").unwrap());
        }
    }
}
