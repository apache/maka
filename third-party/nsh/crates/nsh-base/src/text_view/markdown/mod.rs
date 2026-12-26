//! Markdown into a [`Document`]: `markdown-rs`'s syntax tree (CommonMark,
//! GitHub's extensions, math, front matter, MDX) read into the document
//! model, with the parser's options, declared extensions and plugins.
//!
//! The source goes through four steps: the end of a streamed reply is
//! repaired (`streaming.rs`), TeX's `\(…\)` and `\[…\]` are rewritten as
//! dollars (`latex.rs`), declared containers are cut out (`container.rs`)
//! (syntax `markdown-rs` lacks), then each Markdown part is parsed, with
//! bare URLs ending where CJK text starts (`autolink.rs`) and emphasis
//! beside CJK text read as the CJK-friendly rule reads it (`cjk.rs`), and
//! its tree converted. Definitions and footnotes are
//! collected from the trees first, so references resolve wherever they
//! stand and footnotes are numbered by their first reference.
//!
//! A view whose text grows at its end (a reply still arriving) reads it
//! from where it can still change and keeps the blocks before
//! (`incremental.rs`); a long text is read in parts the same way. Both are
//! held to [`parse_whole`], which reads a whole text in one parse.

mod anchors;
mod autolink;
mod cjk;
pub(crate) mod container;
mod incremental;
mod latex;
mod mapped;
mod offsets;
pub(super) mod source;
mod streaming;
#[cfg(test)]
mod tests;

use std::{
    borrow::Cow,
    collections::HashMap,
    ops::{Deref, Range},
};

use markdown::{
    ParseOptions,
    mdast::{self, AlignKind, AttributeContent, AttributeValue, Node},
};

pub(crate) use self::incremental::Incremental;
pub use self::incremental::MarkdownStream;
#[cfg(test)]
pub(crate) use self::incremental::{Parsed, SharedBlock};
use self::{container::Segment, mapped::Source, offsets::Inserted};
use super::{
    Parser,
    common::{self, Slugger},
    document::{
        Alert, Block, CodeBlock, ColumnAlign, CustomNode, Document, Footnote, Image, Inline,
        ListItem, Table, TableCell, fill_row, inline_text,
    },
    extension::{ConversionId, ParseContext, ReadChildren},
    html,
};
use crate::{
    mdast_parse::to_mdast,
    mdast_tree::{Mdast, plain_text},
};

/// How deep blocks and inline content are read: deeper content is text.
const MAX_DEPTH: usize = 32;

/// A whole-source fallback and parsed blocks have different logical owners.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ProjectionKind {
    LiteralWholeDocument,
    #[default]
    Parsed,
}

/// One native publication: the document and the ranges of its actual root rows.
/// This is not part of the app-authored document or the JS document format.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Projection {
    pub(super) document: Document,
    pub(super) kind: ProjectionKind,
    /// Original UTF-8 bytes captured by this parse, before lexical repair.
    pub(super) raw_len: u64,
    /// One interval set per block, then one for the combined footnotes row.
    pub(super) rows: std::sync::Arc<[Vec<Range<u64>>]>,
}

impl Deref for Projection {
    type Target = Document;

    fn deref(&self) -> &Document {
        &self.document
    }
}

/// Markdown `source` read with `parser`'s options, extensions and plugins:
/// the document [`parse_whole`] makes of it, a long text read a part at a
/// time where nothing after a part changes it (`incremental.rs`).
pub(crate) fn parse(parser: &Parser, source: &str) -> Document {
    incremental::parse_long(parser, source).unwrap_or_else(|| parse_whole(parser, source))
}

/// Markdown `source` read in one parse.
pub(crate) fn parse_whole(parser: &Parser, source: &str) -> Document {
    parse_whole_in(parser, source, ConversionId::next())
}

/// [`parse_whole`] as part of conversion `conversion` (what plugins are
/// told).
fn parse_whole_in(parser: &Parser, source: &str, conversion: ConversionId) -> Document {
    project_at(parser, source, false, conversion, 0).document
}

pub(super) fn project(parser: &Parser, source: &str, mapped: bool) -> Projection {
    project_at(parser, source, mapped, ConversionId::next(), 0)
}

fn project_in(parser: &Parser, source: &str, mapped: bool, conversion: ConversionId) -> Projection {
    project_at(parser, source, mapped, conversion, 0)
}

fn project_at(
    parser: &Parser,
    source: &str,
    mapped: bool,
    conversion: ConversionId,
    depth: usize,
) -> Projection {
    let raw_len = source.len() as u64;
    let source = prepare(parser, Source::original(source).normalize());

    let segments = if parser.extensions.iter().any(|e| e.container.is_some()) {
        container::split(&source, &parser.extensions, depth)
    } else {
        vec![Segment::Markdown(0..source.len())]
    };
    let mut trees = Vec::new();
    parse_trees(parser, &source, &segments, &mut trees);
    // `markdown-rs` resolves a reference only to a definition of the same
    // parse: parts a container cut apart are read again with the
    // document's definitions after them.
    if trees.len() > 1 {
        let definitions = definitions(&trees);
        if !definitions.is_empty() {
            let mut ranges = Vec::new();
            markdown_ranges(&segments, &mut ranges);
            trees = ranges
                .iter()
                .map(|r| {
                    let mut text = source.slice(r.clone());
                    text.push("\n\n");
                    text.append(&definitions);
                    tree(parser, text, r.start == 0)
                })
                .collect();
        }
    }

    if trees.is_empty() {
        trees.push(tree(parser, Source::default(), true));
    }
    let mut converter = Converter::new(parser, &source, &trees, mapped, conversion);
    converter.depth = depth;
    let mut blocks = Vec::new();
    let mut rows = Vec::new();
    let mut next = 0;
    converter.segments(
        &segments,
        &trees,
        &mut next,
        &mut blocks,
        mapped.then_some(&mut rows),
    );
    let (footnotes, footnote_ranges) = converter.footnotes();
    if mapped && !footnotes.is_empty() {
        rows.push(footnote_ranges);
    }
    Projection {
        document: Document { blocks, footnotes },
        kind: ProjectionKind::Parsed,
        raw_len,
        rows: rows.into(),
    }
}

/// Markdown `source` (its line endings `\n`) as it is parsed: the end of a
/// streamed reply repaired, TeX's delimiters rewritten. Positions in the
/// syntax tree, and so what plugins read, are offsets in it.
fn prepare(parser: &Parser, mut source: Source) -> Source {
    if parser.options.streaming {
        source = streaming::repair_mapped(source);
    }
    if parser.options.math {
        source = latex::rewrite_mapped(source);
    }
    source
}

/// A Markdown part of the source and its syntax tree, whose positions are
/// offsets in it.
struct Tree {
    source: Source,
    root: Mdast,
}

pub(super) fn syntax(parser: &Parser, source: &str) -> Node {
    let mut tree = tree(parser, Source::original(source), true);
    std::mem::replace(
        &mut tree.root.0,
        Node::Root(mdast::Root {
            children: Vec::new(),
            position: None,
        }),
    )
}

fn parse_trees(parser: &Parser, source: &Source, segments: &[Segment], out: &mut Vec<Tree>) {
    for segment in segments {
        match segment {
            Segment::Markdown(range) => {
                // Front matter is only the document's first lines.
                out.push(tree(parser, source.slice(range.clone()), range.start == 0));
            }
            Segment::Container(container) => parse_trees(parser, source, &container.children, out),
        }
    }
}

/// Markdown `source` parsed (`first`: the document's start). What is inserted
/// before parsing (ends of bare URLs, marks beside emphasis, escapes of
/// prose `$`) is taken out of the tree again (`offsets.rs`): its positions
/// are offsets in `source`.
fn tree(parser: &Parser, source: Source, first: bool) -> Tree {
    let mut inserted = Inserted::default();
    let mut ends = Vec::new();
    let ended = if parser.options.mdx {
        // MDX has no autolink literals.
        Cow::Borrowed(&*source)
    } else {
        autolink::end_urls(&source, &mut ends)
    };
    inserted.insert(&ends, autolink::END.len_utf8());
    let mut marks = Vec::new();
    let marked = match cjk::mark(&ended, &mut marks) {
        Cow::Owned(marked) => Some(marked),
        Cow::Borrowed(_) => None,
    };
    let mut parsed = marked.map_or(ended, Cow::Owned);
    inserted.insert(&marks, cjk::MARK.len_utf8());
    let strip = !ends.is_empty() || !marks.is_empty();
    let mut root = Mdast(parse_tree(parser, &parsed, first));
    if parser.options.math {
        // Pairs of `$` that are prose: their opening `$` escaped, the text
        // is read again, as a whole (emphasis may span the pair); a
        // closing `$` may pair with a later one, so again until none is.
        // Defer escape validation until no prose `$` remains: intermediate
        // rounds can temporarily place an escaped `$` inside a still-open
        // prose math span, whereas at fixpoint any escape still outside
        // escapable text (inline code, autolink, or real math) is a literal
        // `\` and must be dropped.
        let mut opens = Vec::new();
        prose_math(&root, &parsed, &mut opens);
        if !opens.is_empty() {
            let base = parsed.into_owned();
            let mut escaped_dollars = Vec::new();
            let mut current = String::new();
            let mut settled = false;
            for _ in 0..32 {
                if opens.is_empty() {
                    if !retain_escapable_dollars(&root, &current, &mut escaped_dollars) {
                        settled = true;
                        break;
                    }
                } else {
                    let added: Vec<usize> = opens
                        .iter()
                        .map(|&open| to_base_offset(&escaped_dollars, open))
                        .collect();
                    escaped_dollars.extend(added);
                    escaped_dollars.sort_unstable();
                }
                current = with_escaped_dollars(&base, &escaped_dollars);
                root = Mdast(parse_tree(parser, &current, first));
                opens.clear();
                prose_math(&root, &current, &mut opens);
            }
            // Out of rounds: leftover prose may read as math, but never
            // leave a literal `\` inside inline code, autolinks, or math.
            while !settled && retain_escapable_dollars(&root, &current, &mut escaped_dollars) {
                current = with_escaped_dollars(&base, &escaped_dollars);
                root = Mdast(parse_tree(parser, &current, first));
            }
            if !escaped_dollars.is_empty() {
                inserted.insert(&escaped_dollars, 1);
            }
            parsed = Cow::Owned(current);
        }
    }
    restore_leading_escapes(&mut root, &parsed);
    if !inserted.is_empty() {
        offsets::restore(&mut root, &parsed, &inserted, strip);
    }
    drop(parsed);
    Tree { source, root }
}

/// The ranges of the Markdown parts of `segments`, in order.
fn markdown_ranges(segments: &[Segment], out: &mut Vec<std::ops::Range<usize>>) {
    for segment in segments {
        match segment {
            Segment::Markdown(range) => out.push(range.clone()),
            Segment::Container(container) => markdown_ranges(&container.children, out),
        }
    }
}

/// The source of the link and footnote definitions of `trees` (their top
/// level), each on lines of its own.
fn definitions(trees: &[Tree]) -> Source {
    let mut out = Source::default();
    for tree in trees {
        let Some(children) = tree.root.children() else {
            continue;
        };
        for node in children {
            if matches!(node, Node::Definition(_) | Node::FootnoteDefinition(_))
                && let Some(p) = node.position()
                && tree.source.get(p.start.offset..p.end.offset).is_some()
            {
                out.append(&tree.source.slice(p.start.offset..p.end.offset));
                out.push("\n\n");
            }
        }
    }
    out
}

#[cfg(test)]
thread_local! {
    /// The longest text one `markdown-rs` parse read on this thread: a long
    /// text read in parts is never parsed whole.
    static LONGEST_PARSE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many bytes `markdown-rs` parses read on this thread, in all.
    static PARSED_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many texts were shown as their source ([`source_tree`]) on this
    /// thread.
    static SOURCES_SHOWN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn parse_tree(parser: &Parser, text: &str, first: bool) -> Node {
    #[cfg(test)]
    {
        LONGEST_PARSE.with(|longest| longest.set(longest.get().max(text.len())));
        PARSED_BYTES.with(|bytes| bytes.set(bytes.get() + text.len()));
    }
    let mdx = parser.options.mdx;
    let read = to_mdast(text, options(parser, first, mdx)).or_else(|error| {
        if !mdx {
            return Err(error);
        }
        // JSX not closed yet or a stray `{`: the text is then read as
        // Markdown.
        log::debug!("TextView: MDX not read ({error}), read as Markdown");
        to_mdast(text, options(parser, first, false))
    });
    read.unwrap_or_else(|error| {
        log::warn!("TextView: Markdown shown as its source: {error}");
        source_tree(text)
    })
}

/// `text` as one paragraph of it as it is.
fn source_tree(text: &str) -> Node {
    #[cfg(test)]
    SOURCES_SHOWN.with(|shown| shown.set(shown.get() + 1));
    let last = text.rfind('\n').map_or(0, |i| i + 1);
    let position = Some(markdown::unist::Position::new(
        1,
        1,
        0,
        1 + text.bytes().filter(|&b| b == b'\n').count(),
        1 + text.len() - last,
        text.len(),
    ));
    let text = Node::Text(mdast::Text {
        value: text.to_owned(),
        position: position.clone(),
    });
    let paragraph = Node::Paragraph(mdast::Paragraph {
        children: vec![text],
        position: position.clone(),
    });
    Node::Root(mdast::Root {
        children: vec![paragraph],
        position,
    })
}

/// `markdown-rs`'s options for `parser`'s.
fn options(parser: &Parser, frontmatter: bool, mdx: bool) -> ParseOptions {
    let mut options = own_options(parser, frontmatter, mdx);
    for plugin in &parser.plugins.0 {
        plugin.configure(&mut options);
    }
    options
}

/// Whether `parser`'s plugins leave the syntax of a text as its options
/// make it: they turn no construct on or off (what else they configure,
/// as `gfm_strikethrough_single_tilde`, is read inside a paragraph).
fn plugins_keep_constructs(parser: &Parser) -> bool {
    parser.plugins.is_empty()
        || [true, false].into_iter().all(|first| {
            let mdx = parser.options.mdx;
            options(parser, first, mdx).constructs == own_options(parser, first, mdx).constructs
        })
}

/// [`options`] without the plugins'.
fn own_options(parser: &Parser, frontmatter: bool, mdx: bool) -> ParseOptions {
    let opts = &parser.options;
    let mut options = ParseOptions::gfm();
    // Single tildes occur in estimates and ranges, sometimes in the same paragraph.
    options.gfm_strikethrough_single_tilde = false;
    let c = &mut options.constructs;
    c.math_text = opts.math;
    c.math_flow = opts.math;
    c.frontmatter = frontmatter && opts.frontmatter;
    if mdx {
        // As `Constructs::mdx()`, without ESM (no parser for it here).
        c.autolink = false;
        c.code_indented = false;
        c.html_flow = false;
        c.html_text = false;
        c.mdx_expression_flow = true;
        c.mdx_expression_text = true;
        c.mdx_jsx_flow = true;
        c.mdx_jsx_text = true;
    }
    options
}

/// Formulas that are prose: `markdown-rs` pairs any two `$`, so "costs $5
/// and $10" holds a formula `5 and `. As Pandoc decides, a single `$`
/// opens a formula only before a non-space and closes one only after a
/// non-space not followed by a digit: the offsets of the opening `$` of
/// the other pairs go into `opens`, in order.
fn prose_math(node: &Node, source: &str, opens: &mut Vec<usize>) {
    prose_math_at(node, source, opens, 0);
}

fn prose_math_at(node: &Node, source: &str, opens: &mut Vec<usize>, depth: usize) {
    if depth >= MAX_DEPTH * 2 {
        return;
    }
    if let Node::InlineMath(math) = node
        && let Some(position) = &math.position
        && is_prose(source, position.start.offset, position.end.offset)
    {
        opens.push(position.start.offset);
        return;
    }
    for child in node.children().into_iter().flatten() {
        prose_math_at(child, source, opens, depth + 1);
    }
}

fn is_prose(source: &str, start: usize, end: usize) -> bool {
    let Some(literal) = source.get(start..end) else {
        return false;
    };
    if literal.starts_with("$$") {
        return false;
    }
    // Check raw source rather than `math.value`, which has surrounding spaces
    // stripped by `markdown-rs` (so `$ 5 and $` would otherwise look non-prose).
    let Some(raw) = literal.strip_prefix('$').and_then(|s| s.strip_suffix('$')) else {
        return false;
    };
    raw.starts_with(char::is_whitespace)
        || raw.ends_with(char::is_whitespace)
        || source[end..].starts_with(|c: char| c.is_ascii_digit())
}

/// `markdown-rs` starts a `Node::Text` that begins with a character escape at
/// the escaped ASCII punctuation byte rather than its preceding `\`. Restore
/// that `\` into the node's span when it sits in the gap before the node
/// (never overlapping a preceding sibling or inside an autolink).
fn restore_leading_escapes(node: &mut Node, source: &str) {
    let mut stack = vec![node];
    while let Some(node) = stack.pop() {
        if matches!(node, Node::Link(_))
            && node
                .position()
                .and_then(|p| source.get(p.start.offset..p.end.offset))
                .is_none_or(|raw| !raw.starts_with('['))
        {
            continue;
        }
        let parent_start = node.position().map_or(0, |p| p.start.offset);
        let Some(children) = node.children_mut() else {
            continue;
        };
        let mut prev_end = parent_start;
        for child in children.iter_mut() {
            if let Node::Text(text) = child
                && let Some(pos) = text.position.as_mut()
                && pos.start.offset > prev_end
                && source.as_bytes().get(pos.start.offset - 1) == Some(&b'\\')
                && source
                    .as_bytes()
                    .get(pos.start.offset)
                    .is_some_and(u8::is_ascii_punctuation)
            {
                pos.start.offset -= 1;
                pos.start.column = pos.start.column.saturating_sub(1).max(1);
            }
            if let Some(pos) = child.position() {
                prev_end = prev_end.max(pos.end.offset);
            }
        }
        stack.extend(children.iter_mut());
    }
}

fn with_escaped_dollars(base: &str, escaped_dollars: &[usize]) -> String {
    let mut out = String::with_capacity(base.len() + escaped_dollars.len());
    let mut at = 0;
    for &open in escaped_dollars {
        out.push_str(&base[at..open]);
        out.push('\\');
        at = open;
    }
    out.push_str(&base[at..]);
    out
}

fn to_base_offset(escaped_dollars: &[usize], offset: usize) -> usize {
    let mut lo = 0;
    let mut hi = escaped_dollars.len();
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if escaped_dollars[mid] + mid < offset {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    offset - lo
}

/// Drops any speculative `\` escape whose `\$` pair does not land inside a
/// `Node::Text` that decodes Markdown backslash escapes (excluding autolinks).
/// Returns `true` if any escape was dropped.
fn retain_escapable_dollars(root: &Node, source: &str, escaped_dollars: &mut Vec<usize>) -> bool {
    if escaped_dollars.is_empty() {
        return false;
    }
    let mut ranges = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        match node {
            Node::Text(_) => {
                if let Some(pos) = node.position() {
                    ranges.push(pos.start.offset..pos.end.offset);
                }
            }
            // Autolinks (`<https://…>` and GFM autolink literals) keep
            // backslashes literally inside their `Text` child.
            Node::Link(_)
                if node
                    .position()
                    .and_then(|p| source.get(p.start.offset..p.end.offset))
                    .is_none_or(|raw| !raw.starts_with('[')) => {}
            _ => {
                if let Some(children) = node.children() {
                    stack.extend(children.iter().rev());
                }
            }
        }
    }
    ranges.sort_unstable_by_key(|r| r.start);
    let prev_len = escaped_dollars.len();
    let mut idx = 0;
    escaped_dollars.retain(|&base_off| {
        // `markdown-rs` starts a leading escaped `Text` node at `$`, not `\`,
        // so check the `$` byte itself.
        let dollar_off = base_off + idx + 1;
        idx += 1;
        let pos = ranges.partition_point(|r| r.end <= dollar_off);
        ranges.get(pos).is_some_and(|r| r.contains(&dollar_off))
    });
    escaped_dollars.len() != prev_len
}

/// Reads the trees into the document.
struct Converter<'a> {
    parser: &'a Parser,
    /// The conversion it reads for (`ParseContext::conversion_id`).
    conversion: ConversionId,
    /// The source of the tree being read.
    source: &'a Source,
    /// The complete rewritten source, before container slices and appended definitions.
    document_source: &'a Source,
    mapped: bool,
    anchors: anchors::Anchors<'a>,
    prefixes: Vec<source::Prefix>,
    /// Link and image definitions by identifier.
    definitions: HashMap<&'a str, &'a mdast::Definition>,
    /// Footnote definitions by identifier, with the source of their tree.
    footnote_definitions: HashMap<&'a str, (&'a Source, &'a mdast::FootnoteDefinition)>,
    /// Identifiers of the footnotes referred to, in the order of their
    /// first reference.
    footnote_order: Vec<&'a str>,
    footnote_index: HashMap<&'a str, u32>,
    slugger: Slugger,
    /// How deep the reading is.
    depth: usize,
    /// Whether single line breaks in the current block are kept as
    /// `Inline::Break` (off inside headings so anchors stay stable).
    preserve_line_breaks: bool,
    /// What the anchors and the footnote numbers of the blocks read depend
    /// on, recorded when set (`incremental::Edit`).
    trace: Option<Trace<'a>>,
}

/// The texts of the headings read (what their anchors are made of) and the
/// identifiers of the footnotes referred to, each in order.
#[derive(Default)]
struct Trace<'a> {
    headings: Vec<String>,
    notes: Vec<&'a str>,
}

impl<'a> Converter<'a> {
    fn new(
        parser: &'a Parser,
        document_source: &'a Source,
        trees: &'a [Tree],
        mapped: bool,
        conversion: ConversionId,
    ) -> Self {
        let anchors = anchors::Anchors::new(&parser.extensions);
        let mut converter = Self {
            parser,
            conversion,
            source: document_source,
            document_source,
            mapped: mapped || !anchors.is_empty(),
            anchors,
            prefixes: Vec::new(),
            definitions: HashMap::new(),
            footnote_definitions: HashMap::new(),
            footnote_order: Vec::new(),
            footnote_index: HashMap::new(),
            slugger: Slugger::default(),
            depth: 0,
            preserve_line_breaks: parser.options.preserve_line_breaks,
            trace: None,
        };
        for tree in trees {
            converter.collect(&tree.source, &tree.root);
        }
        converter
    }

    /// Collects the definitions under `node` (the first of a name wins).
    fn collect(&mut self, source: &'a Source, node: &'a Node) {
        self.collect_at(source, node, 0);
    }

    fn collect_at(&mut self, source: &'a Source, node: &'a Node, depth: usize) {
        if depth >= MAX_DEPTH {
            return;
        }
        match node {
            Node::Definition(def) => {
                self.definitions.entry(&def.identifier).or_insert(def);
            }
            Node::FootnoteDefinition(def) => {
                self.footnote_definitions
                    .entry(&def.identifier)
                    .or_insert((source, def));
                for child in &def.children {
                    self.collect_at(source, child, depth + 1);
                }
            }
            Node::Root(_)
            | Node::Blockquote(_)
            | Node::List(_)
            | Node::ListItem(_)
            | Node::MdxJsxFlowElement(_) => {
                for child in node.children().into_iter().flatten() {
                    self.collect_at(source, child, depth + 1);
                }
            }
            _ => {}
        }
    }

    fn segments(
        &mut self,
        segments: &[Segment],
        trees: &'a [Tree],
        next: &mut usize,
        out: &mut Vec<Block>,
        mut rows: Option<&mut Vec<Vec<Range<u64>>>>,
    ) {
        for segment in segments {
            match segment {
                Segment::Markdown(_) => {
                    let tree = &trees[*next];
                    *next += 1;
                    self.source = &tree.source;
                    if let Some(children) = tree.root.children() {
                        self.blocks_with_rows(children, out, rows.as_deref_mut());
                    }
                }
                Segment::Container(container) => {
                    let mut children = Vec::new();
                    self.depth += 1;
                    self.segments(&container.children, trees, next, &mut children, None);
                    self.depth -= 1;
                    if let Some(rows) = rows.as_deref_mut() {
                        rows.push(self.document_source.ranges(container.range.clone()));
                    }
                    out.push(Block::Custom(CustomNode {
                        name: container.name.clone(),
                        attributes: container.attributes.clone(),
                        children,
                        ..CustomNode::default()
                    }));
                }
            }
        }
    }

    /// The footnotes referred to, numbered; those their own text refers to
    /// come after.
    fn footnotes(&mut self) -> (Vec<Footnote>, Vec<Range<u64>>) {
        let mut footnotes = Vec::new();
        let mut ranges = Vec::new();
        let mut i = 0;
        while let Some(&id) = self.footnote_order.get(i) {
            i += 1;
            let Some(&(source, def)) = self.footnote_definitions.get(id) else {
                continue;
            };
            self.source = source;
            if self.mapped
                && let Some(position) = &def.position
            {
                ranges.extend(source.ranges(position.start.offset..position.end.offset));
            }
            let mut children = Vec::new();
            self.blocks_into(&def.children, &mut children);
            footnotes.push(Footnote {
                label: def.label.clone().unwrap_or_else(|| def.identifier.clone()),
                index: i as u32,
                children,
            });
        }
        mapped::merge_ranges(&mut ranges);
        (footnotes, ranges)
    }

    /// A context for plugins reading with this converter.
    fn offer_block(&mut self, node: &Node) -> Option<Block> {
        let parser = self.parser;
        if parser.plugins.is_empty() {
            return None;
        }
        let (source, conversion) = (self.source, self.conversion);
        let mut cx = ParseContext {
            source,
            reader: self,
            conversion,
        };
        parser.plugins.0.iter().find_map(|p| p.block(node, &mut cx))
    }

    fn offer_inline(&mut self, node: &Node) -> Option<Inline> {
        let parser = self.parser;
        if parser.plugins.is_empty() {
            return None;
        }
        let (source, conversion) = (self.source, self.conversion);
        let mut cx = ParseContext {
            source,
            reader: self,
            conversion,
        };
        parser
            .plugins
            .0
            .iter()
            .find_map(|p| p.inline(node, &mut cx))
    }

    // --- Blocks -------------------------------------------------------------

    fn blocks_into(&mut self, nodes: &[Node], out: &mut Vec<Block>) {
        self.blocks_with_rows(nodes, out, None);
    }

    fn blocks_with_rows(
        &mut self,
        nodes: &[Node],
        out: &mut Vec<Block>,
        rows: Option<&mut Vec<Vec<Range<u64>>>>,
    ) {
        // The tree is read recursively, as it is shown: deeper content is
        // its text, so no input runs the stack out.
        if self.depth >= MAX_DEPTH {
            let text = plain_text(nodes);
            if !text.trim().is_empty() {
                out.push(Block::Paragraph {
                    content: vec![Inline::Text { text }],
                    align: ColumnAlign::None,
                });
                if let Some(rows) = rows {
                    let mut ranges = nodes
                        .iter()
                        .flat_map(|node| self.source.ranges(node_range(node)))
                        .collect();
                    mapped::merge_ranges(&mut ranges);
                    rows.push(ranges);
                }
            }
            return;
        }
        self.depth += 1;
        self.read_blocks(nodes, out, rows);
        self.depth -= 1;
    }

    fn read_blocks(
        &mut self,
        nodes: &[Node],
        out: &mut Vec<Block>,
        mut rows: Option<&mut Vec<Vec<Range<u64>>>>,
    ) {
        let mut i = 0;
        while i < nodes.len() {
            let first = i;
            let before = out.len();
            if let Some(block) = self.offer_block(&nodes[i]) {
                out.push(block);
            } else if let Some(close) = self.html_element(nodes, i, out) {
                i = close;
            } else if rows.is_some()
                && matches!(
                    &nodes[i],
                    Node::Root(_)
                        | Node::MdxJsxFlowElement(mdast::MdxJsxFlowElement { name: None, .. })
                )
            {
                // Fragments expose their children as separate root rows.
                self.blocks_with_rows(
                    nodes[i].children().map_or(&[][..], Vec::as_slice),
                    out,
                    rows.as_deref_mut(),
                );
                i += 1;
                continue;
            } else if let Some(close) = self.aligned_element(nodes, i, out, rows.as_deref_mut()) {
                i = close;
            } else {
                self.convert_block(&nodes[i], out);
            }
            if !self.anchors.is_empty() && out.len() > before {
                let range = node_range(&nodes[first]).start..node_range(&nodes[i]).end;
                let markers = self.anchors.take(self.source, range);
                if !markers.is_empty() {
                    let markers = markers.into_iter().map(|(_, node)| node);
                    match out.last_mut() {
                        Some(Block::Paragraph { content, .. } | Block::Heading { content, .. }) => {
                            content.extend(markers)
                        }
                        _ => out.push(Block::paragraph(markers.collect())),
                    }
                }
            }
            if let Some(rows) = rows.as_deref_mut() {
                let mut ranges = Vec::new();
                for node in &nodes[first..=i] {
                    ranges.extend(self.source.ranges(node_range(node)));
                }
                mapped::merge_ranges(&mut ranges);
                rows.extend((before..out.len()).map(|_| ranges.clone()));
            }
            i += 1;
        }
    }

    fn block(&mut self, node: &Node, out: &mut Vec<Block>) {
        self.blocks_into(std::slice::from_ref(node), out);
    }

    fn convert_block(&mut self, node: &Node, out: &mut Vec<Block>) {
        match node {
            Node::Root(root) => self.blocks_into(&root.children, out),
            Node::Paragraph(p) => {
                let content = self.content(&p.children);
                if !is_blank(&content) {
                    out.push(Block::paragraph(content));
                }
            }
            Node::Heading(h) => {
                let preserve = std::mem::replace(&mut self.preserve_line_breaks, false);
                let content = self.content(&h.children);
                self.preserve_line_breaks = preserve;
                let text = inlines_text(&content);
                let slug = self.slugger.slug(&text);
                if let Some(trace) = &mut self.trace {
                    trace.headings.push(text);
                }
                out.push(Block::Heading {
                    level: h.depth.clamp(1, 6),
                    content,
                    anchor: (!slug.is_empty()).then_some(slug),
                    align: ColumnAlign::None,
                });
            }
            Node::Blockquote(quote) => {
                self.prefixes.push(source::Prefix::Quote);
                let alert = self
                    .parser
                    .options
                    .alerts
                    .then(|| alert(&quote.children, self.source, &self.prefixes))
                    .flatten();
                let mut children = Vec::new();
                let alert = match alert {
                    Some((alert, first)) => {
                        if let Some(first) = first {
                            self.block(&first, &mut children);
                        }
                        self.blocks_into(&quote.children[1..], &mut children);
                        Some(alert)
                    }
                    None => {
                        self.blocks_into(&quote.children, &mut children);
                        None
                    }
                };
                self.prefixes.pop();
                out.push(Block::Blockquote { children, alert });
            }
            Node::List(list) => {
                let mut loose = list.spread;
                let items = list
                    .children
                    .iter()
                    .filter_map(|item| {
                        let Node::ListItem(item) = item else {
                            return None;
                        };
                        loose |= item.spread;
                        let indent = source::list_item_indent(self.source, &self.prefixes, item);
                        self.prefixes.push(source::Prefix::Item { indent });
                        let mut children = Vec::new();
                        self.blocks_into(&item.children, &mut children);
                        self.prefixes.pop();
                        Some(ListItem {
                            checked: item.checked,
                            children,
                        })
                    })
                    .collect();
                out.push(Block::List {
                    ordered: list.ordered,
                    start: list.start.unwrap_or(1),
                    loose,
                    items,
                });
            }
            Node::Code(code) => out.push(self.code(code)),
            Node::Math(math) => out.push(Block::Math {
                tex: math.value.clone(),
                source: self.formula_source(node, &math.value),
            }),
            Node::Html(h) => {
                if self.parser.options.html && !self.is_tag(&h.value) {
                    // `<US tech>` alone on its line: the lines it starts are
                    // Markdown, the tag text. They may start another such
                    // line, so their depth goes on from this one's.
                    if self.depth < MAX_DEPTH {
                        let source = format!("\\{}", h.value.trim_start());
                        let conversion = ConversionId::next();
                        let mut blocks =
                            project_at(self.parser, &source, false, conversion, self.depth)
                                .document
                                .blocks;
                        self.html_blocks(&mut blocks, node_range(node));
                        out.extend(blocks);
                    } else {
                        out.push(Block::Paragraph {
                            content: self.source_content(
                                literal_lines(&h.value),
                                node_range(node),
                                &h.value,
                            ),
                            align: ColumnAlign::None,
                        });
                    }
                } else if self.parser.options.html {
                    let mut blocks = html::blocks(self.parser, &h.value);
                    self.html_blocks(&mut blocks, node_range(node));
                    out.extend(blocks);
                } else {
                    out.push(Block::Paragraph {
                        content: self.source_content(
                            literal_lines(&h.value),
                            node_range(node),
                            &h.value,
                        ),
                        align: ColumnAlign::None,
                    });
                }
            }
            Node::ThematicBreak(_) => out.push(Block::Rule),
            Node::Table(table) => out.push(self.table(table)),
            Node::Yaml(yaml) => out.push(Block::Custom(
                CustomNode::new("frontmatter").with_text(&yaml.value),
            )),
            Node::Toml(toml) => out.push(Block::Custom(
                CustomNode::new("frontmatter")
                    .with_text(&toml.value)
                    .with_attribute("format", "toml"),
            )),
            Node::MdxJsxFlowElement(el) => {
                let mut children = Vec::new();
                self.blocks_into(&el.children, &mut children);
                match &el.name {
                    Some(name) => {
                        let mut node = self.jsx(name, &el.attributes);
                        node.text = blocks_text(&children);
                        node.children = children;
                        out.push(Block::Custom(node));
                    }
                    // A fragment (`<>…</>`) is its content.
                    None => out.extend(children),
                }
            }
            Node::MdxFlowExpression(expr) => out.push(Block::Custom(
                CustomNode::new("expression").with_text(&expr.value),
            )),
            // Collected beforehand; ESM is not read.
            Node::Definition(_) | Node::FootnoteDefinition(_) | Node::MdxjsEsm(_) => {}
            // Inline nodes where blocks go (from a plugin's reading): a
            // paragraph of them.
            other => {
                let content = self.content(std::slice::from_ref(other));
                if !is_blank(&content) {
                    out.push(Block::paragraph(content));
                }
            }
        }
    }

    fn code(&mut self, code: &mdast::Code) -> Block {
        if let Some(lang) = &code.lang {
            let ext = self.parser.extensions.iter().find(|e| {
                e.language
                    .as_deref()
                    .is_some_and(|l| l.eq_ignore_ascii_case(lang))
            });
            if let Some(ext) = ext {
                let mut node = CustomNode::new(ext.name.as_ref()).with_text(&code.value);
                if let Some(meta) = &code.meta {
                    node = node.with_attribute("meta", meta);
                }
                return Block::Custom(node);
            }
            // GitHub shows fences of `math` as formulas.
            if self.parser.options.math && lang.eq_ignore_ascii_case("math") {
                return Block::Math {
                    tex: code.value.clone(),
                    source: self.code_source(&Node::Code(code.clone()), &code.value),
                };
            }
        }
        Block::CodeBlock(CodeBlock {
            language: code.lang.clone(),
            meta: code.meta.clone(),
            code: code.value.clone(),
            source: self.code_source(&Node::Code(code.clone()), &code.value),
            ..CodeBlock::default()
        })
    }

    fn table(&mut self, table: &mdast::Table) -> Block {
        let mut rows = table.children.iter().filter_map(|row| match row {
            Node::TableRow(row) => Some(row),
            _ => None,
        });
        let head: Vec<TableCell> = rows.next().map(|r| self.row(r)).unwrap_or_default();
        let width = head.len();
        let rows = rows
            .map(|row| {
                let mut cells = self.row(row);
                cells.truncate(width);
                fill_row(&mut cells, width);
                cells
            })
            .collect();
        Block::Table(Table {
            align: table
                .align
                .iter()
                .map(|a| match a {
                    AlignKind::Left => ColumnAlign::Left,
                    AlignKind::Center => ColumnAlign::Center,
                    AlignKind::Right => ColumnAlign::Right,
                    AlignKind::None => ColumnAlign::None,
                })
                .collect(),
            head,
            rows,
        })
    }

    fn row(&mut self, row: &mdast::TableRow) -> Vec<TableCell> {
        row.children
            .iter()
            .map(|cell| {
                TableCell::new(self.content(cell.children().map_or(&[][..], Vec::as_slice)))
            })
            .collect()
    }

    /// An HTML element whose opening and closing tags are blocks of their
    /// own with Markdown between them (`<details>`, a blank line, Markdown,
    /// `</details>`): read as one element holding the Markdown's blocks.
    /// Returns the index of its closing tag.
    fn html_element(&mut self, nodes: &[Node], at: usize, out: &mut Vec<Block>) -> Option<usize> {
        if !self.parser.options.html {
            return None;
        }
        let Node::Html(open) = &nodes[at] else {
            return None;
        };
        let name = unclosed_element(&open.value).filter(|name| is_element(self.parser, name))?;
        let close = matching_close(nodes, at, name)?;
        let Node::Html(close_node) = &nodes[close] else {
            return None;
        };
        let mut element = html::blocks(
            self.parser,
            &format!("{}\n{}", open.value, close_node.value.trim()),
        );
        self.html_blocks(&mut element, node_range(&nodes[at]));
        let children = match element.last_mut() {
            Some(Block::Details { children, .. })
            | Some(Block::Blockquote { children, .. })
            | Some(Block::Custom(CustomNode { children, .. })) => children,
            _ => return None,
        };
        let mut inner = Vec::new();
        self.blocks_into(&nodes[at + 1..close], &mut inner);
        children.extend(inner);
        if let Some(Block::Custom(node)) = element.last_mut()
            && node.content.is_empty()
        {
            node.text = blocks_text(&node.children);
        }
        out.extend(element);
        Some(close)
    }

    fn formula_source(&self, node: &Node, text: &str) -> Vec<nsh_core::TextSourceSegment> {
        let range = node_range(node);
        let raw = self.source.get(range.clone()).unwrap_or_default();
        // A formula with fences on their own lines keeps its body exactly as
        // code does. Same-line math is one lexical delimiter replacement.
        if raw.contains('\n')
            && raw
                .lines()
                .next()
                .unwrap_or_default()
                .trim_matches(['$', ' ', '\t', '\r'])
                .is_empty()
        {
            self.code_source(node, text)
        } else {
            self.source_segments(range, text, false)
        }
    }

    fn code_source(&self, node: &Node, text: &str) -> Vec<nsh_core::TextSourceSegment> {
        if !self.mapped {
            return Vec::new();
        }
        let segments = source::code(self.source, node, text).unwrap_or_else(|err| {
            debug_assert!(false, "Markdown code/formula provenance: {err}");
            log::error!("Markdown code/formula provenance: {err}");
            replacement_segment(node, text)
        });
        self.source.project(text, segments)
    }

    /// A literal source range is exact only when its visible bytes agree.
    /// HTML's decoded/collapsed text is an explicit atomic replacement of
    /// the originating HTML node, never a guessed substring address.
    fn source_segments(
        &self,
        range: std::ops::Range<usize>,
        text: &str,
        literal: bool,
    ) -> Vec<nsh_core::TextSourceSegment> {
        if !self.mapped || text.is_empty() {
            return Vec::new();
        }
        let segments = if literal && self.source.get(range.clone()) == Some(text) {
            source::literal(range.start, text)
        } else {
            vec![nsh_core::TextSourceSegment {
                start: 0,
                end: text.encode_utf16().count() as u32,
                source_start: range.start as u64,
                source_end: range.end as u64,
                kind: nsh_core::TextSourceKind::Replacement,
            }]
        };
        self.source.project(text, segments)
    }

    fn source_content(
        &self,
        content: Vec<Inline>,
        range: std::ops::Range<usize>,
        text: &str,
    ) -> Vec<Inline> {
        if !self.mapped {
            return content;
        }
        vec![Inline::Source {
            content,
            segments: self.source_segments(range, text, true),
        }]
    }

    fn html_inlines(&self, content: &mut [Inline], range: std::ops::Range<usize>) {
        if !self.mapped {
            return;
        }
        for inline in content {
            match inline {
                Inline::Source { .. } => {}
                Inline::Strong { content }
                | Inline::Emphasis { content }
                | Inline::Strikethrough { content }
                | Inline::Underline { content }
                | Inline::Highlight { content, .. }
                | Inline::Superscript { content }
                | Inline::Subscript { content }
                | Inline::Small { content }
                | Inline::Link { content, .. } => self.html_inlines(content, range.clone()),
                Inline::Custom(node) => {
                    self.html_blocks(&mut node.children, range.clone());
                    self.html_inlines(&mut node.content, range.clone());
                    node.source = self.source_segments(range.clone(), &node.text, false);
                }
                leaf => {
                    let text = match &*leaf {
                        Inline::Image(_) => "\u{fffc}".into(),
                        Inline::FootnoteReference { index, .. } => index.to_string(),
                        leaf => leaf.plain_text(),
                    };
                    let segments = self.source_segments(range.clone(), &text, false);
                    let original = std::mem::replace(leaf, Inline::text(""));
                    *leaf = Inline::Source {
                        content: vec![original],
                        segments,
                    };
                }
            }
        }
    }

    fn html_blocks(&self, blocks: &mut [Block], range: std::ops::Range<usize>) {
        if !self.mapped {
            return;
        }
        for block in blocks {
            match block {
                Block::Paragraph { content, .. } | Block::Heading { content, .. } => {
                    self.html_inlines(content, range.clone())
                }
                Block::Blockquote { children, .. } => self.html_blocks(children, range.clone()),
                Block::List { items, .. } => {
                    for item in items {
                        self.html_blocks(&mut item.children, range.clone());
                    }
                }
                Block::CodeBlock(code) => {
                    code.source = self.source_segments(range.clone(), &code.code, false)
                }
                Block::Math { tex, source } => {
                    *source = self.source_segments(range.clone(), tex, false)
                }
                Block::Table(table) => {
                    for cell in table.head.iter_mut().chain(table.rows.iter_mut().flatten()) {
                        self.html_inlines(&mut cell.content, range.clone());
                    }
                }
                Block::Details {
                    summary, children, ..
                } => {
                    self.html_inlines(summary, range.clone());
                    self.html_blocks(children, range.clone());
                }
                Block::Custom(node) => {
                    self.html_inlines(&mut node.content, range.clone());
                    self.html_blocks(&mut node.children, range.clone());
                    node.source = self.source_segments(range.clone(), &node.text, false);
                }
                Block::Rule => {}
            }
        }
    }

    /// An aligned HTML block whose opening and closing tags are blocks of
    /// their own with Markdown between them (a README's `<div
    /// align="center">`, a blank line, Markdown, `</div>`): the Markdown's
    /// paragraphs and headings take its alignment, as a browser's
    /// inherited `text-align`. Returns the index of its closing tag.
    fn aligned_element(
        &mut self,
        nodes: &[Node],
        at: usize,
        out: &mut Vec<Block>,
        mut rows: Option<&mut Vec<Vec<std::ops::Range<u64>>>>,
    ) -> Option<usize> {
        if !self.parser.options.html {
            return None;
        }
        let Node::Html(open) = &nodes[at] else {
            return None;
        };
        let name = unclosed_element(&open.value).filter(|name| html::is_element(name))?;
        let align = html::opening_align(self.parser, &open.value);
        if align.is_none() {
            return None;
        }
        let close = matching_close(nodes, at, name)?;
        let Node::Html(close_node) = &nodes[close] else {
            return None;
        };
        // What the opening tag's block holds after the tag, aligned by it.
        let before_open = out.len();
        out.extend(html::blocks(
            self.parser,
            &format!("{}\n</{name}>", open.value),
        ));
        if let Some(rows) = rows.as_deref_mut() {
            let r = self.source.ranges(node_range(&nodes[at]));
            rows.resize(rows.len() + (out.len() - before_open), r);
        }
        let mut inner = Vec::new();
        self.blocks_with_rows(&nodes[at + 1..close], &mut inner, rows.as_deref_mut());
        Block::align_all(&mut inner, align);
        out.extend(inner);
        // What follows the closing tag in its block.
        let before_close = out.len();
        out.extend(html::blocks(self.parser, &close_node.value));
        if let Some(rows) = rows {
            let r = self.source.ranges(node_range(&nodes[close]));
            rows.resize(rows.len() + (out.len() - before_close), r);
        }
        Some(close)
    }

    // --- Inline content -----------------------------------------------------

    /// The inline content of a block: patterns applied.
    fn content(&mut self, nodes: &[Node]) -> Vec<Inline> {
        let content = self.inlines(nodes);
        common::apply_patterns(&self.parser.extensions, content)
    }

    fn inlines(&mut self, nodes: &[Node]) -> Vec<Inline> {
        if self.depth >= MAX_DEPTH {
            let text = plain_text(nodes);
            return vec![Inline::Text { text }];
        }
        self.depth += 1;
        let out = self.read_inlines(nodes);
        self.depth -= 1;
        common::without_links_and_images(&self.parser.options, out)
    }

    fn read_inlines(&mut self, nodes: &[Node]) -> Vec<Inline> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < nodes.len() {
            let node = &nodes[i];
            // Keep pressable children out of an existing Markdown link.
            let mut markers = if matches!(node, Node::Link(_) | Node::LinkReference(_)) {
                self.anchors.take(self.source, node_range(node))
            } else {
                Vec::new()
            };
            if let Some(inline) = self.offer_inline(node) {
                push(&mut out, inline);
            } else if let Some((close, fragment)) = self.inline_element(nodes, i) {
                match self.formatting_element(nodes, i, close) {
                    Some(inline) => out.push(inline),
                    None => {
                        let mut content = html::inlines(self.parser, fragment);
                        let range = node_range(&nodes[i]).start..node_range(&nodes[close]).end;
                        self.html_inlines(&mut content, range);
                        extend(&mut out, content);
                    }
                }
                i = close;
            } else {
                self.convert_inline(node, &mut out);
            }
            if !self.anchors.is_empty() {
                markers.extend(self.anchors.take(
                    self.source,
                    node_range(node).start..node_range(&nodes[i]).end,
                ));
            }
            out.extend(markers.into_iter().map(|(_, marker)| marker));
            i += 1;
        }
        out
    }

    /// An HTML element in text, `<b>x</b>`: its tags are nodes of their
    /// own, so the source from its opening tag to its closing tag is read
    /// as one fragment. Returns the index of the closing tag.
    fn inline_element(&self, nodes: &[Node], at: usize) -> Option<(usize, &'a str)> {
        let Node::Html(open) = &nodes[at] else {
            return None;
        };
        if !self.parser.options.html {
            return None;
        }
        let name = unclosed_element(&open.value).filter(|name| is_element(self.parser, name))?;
        let close = matching_close(nodes, at, name)?;
        let start = nodes[at].position()?.start.offset;
        let end = nodes[close].position()?.end.offset;
        Some((close, self.source.get(start..end)?))
    }

    /// A formatting element in text whose content is Markdown
    /// (`<strong>b *c*</strong>`: `c` is emphasized), as gpui-kit pairs
    /// formatting tags: the element as HTML reads its opening tag (a
    /// `<mark>`'s color, a `<span>`'s text color, a link's URL), holding the
    /// Markdown between its tags. `None` for other elements (and for a
    /// `<span>` or `<font>` without a color), read as HTML.
    fn formatting_element(&mut self, nodes: &[Node], open: usize, close: usize) -> Option<Inline> {
        /// Stands for the content while the opening tag is read.
        const CONTENT: &str = "\u{e000}";
        const FORMATTING: &[&str] = &[
            "a", "b", "cite", "del", "dfn", "em", "font", "i", "ins", "mark", "s", "small", "span",
            "strike", "strong", "sub", "sup", "u", "var",
        ];
        let Node::Html(tag) = &nodes[open] else {
            return None;
        };
        let name = unclosed_element(&tag.value)?.to_ascii_lowercase();
        if !FORMATTING.contains(&name.as_str()) {
            return None;
        }
        let read = html::inlines(self.parser, &format!("{}{CONTENT}</{name}>", tag.value));
        let [mut element] = <[Inline; 1]>::try_from(read).ok()?;
        let slot = match &mut element {
            Inline::Strong { content }
            | Inline::Emphasis { content }
            | Inline::Strikethrough { content }
            | Inline::Underline { content }
            | Inline::Highlight { content, .. }
            | Inline::TextStyle { content, .. }
            | Inline::Superscript { content }
            | Inline::Subscript { content }
            | Inline::Small { content }
            | Inline::Link { content, .. } => content,
            _ => return None,
        };
        if !matches!(slot.as_slice(), [Inline::Text { text }] if text == CONTENT) {
            return None;
        }
        *slot = self.inlines(&nodes[open + 1..close]);
        if let Inline::Link { content, .. } = &mut element {
            *content = unlink(std::mem::take(content));
        }
        Some(element)
    }

    fn push_inline_text(&self, out: &mut Vec<Inline>, text: &str) {
        if self.preserve_line_breaks {
            if self.mapped {
                out.extend(literal_lines(text));
            } else {
                extend(out, literal_lines(text));
            }
        } else {
            let text = text.replace('\n', " ");
            if self.mapped {
                out.push(Inline::text(text));
            } else {
                push_text(out, &text);
            }
        }
    }

    fn convert_inline(&mut self, node: &Node, out: &mut Vec<Inline>) {
        let begin = out.len();
        match node {
            // A soft line break is a space unless `preserve_line_breaks` is set.
            Node::Text(text) => self.push_inline_text(out, &text.value),
            Node::Emphasis(e) => out.push(Inline::Emphasis {
                content: self.inlines(&e.children),
            }),
            Node::Strong(s) => out.push(Inline::Strong {
                content: self.inlines(&s.children),
            }),
            Node::Delete(d) => out.push(Inline::Strikethrough {
                content: self.inlines(&d.children),
            }),
            Node::InlineCode(code) => out.push(Inline::Code {
                code: code.value.clone(),
            }),
            Node::InlineMath(math) => out.push(Inline::Math {
                tex: math.value.clone(),
            }),
            Node::Break(_) => out.push(Inline::Break),
            Node::Link(link) => out.push(Inline::Link {
                url: link.url.clone(),
                title: link.title.clone(),
                content: unlink(self.inlines(&link.children)),
            }),
            Node::LinkReference(link) => {
                let content = unlink(self.inlines(&link.children));
                match self.definitions.get(link.identifier.as_str()) {
                    Some(def) => out.push(Inline::Link {
                        url: def.url.clone(),
                        title: def.title.clone(),
                        content,
                    }),
                    None => self.literal(node, out),
                }
            }
            Node::Image(image) => out.push(Inline::Image(Image {
                src: image.url.clone(),
                alt: image.alt.clone(),
                title: image.title.clone(),
                ..Image::default()
            })),
            Node::ImageReference(image) => match self.definitions.get(image.identifier.as_str()) {
                Some(def) => out.push(Inline::Image(Image {
                    src: def.url.clone(),
                    alt: image.alt.clone(),
                    title: def.title.clone(),
                    ..Image::default()
                })),
                None => self.literal(node, out),
            },
            Node::FootnoteReference(note) => {
                let Some((&id, _)) = self
                    .footnote_definitions
                    .get_key_value(note.identifier.as_str())
                else {
                    return self.literal(node, out);
                };
                if let Some(trace) = &mut self.trace {
                    trace.notes.push(id);
                }
                let index = match self.footnote_index.get(id) {
                    Some(&index) => index,
                    None => {
                        self.footnote_order.push(id);
                        let index = self.footnote_order.len() as u32;
                        self.footnote_index.insert(id, index);
                        index
                    }
                };
                out.push(Inline::FootnoteReference {
                    label: note
                        .label
                        .clone()
                        .unwrap_or_else(|| note.identifier.clone()),
                    index,
                });
            }
            Node::Html(h) => {
                if self.parser.options.html && self.is_tag(&h.value) {
                    let mut content = html::inlines(self.parser, &h.value);
                    self.html_inlines(&mut content, node_range(node));
                    extend(out, content);
                } else {
                    if self.mapped {
                        let mut content = Vec::new();
                        self.push_inline_text(&mut content, &h.value);
                        let text = if self.parser.options.preserve_line_breaks {
                            h.value.clone()
                        } else {
                            h.value.replace('\n', " ")
                        };
                        let content = self.source_content(content, node_range(node), &text);
                        extend(out, content);
                    } else {
                        self.push_inline_text(out, &h.value);
                    }
                }
            }
            Node::MdxJsxTextElement(el) => {
                let content = self.inlines(&el.children);
                match &el.name {
                    Some(name) => {
                        let mut node = self.jsx(name, &el.attributes);
                        node.text = inlines_text(&content);
                        node.content = content;
                        out.push(Inline::Custom(node));
                    }
                    None => extend(out, content),
                }
            }
            Node::MdxTextExpression(expr) => out.push(Inline::Custom(
                CustomNode::new("expression").with_text(&expr.value),
            )),
            // Blocks where inline content goes: their text.
            other => {
                if let Some(children) = other.children() {
                    let content = self.inlines(children);
                    extend(out, content);
                }
            }
        }
        if self.mapped
            && matches!(
                node,
                Node::Text(_)
                    | Node::InlineCode(_)
                    | Node::InlineMath(_)
                    | Node::Break(_)
                    | Node::Image(_)
                    | Node::ImageReference(_)
            )
            && out.len() > begin
        {
            let content = out.split_off(begin);
            let image = matches!(content.as_slice(), [Inline::Image(_)]);
            let rendered = if image {
                "\u{fffc}".to_owned()
            } else {
                inlines_text(&content)
            };
            let segments = match node {
                Node::Text(_) => source::text(self.source, node, &rendered, &self.prefixes),
                Node::InlineCode(_) => {
                    source::inline_code(self.source, node, &rendered, &self.prefixes)
                }
                Node::Break(_) => Ok(source::line_break(self.source, node)),
                _ => Ok(replacement_segment(node, &rendered)),
            }
            .unwrap_or_else(|err| {
                debug_assert!(false, "Markdown inline provenance: {err}");
                log::error!("Markdown inline provenance: {err}");
                replacement_segment(node, &rendered)
            });
            let segments = self.source.project(&rendered, segments);
            if matches!(node, Node::Text(_)) && !self.anchors.is_empty() {
                let markers = self.anchors.take(self.source, node_range(node));
                if !markers.is_empty() {
                    anchors::split_text(&rendered, segments, markers, out);
                    return;
                }
            }
            out.push(Inline::Source { content, segments });
        }
    }

    /// Whether HTML `html` is markup: it starts with a tag of an element
    /// ([`is_element`]), a comment, a declaration or an instruction.
    fn is_tag(&self, html: &str) -> bool {
        let inner = html.trim_start().strip_prefix('<').unwrap_or_default();
        let name = inner.strip_prefix('/').unwrap_or(inner);
        let len = name
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'-')
            .count();
        len == 0 || is_element(self.parser, &name[..len])
    }

    /// Node `node` as the text it was written as.
    fn literal(&mut self, node: &Node, out: &mut Vec<Inline>) {
        if let Some(s) = node
            .position()
            .and_then(|p| self.source.get(p.start.offset..p.end.offset))
        {
            self.push_inline_text(out, s);
        } else {
            let text = plain_text(std::slice::from_ref(node));
            self.push_inline_text(out, &text);
        }
    }

    /// The custom node of a JSX element `name`: named by the extension
    /// declaring its tag, else by the tag.
    fn jsx(&self, name: &str, attributes: &[AttributeContent]) -> CustomNode {
        let ext = self.parser.extensions.iter().find(|e| {
            e.tag
                .as_deref()
                .is_some_and(|t| t.eq_ignore_ascii_case(name))
        });
        let mut node = CustomNode::new(ext.map_or(name, |e| e.name.as_ref()));
        for attribute in attributes {
            // `{...spread}` names no attribute.
            let AttributeContent::Property(property) = attribute else {
                continue;
            };
            let value = match &property.value {
                None => "true".to_owned(),
                Some(AttributeValue::Literal(value)) => value.clone(),
                Some(AttributeValue::Expression(expr)) => expr.value.clone(),
            };
            node.attributes.insert(property.name.clone(), value);
        }
        node
    }
}

/// Whether `name` is an element of HTML or of one of `parser`'s `tag`
/// extensions: a tag of another name (`<US tech>`, `</Foo>`) is text.
fn is_element(parser: &Parser, name: &str) -> bool {
    html::is_element(name)
        || parser.extensions.iter().any(|ext| {
            ext.tag
                .as_deref()
                .is_some_and(|tag| tag.eq_ignore_ascii_case(name))
        })
}

impl ReadChildren for Converter<'_> {
    fn blocks(&mut self, _source: &str, nodes: &[Node]) -> Vec<Block> {
        let mut out = Vec::new();
        self.blocks_into(nodes, &mut out);
        out
    }

    fn inlines(&mut self, _source: &str, nodes: &[Node]) -> Vec<Inline> {
        Converter::inlines(self, nodes)
    }
}

fn node_range(node: &Node) -> std::ops::Range<usize> {
    node.position()
        .map_or(0..0, |position| position.start.offset..position.end.offset)
}

/// The alert a quote's blocks make (GitHub's: the first line of its first
/// paragraph is `[!NOTE]`, ...), and that paragraph without it (`None`
/// when nothing else was in it).
fn replacement_segment(node: &Node, rendered: &str) -> Vec<nsh_core::TextSourceSegment> {
    if rendered.is_empty() {
        return Vec::new();
    }
    vec![nsh_core::TextSourceSegment {
        start: 0,
        end: rendered.encode_utf16().count() as u32,
        source_start: node.position().map_or(0, |p| p.start.offset) as u64,
        source_end: node.position().map_or(0, |p| p.end.offset) as u64,
        kind: nsh_core::TextSourceKind::Replacement,
    }]
}

fn alert(
    children: &[Node],
    source: &Source,
    prefixes: &[source::Prefix],
) -> Option<(Alert, Option<Node>)> {
    let Some(Node::Paragraph(paragraph)) = children.first() else {
        return None;
    };
    let Some(Node::Text(text)) = paragraph.children.first() else {
        return None;
    };
    let rest = text.value.strip_prefix("[!")?;
    let end = rest.find(']')?;
    let alert = match rest[..end].to_ascii_uppercase().as_str() {
        "NOTE" => Alert::Note,
        "TIP" => Alert::Tip,
        "IMPORTANT" => Alert::Important,
        "WARNING" => Alert::Warning,
        "CAUTION" => Alert::Caution,
        _ => return None,
    };
    let rest = rest[end + 1..].trim_start_matches([' ', '\t']);
    let mut first = paragraph.clone();
    if rest.is_empty() {
        // The marker's line ends with the text node: the paragraph ends,
        // or a hard break follows.
        match paragraph.children.get(1) {
            None => {
                first.children.remove(0);
            }
            Some(Node::Break(_)) => {
                first.children.drain(..2);
            }
            Some(_) => return None,
        }
    } else {
        let rest = rest.strip_prefix('\n')?;
        if let Some(Node::Text(text)) = first.children.first_mut() {
            text.value = rest.to_owned();
            // The alert marker was removed lexically. Advance the cloned
            // leaf's position past its line and its continuation prefix too.
            if let Some(position) = text.position.as_mut() {
                let raw = &source[position.start.offset..position.end.offset];
                let newline = raw.find('\n')? + 1;
                let prefix = source::continuation_length(&raw[newline..], prefixes);
                position.start.offset += newline + prefix;
                position.start.line += 1;
                position.start.column = prefix + 1;
            }
        }
    }
    let first = (!first.children.is_empty()).then_some(Node::Paragraph(first));
    Some((alert, first))
}

/// The name of the element `html` opens and does not close (`<details>`,
/// `<b class="x">`), but not of void elements.
fn unclosed_element(html: &str) -> Option<&str> {
    let inner = html.trim_start().strip_prefix('<')?;
    let len = inner
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'-')
        .count();
    if len == 0 || !inner.as_bytes()[0].is_ascii_alphabetic() {
        return None;
    }
    let name = &inner[..len];
    const VOID: &[&str] = &[
        "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source",
        "track", "wbr",
    ];
    if VOID.iter().any(|v| v.eq_ignore_ascii_case(name)) {
        return None;
    }
    let tag_end = inner.find('>')?;
    if inner[..tag_end].ends_with('/') {
        return None;
    }
    let closing = format!("</{}", name.to_ascii_lowercase());
    (!inner.to_ascii_lowercase().contains(&closing)).then_some(name)
}

/// Whether `html` is the closing tag of `name` (`</details>`).
fn is_closing_tag(html: &str, name: &str) -> bool {
    html.trim()
        .strip_prefix("</")
        .and_then(|rest| rest.strip_suffix('>'))
        .is_some_and(|rest| rest.trim().eq_ignore_ascii_case(name))
}

/// The sibling that closes the element `nodes[open]` opens.
fn matching_close(nodes: &[Node], open: usize, name: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (i, node) in nodes.iter().enumerate().skip(open + 1) {
        let Node::Html(html) = node else { continue };
        if unclosed_element(&html.value).is_some_and(|n| n.eq_ignore_ascii_case(name)) {
            depth += 1;
        } else if is_closing_tag(&html.value, name) {
            if depth == 0 {
                return Some(i);
            }
            depth -= 1;
        }
    }
    None
}

/// Text `text` as written, its line breaks kept.
fn literal_lines(text: &str) -> Vec<Inline> {
    let mut out = Vec::new();
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.push(Inline::Break);
        }
        push_text(&mut out, line);
    }
    out
}

/// Whether content shows nothing.
fn is_blank(content: &[Inline]) -> bool {
    content
        .iter()
        .all(|i| matches!(i, Inline::Text { text } if text.trim().is_empty()))
}

fn push_text(out: &mut Vec<Inline>, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(Inline::Text { text: last }) = out.last_mut() {
        last.push_str(text);
    } else {
        out.push(Inline::text(text));
    }
}

/// A link's `content` without the links in it, each replaced by its own
/// content: links do not contain links (GFM), and the parser still reads a
/// bare URL in a link's text (`[https://a.dev](https://b.dev)`) as one.
fn unlink(content: Vec<Inline>) -> Vec<Inline> {
    if !content.iter().any(has_link) {
        return content;
    }
    let mut out = Vec::with_capacity(content.len());
    for inline in content {
        match inline {
            Inline::Link { content, .. } => extend(&mut out, unlink(content)),
            mut other => {
                if let Some(content) = formatted_content(&mut other) {
                    *content = unlink(std::mem::take(content));
                }
                push(&mut out, other);
            }
        }
    }
    out
}

fn has_link(inline: &Inline) -> bool {
    match inline {
        Inline::Link { .. } => true,
        Inline::Strong { content }
        | Inline::Emphasis { content }
        | Inline::Strikethrough { content }
        | Inline::Underline { content }
        | Inline::Highlight { content, .. }
        | Inline::TextStyle { content, .. }
        | Inline::Superscript { content }
        | Inline::Subscript { content }
        | Inline::Small { content } => content.iter().any(has_link),
        _ => false,
    }
}

/// The content of a formatting inline (`Strong`, `Emphasis`, ...).
fn formatted_content(inline: &mut Inline) -> Option<&mut Vec<Inline>> {
    match inline {
        Inline::Strong { content }
        | Inline::Emphasis { content }
        | Inline::Strikethrough { content }
        | Inline::Underline { content }
        | Inline::Highlight { content, .. }
        | Inline::TextStyle { content, .. }
        | Inline::Superscript { content }
        | Inline::Subscript { content }
        | Inline::Small { content } => Some(content),
        _ => None,
    }
}

fn push(out: &mut Vec<Inline>, inline: Inline) {
    match inline {
        Inline::Text { text } => push_text(out, &text),
        other => out.push(other),
    }
}

fn extend(out: &mut Vec<Inline>, inlines: Vec<Inline>) {
    for inline in inlines {
        push(out, inline);
    }
}

/// The text of `blocks` ([`Block::plain_text`]), blank lines between.
fn blocks_text(blocks: &[Block]) -> String {
    let mut out = String::new();
    for (i, block) in blocks.iter().enumerate() {
        if i > 0 {
            out.push_str("\n\n");
        }
        out.push_str(&block.plain_text());
    }
    out
}

fn inlines_text(content: &[Inline]) -> String {
    let mut out = String::new();
    inline_text(content, &mut out);
    out
}
