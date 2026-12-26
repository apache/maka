//! Markdown (CommonMark with GFM's strikethrough, tables and task lists), read with
//! the `markdown` crate's syntax tree and written as prosemirror-markdown
//! writes: escaped text, marks opened and closed around runs, whitespace
//! moved outside delimiters, fences longer than the code's backtick runs.
//! Backticks and ASCII whitespace in a code block's language are written as
//! character references.
//! A character reference keeps the first space or tab on a paragraph
//! line from turning its indentation into block syntax.
//! A reference for the last space or tab keeps it from being trimmed
//! or turning a soft break into a hard break.
//! A URL in a link label keeps the enclosing link's destination and title.
//! URLs in link text and image alt text keep their literal punctuation.
//! A reference link or image uses the first matching definition in the
//! document and is written with an inline destination and title.
//! Both escape literal character references so they survive a second read.
//! The writer encodes CR and LF in labels, destinations and titles as
//! character references and encloses destinations with spaces or other ASCII
//! controls in angle brackets.
//! The writer escapes plain URLs and email addresses so they stay unlinked.
//! When bold and italic start together, the longer run opens first.
//! Headings use character references for leading and trailing spaces and tabs.
//! Multiline headings use setext underlines where possible. A hard break
//! at the end or in levels three to six reads back as a text newline.
//! Adjacent lists of the same type use alternating markers so they
//! read back as separate lists with their own starting numbers.
//! A list item's first block can start just below its marker.
//!
//! Tables (the schema's types with table roles, `tables::table_role`)
//! read from GFM pipe tables, the first row as header cells, and from
//! HTML `<table>` blocks. A table GFM can express (a header row of header
//! cells, no merged cells, each cell one paragraph without line breaks)
//! is written as a pipe table; any other is written as its HTML, which
//! reads back as it was.

use std::{
    borrow::Cow,
    cell::Cell,
    collections::{BTreeSet, HashMap},
    fmt::Write as _,
};

use markdown::mdast;
use serde_json::Value;

use super::{DocFormat, DomParser, DomSerializer, FormatError, ParseOptions, block_image};
use crate::{
    mdast_parse::{html_end, to_mdast},
    mdast_tree::{Mdast, plain_text},
    rich_editor::{
        model::{Attrs, Fragment, Mark, Node, Schema},
        tables::{TableMap, TableRole, colspan, rowspan, table_node_types, table_role},
    },
};

/// The schema's names for what Markdown expresses. The defaults are the
/// starter schema's (`extensions::starter`); an app with other names maps
/// them here. A construct whose type the schema lacks reads as its text.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct MarkdownNames {
    /// Paragraphs (`paragraph`).
    pub paragraph: String,
    /// Headings (`heading`), their level in [`Self::heading_level`].
    pub heading: String,
    /// The heading level attribute (`level`).
    pub heading_level: String,
    /// Block quotes (`blockquote`).
    pub blockquote: String,
    /// Fenced and indented code (`codeBlock`).
    pub code_block: String,
    /// The code block's language attribute (`language`).
    pub code_language: String,
    /// Thematic breaks (`horizontalRule`).
    pub horizontal_rule: String,
    /// Hard line breaks (`hardBreak`).
    pub hard_break: String,
    /// Images (`image`, attributes `src`, `alt`, `title`).
    pub image: String,
    /// Bullet lists (`bulletList`).
    pub bullet_list: String,
    /// Ordered lists (`orderedList`).
    pub ordered_list: String,
    /// The ordered list's first number attribute (`start`).
    pub list_start: String,
    /// List items (`listItem`).
    pub list_item: String,
    /// Strong emphasis (`bold`).
    pub strong: String,
    /// Emphasis (`italic`).
    pub emphasis: String,
    /// Code spans (`code`).
    pub code: String,
    /// Links (`link`, attributes `href`, `title`).
    pub link: String,
    /// Strikethrough (`strike`).
    pub strike: String,
    /// GFM task lists (`taskList`).
    pub task_list: String,
    /// Their items (`taskItem`).
    pub task_item: String,
    /// A task item's checked attribute (`checked`).
    pub task_checked: String,
}

impl Default for MarkdownNames {
    fn default() -> Self {
        Self {
            paragraph: "paragraph".into(),
            heading: "heading".into(),
            heading_level: "level".into(),
            blockquote: "blockquote".into(),
            code_block: "codeBlock".into(),
            code_language: "language".into(),
            horizontal_rule: "horizontalRule".into(),
            hard_break: "hardBreak".into(),
            image: "image".into(),
            bullet_list: "bulletList".into(),
            ordered_list: "orderedList".into(),
            list_start: "start".into(),
            list_item: "listItem".into(),
            strong: "bold".into(),
            emphasis: "italic".into(),
            code: "code".into(),
            link: "link".into(),
            strike: "strike".into(),
            task_list: "taskList".into(),
            task_item: "taskItem".into(),
            task_checked: "checked".into(),
        }
    }
}

impl MarkdownNames {
    fn node_names(&self) -> [&str; 12] {
        [
            &self.paragraph,
            &self.heading,
            &self.blockquote,
            &self.code_block,
            &self.horizontal_rule,
            &self.hard_break,
            &self.image,
            &self.bullet_list,
            &self.ordered_list,
            &self.list_item,
            &self.task_list,
            &self.task_item,
        ]
    }

    fn mark_names(&self) -> [&str; 4] {
        [&self.strong, &self.emphasis, &self.code, &self.link]
    }
}

/// Documents as Markdown, mapped to the schema by [`MarkdownNames`].
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct MarkdownFormat {
    /// The schema's names for Markdown's constructs.
    pub names: MarkdownNames,
}

impl MarkdownFormat {
    /// A format with the schema's own names.
    pub fn new(names: MarkdownNames) -> Self {
        Self { names }
    }

    /// The node and mark types in `doc` that Markdown cannot express, by
    /// name, sorted: what writing `doc` loses besides attributes Markdown
    /// has no syntax for and whitespace it collapses.
    pub fn losses(&self, doc: &Node) -> Vec<String> {
        let mut lost = BTreeSet::new();
        self.collect_losses(doc, &mut lost);
        lost.into_iter().collect()
    }

    fn collect_losses(&self, node: &Node, lost: &mut BTreeSet<String>) {
        for i in 0..node.child_count() {
            let child = node.child(i);
            let name = child.ty().name();
            // Tables are written as GFM tables or as HTML.
            let in_table = table_role(child.ty()).is_some();
            if !child.is_text() && !in_table && !self.names.node_names().contains(&name) {
                lost.insert(name.to_string());
            }
            for mark in child.marks() {
                let m = mark.ty.name();
                if !self.names.mark_names().contains(&m) && m != self.names.strike {
                    lost.insert(m.to_string());
                }
            }
            self.collect_losses(child, lost);
        }
    }
}

impl MarkdownFormat {
    /// Writes blocks (or inline content, as one paragraph) as Markdown,
    /// without a trailing newline: what a copied slice puts on the
    /// clipboard.
    pub fn serialize_fragment(&self, fragment: &Fragment) -> String {
        Writer { names: &self.names }.fragment(fragment)
    }

    /// Reads Markdown into the blocks of a document of `schema`.
    pub fn parse_fragment(&self, schema: &Schema, input: &str) -> Result<Fragment, FormatError> {
        Ok(self.parse(schema, input)?.content().clone())
    }
}

impl DocFormat for MarkdownFormat {
    type Error = FormatError;

    fn parse(&self, schema: &Schema, input: &str) -> Result<Node, FormatError> {
        let roots = read_mdast(input)?;
        let reader = Reader {
            schema,
            names: &self.names,
            definitions: link_definitions(&roots),
            depth: Cell::new(0),
        };
        let mut blocks = Vec::new();
        for root in &roots {
            blocks.extend(reader.blocks(root.children().map(Vec::as_slice).unwrap_or(&[]))?);
        }
        if blocks.is_empty() {
            blocks.push(reader.node(&self.names.paragraph, Attrs::new(), Vec::new())?);
        }
        let top = schema.top_node_type();
        let doc = reader.node(top.name(), Attrs::new(), blocks)?;
        doc.check()
            .map_err(|e| FormatError::Schema(e.to_string()))?;
        Ok(doc)
    }

    fn serialize(&self, doc: &Node) -> Result<String, FormatError> {
        let writer = Writer { names: &self.names };
        let mut out = writer.blocks(doc);
        if !out.is_empty() {
            out.push('\n');
        }
        Ok(out)
    }

    fn is_lossless_for(&self, schema: &Schema) -> bool {
        // Underlines, custom nodes and attributes beyond those mapped have
        // no Markdown syntax; a schema without any of them still loses
        // empty paragraphs and whitespace-only lines, which Markdown
        // collapses, so no schema is lossless.
        let _ = schema;
        false
    }
}

/// How much Markdown one `markdown-rs` parse reads at most, when the text
/// can be split there: a parse takes time that grows faster than its input
/// (#3949), so a long text is read in parts of about this size.
const PART: usize = 16 * 1024;

/// The mdast of `input`, as roots of consecutive parts.
///
/// A long text is split before lines that start a top-level block whatever
/// came before ([`part_ends`]), and each part is parsed alone. Link and
/// footnote definitions apply to the whole text, so a text whose parts
/// define any is parsed again as a whole.
fn read_mdast(input: &str) -> Result<Vec<Mdast>, FormatError> {
    let parse = |text: &str| {
        to_mdast(text, markdown::ParseOptions::gfm())
            .map(Mdast)
            .map_err(FormatError::Markdown)
    };
    let ends = part_ends(input, PART);
    if ends.len() > 1 {
        let mut start = 0;
        let mut roots = Vec::with_capacity(ends.len());
        for end in ends {
            roots.push(parse(&input[start..end])?);
            start = end;
        }
        if !roots.iter().any(|root| definitions(root).next().is_some()) {
            return Ok(roots);
        }
    }
    Ok(vec![parse(input)?])
}

/// Link and footnote definitions in document order, including those in containers.
fn definitions(node: &mdast::Node) -> impl Iterator<Item = &mdast::Node> {
    let mut stack = vec![node];
    std::iter::from_fn(move || {
        while let Some(node) = stack.pop() {
            match node {
                mdast::Node::FootnoteDefinition(note) => stack.extend(note.children.iter().rev()),
                mdast::Node::Definition(_) => {}
                mdast::Node::Root(_)
                | mdast::Node::Blockquote(_)
                | mdast::Node::List(_)
                | mdast::Node::ListItem(_) => {
                    stack.extend(node.children().into_iter().flatten().rev());
                    continue;
                }
                _ => continue,
            }
            return Some(node);
        }
        None
    })
}

fn link_definitions(roots: &[Mdast]) -> HashMap<&str, &mdast::Definition> {
    let mut links = HashMap::new();
    // read_mdast returns multiple parts only when none has definitions.
    if let [root] = roots {
        for node in definitions(root) {
            if let mdast::Node::Definition(def) = node {
                // CommonMark uses the first definition of an identifier.
                links.entry(def.identifier.as_str()).or_insert(def);
            }
        }
    }
    links
}

/// Where `text` can be split into parts of at least `size` bytes, the
/// last part's end included: before a line that follows a blank line,
/// starts at its first column and can only start a new top-level block.
///
/// A line at the first column after a blank line ends every open block
/// (quotes, items, indented code, paragraphs), except fenced code and the
/// HTML blocks a blank line does not end (comments, `<pre>`, ...), which
/// are followed here, and a list, which a next item continues: lines that
/// may be an item (`-`, `*`, `+`, a digit) are never split before.
fn part_ends(text: &str, size: usize) -> Vec<usize> {
    let mut ends = Vec::new();
    if text.len() <= size {
        ends.push(text.len());
        return ends;
    }
    // The fence of the code being read (character, length), or the text
    // ending the HTML block being read.
    let mut fence: Option<(u8, usize)> = None;
    let mut html: Option<&str> = None;
    let mut blank_before = false;
    let mut start = 0;
    let mut at = 0;
    while at < text.len() {
        let end = text[at..].find('\n').map_or(text.len(), |i| at + i);
        let line = &text[at..end];
        let indent = line.bytes().take_while(|&b| b == b' ').count();
        let rest = &line[indent..];
        if let Some(close) = html {
            if line.to_ascii_lowercase().contains(close) {
                html = None;
            }
        } else if let Some((c, n)) = fence {
            let run = rest.bytes().take_while(|&b| b == c).count();
            if indent < 4 && run >= n && rest[run..].trim().is_empty() {
                fence = None;
            }
        } else {
            if blank_before
                && at - start >= size
                && indent == 0
                && rest
                    .bytes()
                    .next()
                    .is_some_and(|b| !matches!(b, b' ' | b'\t' | b'-' | b'*' | b'+' | b'0'..=b'9'))
            {
                ends.push(at);
                start = at;
            }
            if indent < 4 {
                // Fenced code or an HTML block a blank line does not end,
                // in any container: a split inside one is never made.
                let mut inner = rest;
                loop {
                    let t = inner.trim_start_matches([' ', '\t']);
                    if let Some(q) = t.strip_prefix('>') {
                        inner = q;
                    } else if let Some(m) = item_body(t) {
                        inner = m;
                    } else {
                        inner = t;
                        break;
                    }
                }
                let bytes = inner.as_bytes();
                match bytes.first() {
                    Some(&c @ (b'`' | b'~')) => {
                        let n = bytes.iter().take_while(|&&b| b == c).count();
                        if n >= 3 && (c == b'~' || !inner[n..].contains('`')) {
                            fence = Some((c, n));
                        }
                    }
                    Some(b'<') => {
                        let lower = inner.to_ascii_lowercase();
                        html = html_end(&lower).filter(|close| !lower[1..].contains(close));
                    }
                    _ => {}
                }
            }
        }
        blank_before = line.trim().is_empty();
        at = end + 1;
    }
    ends.push(text.len());
    ends
}

/// `line` after the marker of a list item it starts with, if any.
fn item_body(line: &str) -> Option<&str> {
    let bytes = line.as_bytes();
    let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
    let marker = match bytes.get(digits)? {
        b'-' | b'*' | b'+' if digits == 0 => 1,
        b'.' | b')' if (1..=9).contains(&digits) => digits + 1,
        _ => return None,
    };
    matches!(bytes.get(marker), Some(b' ' | b'\t')).then(|| &line[marker + 1..])
}

/// Reads mdast into the schema's nodes.
struct Reader<'a> {
    schema: &'a Schema,
    names: &'a MarkdownNames,
    definitions: HashMap<&'a str, &'a mdast::Definition>,
    /// How many `blocks` / `inlines` are being read around the current
    /// node ([`MAX_DEPTH`]).
    depth: Cell<usize>,
}

/// How deep blocks and inline content are read: deeper content is its text.
/// The tree is read recursively, so without a bound a paste of thousands of
/// nested quotes or lists ran the stack out (`TextView` bounds it the same
/// way).
const MAX_DEPTH: usize = 64;

impl Reader<'_> {
    fn has_node(&self, name: &str) -> bool {
        self.schema.node_type(name).is_some()
    }

    fn node(&self, name: &str, attrs: Attrs, content: Vec<Node>) -> Result<Node, FormatError> {
        self.schema
            .node(name, Some(attrs), Fragment::from(content), Vec::new())
            .map_err(|e| FormatError::Schema(e.to_string()))
    }

    fn filled_node(
        &self,
        name: &str,
        attrs: Attrs,
        content: Vec<Node>,
    ) -> Result<Node, FormatError> {
        let ty = self
            .schema
            .node_type(name)
            .ok_or_else(|| FormatError::Schema(format!("unknown node type {name}")))?;
        let fragment = Fragment::from(content);
        let node = if ty.valid_content(&fragment) {
            ty.create(Some(attrs), fragment, Vec::new())
                .map_err(|e| FormatError::Schema(e.to_string()))?
        } else {
            ty.create_and_fill(Some(attrs), fragment, Vec::new())
                .ok_or_else(|| FormatError::Schema(format!("cannot fill {name}")))?
        };
        ty.check_attrs(node.attrs())
            .map_err(|e| FormatError::Schema(e.to_string()))?;
        Ok(node)
    }

    fn mark(&self, name: &str, attrs: Attrs) -> Option<Mark> {
        self.schema.mark_type(name)?;
        self.schema.mark(name, Some(attrs)).ok()
    }

    // Whether the schema's paragraphs have `textAlign`.
    fn aligns_paragraphs(&self) -> bool {
        self.schema
            .node_type(&self.names.paragraph)
            .is_some_and(|t| t.spec().attrs.iter().any(|(name, _)| name == TEXT_ALIGN))
    }

    fn paragraph(&self, inline: Vec<Node>) -> Result<Node, FormatError> {
        self.node(&self.names.paragraph, Attrs::new(), inline)
    }

    /// Adds the textblock `make` makes of `content` to `out`. Markdown's
    /// images are inline, but a schema's may be blocks, which no textblock
    /// holds: those split it ([`block_image::runs`]).
    fn textblocks(
        &self,
        content: Vec<Node>,
        make: impl Fn(Vec<Node>) -> Result<Node, FormatError>,
        out: &mut Vec<Node>,
    ) -> Result<(), FormatError> {
        if content.is_empty() {
            out.push(make(content)?);
            return Ok(());
        }
        for run in block_image::runs(&content, &self.names.hard_break) {
            if run[0].is_inline() {
                out.push(make(run)?);
            } else {
                out.extend(run);
            }
        }
        Ok(())
    }

    fn blocks(&self, nodes: &[mdast::Node]) -> Result<Vec<Node>, FormatError> {
        if self.depth.get() >= MAX_DEPTH {
            let text = plain_text(nodes);
            let inline = self.text(text.trim(), Vec::new());
            return Ok(vec![self.paragraph(inline)?]);
        }
        self.depth.set(self.depth.get() + 1);
        let mut out = Vec::new();
        let read = nodes.iter().try_for_each(|node| self.block(node, &mut out));
        self.depth.set(self.depth.get() - 1);
        read.map(|()| out)
    }

    fn block(&self, node: &mdast::Node, out: &mut Vec<Node>) -> Result<(), FormatError> {
        let n = self.names;
        match node {
            mdast::Node::Paragraph(p) => {
                let inline = self.inlines(&p.children, &[]);
                self.textblocks(inline, |inline| self.paragraph(inline), out)?;
            }
            mdast::Node::Heading(h) => {
                let inline = self.inlines(&h.children, &[]);
                if self.has_node(&n.heading) {
                    let mut attrs = Attrs::new();
                    attrs.insert(n.heading_level.clone(), Value::from(h.depth));
                    self.textblocks(
                        inline,
                        |inline| self.node(&n.heading, attrs.clone(), inline),
                        out,
                    )?;
                } else {
                    self.textblocks(inline, |inline| self.paragraph(inline), out)?;
                }
            }
            mdast::Node::Blockquote(q) => {
                let inner = self.blocks(&q.children)?;
                if let Some(quote) = self.schema.node_type(&n.blockquote) {
                    // A quote containing only a definition has no visible blocks.
                    if inner.is_empty() {
                        let empty = quote
                            .create_and_fill(None, Fragment::empty(), Vec::new())
                            .ok_or_else(|| {
                                FormatError::Schema(format!("cannot fill empty {}", n.blockquote))
                            })?;
                        out.push(empty);
                    } else {
                        out.push(self.node(&n.blockquote, Attrs::new(), inner)?);
                    }
                } else {
                    out.extend(inner);
                }
            }
            mdast::Node::Code(c) => {
                let text = self.text(&c.value, Vec::new());
                if self.has_node(&n.code_block) {
                    let mut attrs = Attrs::new();
                    if let Some(lang) = &c.lang {
                        attrs.insert(n.code_language.clone(), Value::from(lang.as_str()));
                    }
                    out.push(self.node(&n.code_block, attrs, text)?);
                } else {
                    out.push(self.paragraph(text)?);
                }
            }
            mdast::Node::ThematicBreak(_) => {
                if self.has_node(&n.horizontal_rule) {
                    out.push(self.node(&n.horizontal_rule, Attrs::new(), Vec::new())?);
                }
            }
            mdast::Node::List(l) => {
                let (name, attrs) = if l.ordered {
                    let mut attrs = Attrs::new();
                    attrs.insert(n.list_start.clone(), Value::from(l.start.unwrap_or(1)));
                    (&n.ordered_list, attrs)
                } else {
                    (&n.bullet_list, Attrs::new())
                };
                let tasks =
                    !l.ordered && self.has_node(&n.task_list) && self.has_node(&n.task_item);
                if self.has_node(name) && self.has_node(&n.list_item) {
                    // GFM task items (`- [x]`) make a task list; a run of
                    // them inside a bullet list splits it there.
                    let mut run: Option<bool> = None;
                    let mut items = Vec::new();
                    for item in &l.children {
                        let checked = match item {
                            mdast::Node::ListItem(i) if tasks => i.checked,
                            _ => None,
                        };
                        if run.is_some_and(|task| task != checked.is_some()) {
                            let list = if run == Some(true) {
                                &n.task_list
                            } else {
                                name
                            };
                            out.push(self.node(list, attrs.clone(), std::mem::take(&mut items))?);
                        }
                        run = Some(checked.is_some());
                        let children = item.children().map(Vec::as_slice).unwrap_or(&[]);
                        let inner = self.blocks(children)?;
                        // List and task items may start with a non-paragraph block or be
                        // empty while schemas like the starter require `paragraph block*`.
                        let (item_name, item_attrs) = match checked {
                            Some(done) => {
                                let mut a = Attrs::new();
                                a.insert(n.task_checked.clone(), Value::Bool(done));
                                (&n.task_item, a)
                            }
                            None => (&n.list_item, Attrs::new()),
                        };
                        items.push(self.filled_node(item_name, item_attrs, inner)?);
                    }
                    let list = if run == Some(true) {
                        &n.task_list
                    } else {
                        name
                    };
                    out.push(self.node(list, attrs, items)?);
                } else {
                    for item in &l.children {
                        out.extend(self.blocks(item.children().map(Vec::as_slice).unwrap_or(&[]))?);
                    }
                }
            }
            mdast::Node::Table(t) if table_node_types(self.schema).is_some() => {
                out.push(self.table(t)?);
            }
            mdast::Node::Html(h)
                if is_html_table(&h.value) && table_node_types(self.schema).is_some() =>
            {
                // A table written as HTML: read with the schema's rules.
                let parsed =
                    DomParser::from_schema(self.schema).parse(&h.value, &ParseOptions::default());
                for i in 0..parsed.child_count() {
                    out.push(parsed.child(i).clone());
                }
            }
            mdast::Node::Html(h) => {
                let text = self.text(&h.value, Vec::new());
                out.push(self.paragraph(text)?);
            }
            other => match other.children() {
                // Containers the schema does not know (tables, footnotes)
                // keep their blocks; what has no children keeps its text.
                Some(children) if children.iter().any(is_block) => {
                    out.extend(self.blocks(children)?);
                }
                _ => {
                    let inline = self.inlines(std::slice::from_ref(other), &[]);
                    if !inline.is_empty() {
                        self.textblocks(inline, |inline| self.paragraph(inline), out)?;
                    }
                }
            },
        }
        Ok(())
    }

    // A GFM table: its first row of header cells, each cell a paragraph,
    // rows short of the header's cells filled with empty ones.
    fn table(&self, table: &mdast::Table) -> Result<Node, FormatError> {
        let Some(types) = table_node_types(self.schema) else {
            return Err(FormatError::Schema("the schema has no tables".into()));
        };
        let width = table.align.len().max(1);
        let make = |e: crate::rich_editor::model::SchemaError| FormatError::Schema(e.to_string());
        let mut rows = Vec::new();
        // A wide header over many short rows asks for far more cells than it
        // has text: the empty ones of a column are one node, and a table too
        // large to map keeps its rows short.
        let filled = TableMap::fits(width, table.children.len());
        let mut blanks: Vec<Option<Node>> = vec![None; width];
        for (i, row) in table.children.iter().enumerate() {
            let ty = if i == 0 {
                &types.header_cell
            } else {
                &types.cell
            };
            let cells_in = row.children().map(Vec::as_slice).unwrap_or(&[]);
            let mut cells = Vec::new();
            let count = if filled { width } else { cells_in.len() };
            for (j, blank) in blanks.iter_mut().enumerate().take(count) {
                let missing = i > 0 && j >= cells_in.len();
                if let Some(cell) = blank.as_ref().filter(|_| missing) {
                    cells.push(cell.clone());
                    continue;
                }
                let inline = match cells_in.get(j) {
                    Some(cell) => {
                        self.inlines(cell.children().map(Vec::as_slice).unwrap_or(&[]), &[])
                    }
                    None => Vec::new(),
                };
                // A column's alignment (`:---:`) is its paragraphs'
                // `textAlign`, where the schema has it.
                let mut attrs = Attrs::new();
                if let Some(align) = table.align.get(j).and_then(|a| match a {
                    mdast::AlignKind::Left => Some("left"),
                    mdast::AlignKind::Center => Some("center"),
                    mdast::AlignKind::Right => Some("right"),
                    mdast::AlignKind::None => None,
                }) && self.aligns_paragraphs()
                {
                    attrs.insert(TEXT_ALIGN.into(), Value::from(align));
                }
                let mut blocks = Vec::new();
                self.textblocks(
                    inline,
                    |inline| self.node(&self.names.paragraph, attrs.clone(), inline),
                    &mut blocks,
                )?;
                let cell = ty
                    .create(None, Fragment::from(blocks), Vec::new())
                    .map_err(make)?;
                if missing {
                    *blank = Some(cell.clone());
                }
                cells.push(cell);
            }
            rows.push(
                types
                    .row
                    .create(None, Fragment::from(cells), Vec::new())
                    .map_err(make)?,
            );
        }
        types
            .table
            .create(None, Fragment::from(rows), Vec::new())
            .map_err(make)
    }

    fn text(&self, text: &str, marks: Vec<Mark>) -> Vec<Node> {
        if text.is_empty() {
            Vec::new()
        } else {
            vec![self.schema.text(text, marks)]
        }
    }

    fn inlines(&self, nodes: &[mdast::Node], marks: &[Mark]) -> Vec<Node> {
        if self.depth.get() >= MAX_DEPTH {
            return self.text(&plain_text(nodes), marks.to_vec());
        }
        self.depth.set(self.depth.get() + 1);
        let mut out = Vec::new();
        for node in nodes {
            self.inline(node, marks, &mut out);
        }
        self.depth.set(self.depth.get() - 1);
        out
    }

    fn with_mark(&self, marks: &[Mark], name: &str, attrs: Attrs) -> Vec<Mark> {
        match self.mark(name, attrs) {
            Some(mark) => mark.add_to_set(marks),
            None => marks.to_vec(),
        }
    }

    fn inline(&self, node: &mdast::Node, marks: &[Mark], out: &mut Vec<Node>) {
        let n = self.names;
        match node {
            mdast::Node::Text(t) => out.extend(self.text(&t.value, marks.to_vec())),
            mdast::Node::Html(h) => out.extend(self.text(&h.value, marks.to_vec())),
            mdast::Node::InlineCode(c) => {
                let marks = self.with_mark(marks, &n.code, Attrs::new());
                out.extend(self.text(&c.value, marks));
            }
            mdast::Node::Strong(s) => {
                let marks = self.with_mark(marks, &n.strong, Attrs::new());
                out.extend(self.inlines(&s.children, &marks));
            }
            mdast::Node::Emphasis(e) => {
                let marks = self.with_mark(marks, &n.emphasis, Attrs::new());
                out.extend(self.inlines(&e.children, &marks));
            }
            mdast::Node::Delete(d) => {
                let marks = self.with_mark(marks, &n.strike, Attrs::new());
                out.extend(self.inlines(&d.children, &marks));
            }
            // GFM can nest an autolink inside a link label. Let its
            // children inherit the enclosing link's marks below.
            mdast::Node::Link(l) if !marks.iter().any(|m| m.ty.name() == n.link) => {
                let marks = self.link_marks(marks, &l.url, l.title.as_deref());
                out.extend(self.inlines(&l.children, &marks));
            }
            mdast::Node::LinkReference(l) => {
                if let Some(def) = self.definitions.get(l.identifier.as_str()) {
                    let marks = self.link_marks(marks, &def.url, def.title.as_deref());
                    out.extend(self.inlines(&l.children, &marks));
                } else {
                    out.extend(self.inlines(&l.children, marks));
                }
            }
            mdast::Node::Break(_) => {
                match self
                    .schema
                    .node(&n.hard_break, None, Fragment::empty(), marks.to_vec())
                {
                    Ok(node) if self.has_node(&n.hard_break) => out.push(node),
                    _ => out.extend(self.text("\n", marks.to_vec())),
                }
            }
            mdast::Node::Image(i) => {
                self.image(&i.alt, &i.url, i.title.as_deref(), marks, out);
            }
            mdast::Node::ImageReference(i) => {
                if let Some(def) = self.definitions.get(i.identifier.as_str()) {
                    self.image(&i.alt, &def.url, def.title.as_deref(), marks, out);
                } else {
                    out.extend(self.text(&i.alt, marks.to_vec()));
                }
            }
            other => match other.children() {
                Some(children) => out.extend(self.inlines(children, marks)),
                None => out.extend(self.text(&other.to_string(), marks.to_vec())),
            },
        }
    }

    fn link_marks(&self, marks: &[Mark], url: &str, title: Option<&str>) -> Vec<Mark> {
        let mut attrs = Attrs::new();
        attrs.insert("href".into(), Value::from(url));
        attrs.insert("title".into(), title.map_or(Value::Null, Value::from));
        self.with_mark(marks, &self.names.link, attrs)
    }

    fn image(
        &self,
        alt: &str,
        url: &str,
        title: Option<&str>,
        marks: &[Mark],
        out: &mut Vec<Node>,
    ) {
        let mut attrs = Attrs::new();
        attrs.insert("src".into(), Value::from(url));
        attrs.insert("alt".into(), Value::from(alt));
        attrs.insert("title".into(), title.map_or(Value::Null, Value::from));
        // A block takes no marks (a linked image's link).
        let inline = self
            .schema
            .node_type(&self.names.image)
            .is_some_and(|ty| ty.is_inline());
        let node_marks = if inline { marks.to_vec() } else { Vec::new() };
        match self.schema.node(
            &self.names.image,
            Some(attrs),
            Fragment::empty(),
            node_marks,
        ) {
            Ok(node) => out.push(node),
            Err(_) => out.extend(self.text(alt, marks.to_vec())),
        }
    }
}

// An HTML block holding a table.
// The paragraph attribute a table column's alignment reads and writes.
const TEXT_ALIGN: &str = "textAlign";

// An HTML block holding a table.
fn is_html_table(html: &str) -> bool {
    html.trim_start()
        .get(..6)
        .is_some_and(|start| start.eq_ignore_ascii_case("<table"))
}

/// An image node as Markdown: `![alt](src "title")`.
fn image_text(node: &Node) -> String {
    let attr = |key: &str| {
        node.attrs()
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
    };
    format!(
        "![{}]({})",
        escape(attr("alt"), false, true, 0),
        destination(attr("src"), attr("title"))
    )
}

fn is_block(node: &mdast::Node) -> bool {
    matches!(
        node,
        mdast::Node::Paragraph(_)
            | mdast::Node::Heading(_)
            | mdast::Node::Blockquote(_)
            | mdast::Node::Code(_)
            | mdast::Node::List(_)
            | mdast::Node::ThematicBreak(_)
            | mdast::Node::Table(_)
            | mdast::Node::TableRow(_)
            | mdast::Node::TableCell(_)
    )
}

/// Writes documents as Markdown.
struct Writer<'a> {
    names: &'a MarkdownNames,
}

impl Writer<'_> {
    /// A container's blocks, separated by blank lines.
    fn blocks(&self, node: &Node) -> String {
        self.fragment(node.content())
    }

    /// Blocks separated by blank lines, or inline content as one line.
    fn fragment(&self, fragment: &Fragment) -> String {
        if fragment.child_count() > 0 && fragment.child(0).is_inline() {
            return self.inline(fragment, None);
        }
        self.block_nodes(fragment.children())
    }

    fn block_nodes(&self, nodes: &[Node]) -> String {
        let mut parts = Vec::new();
        // Blank lines can separate items of one loose list. Only a
        // change of marker separates adjacent lists of the same type.
        for run in nodes.chunk_by(|a, b| a.ty() == b.ty()) {
            for (i, node) in run.iter().enumerate() {
                parts.push(self.block(node, i % 2 == 1));
            }
        }
        parts.join("\n\n")
    }

    fn block(&self, node: &Node, alternate_list_marker: bool) -> String {
        let n = self.names;
        let name = node.ty().name();
        if name == n.heading {
            let level = node
                .attrs()
                .get(&n.heading_level)
                .and_then(Value::as_u64)
                .unwrap_or(1)
                .clamp(1, 6);
            let mut title = self.inline(node.content(), Some(level));
            // ATX headings end at the first line break. Setext headings
            // can span lines and express the first two levels.
            let setext = level <= 2 && title.contains('\n');
            if !setext {
                // A final run of hashes after a space or tab closes an ATX
                // heading. Escaping the first hash keeps the whole run as text.
                let end = title.trim_end_matches([' ', '\t']);
                let before = end.trim_end_matches('#');
                if before.len() < end.len() && before.ends_with([' ', '\t']) {
                    title.insert(before.len(), '\\');
                }
            }
            // Both forms trim whitespace. Protect just the outermost
            // space or tab after the inline writer has closed the marks.
            for (space, reference) in [(' ', "&#32;"), ('\t', "&#9;")] {
                if title.starts_with(space) {
                    title.replace_range(..1, reference);
                }
                if title.ends_with(space) {
                    title.replace_range(title.len() - 1.., reference);
                }
            }
            if setext {
                title.push_str(if level == 1 { "\n===" } else { "\n---" });
                title
            } else {
                format!("{} {title}", "#".repeat(level as usize))
            }
        } else if name == n.blockquote {
            prefix_lines(&self.blocks(node), "> ", ">")
        } else if name == n.code_block {
            let text = node.text_content();
            let fence = "`".repeat(longest_run(&text, '`').max(2) + 1);
            let lang = node
                .attrs()
                .get(&n.code_language)
                .and_then(Value::as_str)
                .unwrap_or("");
            let lang = code_language(lang);
            format!("{fence}{lang}\n{text}\n{fence}")
        } else if name == n.horizontal_rule {
            "---".into()
        } else if name == n.bullet_list || name == n.ordered_list || name == n.task_list {
            self.list(node, alternate_list_marker)
        } else if table_role(node.ty()) == Some(TableRole::Table) {
            self.table(node)
        } else if node.is_textblock() {
            self.inline(node.content(), None)
        } else if name == n.image {
            image_text(node)
        } else if node.is_leaf() {
            String::new()
        } else {
            self.blocks(node)
        }
    }

    // A pipe table when GFM can express it, else the table's HTML (one
    // line, so it stays one HTML block).
    fn table(&self, table: &Node) -> String {
        match self.pipe_table(table) {
            Some(text) => text,
            None => DomSerializer::from_schema(table.ty().schema())
                .serialize_node(table)
                .replace('\n', " "),
        }
    }

    fn pipe_table(&self, table: &Node) -> Option<String> {
        let mut lines = Vec::new();
        let mut width = None;
        // Each column's alignment: its first row's cell's paragraph's.
        let mut aligns = Vec::new();
        for i in 0..table.child_count() {
            let row = table.child(i);
            let mut cells = Vec::new();
            for j in 0..row.child_count() {
                let cell = row.child(j);
                let header = table_role(cell.ty()) == Some(TableRole::HeaderCell);
                if header != (i == 0) || colspan(cell) != 1 || rowspan(cell) != 1 {
                    return None;
                }
                let paragraph = cell.first_child()?;
                if cell.child_count() != 1
                    || paragraph.ty().name() != self.names.paragraph
                    || (0..paragraph.child_count()).any(|k| !paragraph.child(k).is_text())
                {
                    return None;
                }
                let text = self.inline(paragraph.content(), None);
                if text.contains('\n') {
                    return None;
                }
                if i == 0 {
                    aligns.push(
                        match paragraph.attrs().get(TEXT_ALIGN).and_then(Value::as_str) {
                            Some("left") => ":---",
                            Some("center") => ":---:",
                            Some("right") => "---:",
                            _ => "---",
                        },
                    );
                }
                cells.push(escape_cell_pipes(&text));
            }
            match width {
                None => width = Some(cells.len()),
                Some(w) if w != cells.len() => return None,
                _ => {}
            }
            lines.push(format!("| {} |", cells.join(" | ")));
            if i == 0 {
                lines.push(format!("| {} |", aligns.join(" | ")));
            }
        }
        (width? > 0).then(|| lines.join("\n"))
    }

    fn list(&self, node: &Node, alternate: bool) -> String {
        let ordered = node.ty().name() == self.names.ordered_list;
        let delimiter = if alternate { ')' } else { '.' };
        let bullet = if alternate { "+ " } else { "- " };
        let start = node
            .attrs()
            .get(&self.names.list_start)
            .and_then(Value::as_u64)
            .unwrap_or(1);
        // A list whose items are one block each is tight; otherwise loose,
        // so items' paragraphs read back as such either way.
        let tight = (0..node.child_count()).all(|i| node.child(i).child_count() <= 1);
        let mut items = Vec::new();
        for i in 0..node.child_count() {
            let child = node.child(i);
            let marker = if ordered {
                format!("{}{delimiter} ", start + i as u64)
            } else {
                bullet.to_string()
            };
            let indent = " ".repeat(marker.len());
            let marker = if child.ty().name() == self.names.task_item {
                let done = child
                    .attrs()
                    .get(&self.names.task_checked)
                    .and_then(Value::as_bool)
                    == Some(true);
                format!("{marker}[{}] ", if done { 'x' } else { ' ' })
            } else {
                marker
            };
            let mut item = String::new();
            let blocks = child.content().children();
            // The starter schema fills in a paragraph before a leading
            // block. A blank line after a bare marker ends the item, so
            // put the block on the very next line, indented as usual.
            // A task's checkbox needs text on its own line, which an image
            // is, so there it follows the checkbox.
            let body = if let [first, next, ..] = blocks
                && first.ty().name() == self.names.paragraph
                && first.child_count() == 0
                && next.ty().name() != self.names.paragraph
                && (child.ty().name() == self.names.list_item
                    || next.ty().name() == self.names.image)
            {
                if child.ty().name() == self.names.list_item {
                    item.push_str(marker.trim_end());
                }
                self.block_nodes(&blocks[1..])
            } else {
                self.blocks(child)
            };
            for line in body.split('\n') {
                if item.is_empty() {
                    item.push_str(&marker);
                } else {
                    item.push('\n');
                    if !line.is_empty() {
                        item.push_str(&indent);
                    }
                }
                item.push_str(line);
            }
            items.push(item);
        }
        items.join(if tight { "\n" } else { "\n\n" })
    }

    /// A textblock's inline content with its marks.
    fn inline(&self, block: &Fragment, heading_level: Option<u64>) -> String {
        let n = self.names;
        let mut out = String::new();
        let mut open: Vec<Mark> = Vec::new();
        let mut line_start = true;
        for i in 0..block.child_count() {
            let child = block.child(i);
            let mut marks: Vec<Mark> = child
                .marks()
                .iter()
                .filter(|m| {
                    let name = m.ty.name();
                    name != n.code && (n.mark_names().contains(&name) || name == n.strike)
                })
                .cloned()
                .collect();
            let code = child.marks().iter().any(|m| m.ty.name() == n.code);
            let linked = marks.iter().any(|m| m.ty.name() == n.link);
            // Move a whitespace-only link with its label. Only keep emphasis
            // already open that can close after the link or continues past it.
            if linked
                && !code
                && marks.len() > 1
                && let Some(text) = child.text()
                && !text.is_ascii()
                && text.chars().all(|c| self.edge_space(c, &marks))
            {
                let next = block
                    .children()
                    .get(i + 1)
                    .filter(|node| touches_mark(node));
                marks.retain(|m| {
                    m.ty.name() == n.link
                        || (m.is_in_set(&open) && next.is_none_or(|node| m.is_in_set(node.marks())))
                });
            }
            // Marks already open stay open: they go first, so `*a **b***`
            // does not close and reopen the emphasis around `b`.
            let keep = open
                .iter()
                .take_while(|m| marks.iter().any(|x| x.eq(m)))
                .count();
            marks.retain(|m| !open[..keep].iter().any(|o| o.eq(m)));
            marks.splice(0..0, open[..keep].iter().cloned());
            // Closing an enclosing link or strike can split a run of
            // nested emphasis even though the next node continues it.
            let reopen_emphasis = open
                .get(keep)
                .is_some_and(|m| m.ty.name() == n.link || m.ty.name() == n.strike)
                && self.has_nested_emphasis(&open[keep + 1..])
                && marks[keep..].iter().any(|m| {
                    (m.ty.name() == n.strong || m.ty.name() == n.emphasis)
                        && m.is_in_set(&open[keep..])
                });
            // Close the open marks this child does not continue, from the
            // innermost, with trailing whitespace moved after them.
            if keep < open.len() {
                self.close_marks(&mut out, &open[keep..], Some(child));
                open.truncate(keep);
            }
            let mut content = if let Some(text) = child.text() {
                if code {
                    code_span(text)
                } else {
                    // Keep the reference outside any opening marks, like
                    // the spaces below. A blank last line after a break
                    // needs its indentation too, unlike a blank paragraph.
                    let (text, line_start) = if line_start
                        && heading_level.is_none()
                        && let Some(reference) = text.chars().next().and_then(space_reference)
                        && (block.child_count() > 1
                            || !text.trim_start_matches([' ', '\t']).is_empty())
                    {
                        out.push_str(reference);
                        (&text[1..], false)
                    } else {
                        (text, line_start)
                    };
                    // A heading run that must stay on one line needs the
                    // same line ending references as a link label.
                    let single_line =
                        heading_level.is_some_and(|level| heading_needs_references(text, level));
                    // A bare www. can become a link once the leading
                    // spaces move outside the opening delimiter.
                    let start = if keep < marks.len() {
                        text.len()
                            - text
                                .trim_start_matches(|c| self.edge_space(c, &marks[keep..]))
                                .len()
                    } else {
                        0
                    };
                    escape(text, line_start, linked || single_line, start)
                }
            } else if child.ty().name() == n.hard_break {
                // A hard break needs a following line in the same block.
                if heading_level.is_some_and(|level| level > 2 || i + 1 == block.child_count()) {
                    LINE_FEED_REFERENCE.to_string()
                } else {
                    "\\\n".to_string()
                }
            } else if child.ty().name() == n.image {
                image_text(child)
            } else {
                String::new()
            };
            // A soft break can start the next run after trailing spaces
            // have moved outside the previous run's closing marks.
            if i > 0 && heading_level.is_none() && content.starts_with(['\r', '\n']) {
                escape_trailing_space(&mut out);
            }
            if keep < marks.len() {
                // Keep an internal space inside the reopened run. Only
                // the first character has to touch the delimiter.
                if reopen_emphasis && content.starts_with([' ', '\t']) {
                    let space = if content.starts_with(' ') {
                        "&#32;"
                    } else {
                        "&#9;"
                    };
                    content.replace_range(..1, space);
                }
                // Leading whitespace stays outside the delimiters, which
                // must touch the text to open. When nothing follows the
                // whitespace (or the node has no Markdown form), skip
                // opening marks so they do not close empty.
                let trimmed = content.trim_start_matches(|c| self.edge_space(c, &marks[keep..]));
                out.push_str(&content[..content.len() - trimmed.len()]);
                if !trimmed.is_empty() {
                    self.nest_emphasis(&mut marks, keep, &block.children()[i + 1..], &out);
                    for mark in &marks[keep..] {
                        // A `!` before a link's `[` would make it an image.
                        // `escape` sees one text node at a time, so such a
                        // `!` is still bare here.
                        if mark.ty.name() == n.link && out.ends_with('!') {
                            out.insert(out.len() - 1, '\\');
                        }
                        out.push_str(&self.open(mark));
                    }
                    open.extend_from_slice(&marks[keep..]);
                    out.push_str(trimmed);
                }
            } else {
                out.push_str(&content);
            }
            line_start = out.ends_with('\n');
        }
        let trailing_space = self.close_marks(&mut out, &open, None);
        // Keep the reference outside the marks. Leave blank paragraphs alone.
        if trailing_space && heading_level.is_none() {
            escape_trailing_space(&mut out);
        }
        out
    }

    // Unicode spaces prevent emphasis and strike delimiters from opening
    // or closing. They are ordinary text in link labels and paragraphs.
    fn edge_space(&self, c: char, marks: &[Mark]) -> bool {
        matches!(c, ' ' | '\t')
            || (unicode_space(c) && marks.iter().any(|m| m.ty.name() != self.names.link))
    }

    /// Close the innermost mark first, inserting the delimiters before any
    /// trailing spaces. Return whether nonblank text ends in those spaces.
    fn close_marks(&self, out: &mut String, marks: &[Mark], next: Option<&Node>) -> bool {
        // A link's brackets protect its label, unless a following word
        // needs a space after the outer delimiter for it to close.
        let mut at = if marks.last().is_some_and(|m| m.ty.name() == self.names.link)
            && !next.is_some_and(touches_mark)
        {
            out.trim_end_matches([' ', '\t']).len()
        } else {
            out.trim_end_matches(|c| self.edge_space(c, marks)).len()
        };
        // A delimiter cannot close against a soft break. Keep the first
        // space after the break inside the mark as a reference.
        if at < out.len()
            && out[..at].ends_with(['\r', '\n'])
            && let Some(c) = out[at..].chars().next().filter(|&c| unicode_space(c))
        {
            let reference = format!("&#{};", u32::from(c));
            out.replace_range(at..at + c.len_utf8(), &reference);
            at += reference.len();
        }
        let trailing_space = at != 0 && at < out.len();
        for mark in marks.iter().rev() {
            let close = self.close(mark);
            out.insert_str(at, &close);
            at += close.len();
        }
        trailing_space
    }

    fn has_nested_emphasis(&self, marks: &[Mark]) -> bool {
        marks.len() >= 2
            && marks.iter().any(|m| m.ty.name() == self.names.strong)
            && marks.iter().any(|m| m.ty.name() == self.names.emphasis)
    }

    /// When strong and emphasis start together, open the longer run
    /// first. Closing both and reopening strong would write `*****`.
    fn nest_emphasis(&self, marks: &mut [Mark], keep: usize, rest: &[Node], before: &str) {
        if !self.has_nested_emphasis(&marks[keep..]) {
            return;
        }
        // Keep the asterisks together inside links and strikethrough.
        // Their brackets or tildes separate the runs when they end.
        // After a word, `~~***` cannot open strikethrough.
        let mut start = keep;
        for name in [&self.names.link, &self.names.strike] {
            let Some(i) = marks[start..].iter().position(|m| m.ty.name() == name) else {
                continue;
            };
            if name == &self.names.strike && start == 0 && before.ends_with(char::is_alphanumeric) {
                marks[i..].rotate_left(1);
            } else {
                marks[start..=start + i].rotate_right(1);
                start += 1;
            }
        }
        let (outer, pair) = marks.split_at_mut(start);
        let [first, second, ..] = pair else {
            return;
        };
        for node in rest {
            let next = node.marks();
            if !outer.iter().all(|m| m.is_in_set(next)) || !second.is_in_set(next) {
                break;
            }
            if !first.is_in_set(next) {
                // A new link already separates the closing and opening
                // stars. Wrapping it could put a closing star in a word.
                if !next
                    .iter()
                    .any(|m| m.ty.name() == self.names.link && !m.is_in_set(outer))
                {
                    pair.swap(0, 1);
                }
                break;
            }
        }
    }

    fn open(&self, mark: &Mark) -> String {
        let n = self.names;
        let name = mark.ty.name();
        if name == n.strong {
            "**".into()
        } else if name == n.emphasis {
            "*".into()
        } else if name == n.strike {
            "~~".into()
        } else if name == n.link {
            "[".into()
        } else {
            String::new()
        }
    }

    fn close(&self, mark: &Mark) -> String {
        if mark.ty.name() == self.names.link {
            let attr = |k: &str| {
                mark.attrs
                    .get(k)
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            };
            format!("]({})", destination(&attr("href"), &attr("title")))
        } else {
            self.open(mark)
        }
    }
}

fn prefix_lines(text: &str, prefix: &str, empty: &str) -> String {
    text.split('\n')
        .map(|line| {
            if line.is_empty() {
                empty.to_string()
            } else {
                format!("{prefix}{line}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn longest_run(text: &str, c: char) -> usize {
    let (mut best, mut run) = (0, 0);
    for ch in text.chars() {
        run = if ch == c { run + 1 } else { 0 };
        best = best.max(run);
    }
    best
}

/// Setext headings can span lines, but a blank line ends the heading
/// and whitespace at a line boundary can be lost or become a hard break.
fn heading_needs_references(text: &str, level: u64) -> bool {
    if !text.contains(['\r', '\n']) {
        return false;
    }
    level > 2
        || text.contains('\r')
        || text
            .split('\n')
            .any(|line| line.is_empty() || line.trim_ascii().len() != line.len())
}

/// A backtick fence cannot have a backtick in its info string. Markdown
/// splits off the language before decoding escapes and references, so
/// keep whitespace in that token and protect literal escapes too.
fn code_language(lang: &str) -> Cow<'_, str> {
    if !lang.bytes().any(|b| b == b'`' || b.is_ascii_whitespace()) {
        return Cow::Borrowed(lang);
    }
    let mut out = String::with_capacity(lang.len() + 4);
    for c in lang.chars() {
        if matches!(c, '`' | '\\' | '&') || c.is_ascii_whitespace() {
            let _ = write!(out, "&#{};", u32::from(c));
        } else {
            out.push(c);
        }
    }
    Cow::Owned(out)
}

/// A code span whose fence is longer than the backtick runs inside.
fn code_span(text: &str) -> String {
    let fence = "`".repeat(longest_run(text, '`') + 1);
    // Keep backticks apart from the fence. CommonMark also strips one space
    // from each end when both are present, unless the span is all spaces.
    let pad = if text.starts_with('`')
        || text.ends_with('`')
        || (text.starts_with(' ') && text.ends_with(' ') && text.bytes().any(|b| b != b' '))
    {
        " "
    } else {
        ""
    };
    format!("{fence}{pad}{text}{pad}{fence}")
}

/// Whether the text after an `&` starts a CommonMark character reference.
fn starts_character_reference(rest: &str) -> bool {
    // The longest name has 31 bytes. Bound the search even for a URL
    // with many query parameters and no semicolon.
    let Some(end) = rest.bytes().take(32).position(|b| b == b';') else {
        return false;
    };
    match &rest.as_bytes()[..end] {
        [b'#', b'x' | b'X', digits @ ..] => {
            (1..=6).contains(&digits.len()) && digits.iter().all(u8::is_ascii_hexdigit)
        }
        [b'#', digits @ ..] => {
            (1..=7).contains(&digits.len()) && digits.iter().all(u8::is_ascii_digit)
        }
        _ => html5ever::data::NAMED_ENTITIES.contains_key(&rest[..=end]),
    }
}

const LINE_FEED_REFERENCE: &str = "&#10;";

fn unicode_space(c: char) -> bool {
    c >= '\u{a0}' && c.is_whitespace()
}

fn touches_mark(node: &Node) -> bool {
    node.text()
        .is_none_or(|s| !s.starts_with(char::is_whitespace))
}

/// A reference protects whitespace at either end of a paragraph line.
fn space_reference(c: char) -> Option<&'static str> {
    match c {
        ' ' => Some("&#32;"),
        '\t' => Some("&#9;"),
        _ => None,
    }
}

/// Only the last space or tab needs a reference. The rest are then
/// ordinary text, even before a soft break.
fn escape_trailing_space(out: &mut String) {
    if let Some(reference) = out.chars().next_back().and_then(space_reference) {
        out.pop();
        out.push_str(reference);
    }
}

/// Literal line endings can split a label or title into blocks and are
/// forbidden in destinations.
fn line_ending_reference(c: char) -> Option<&'static str> {
    match c {
        '\r' => Some("&#13;"),
        '\n' => Some(LINE_FEED_REFERENCE),
        _ => None,
    }
}

/// A link or image destination and its optional quoted title.
fn destination(url: &str, title: &str) -> String {
    fn push_escaped(out: &mut String, value: &str, delimiters: &[char]) {
        for (i, c) in value.char_indices() {
            if let Some(reference) = line_ending_reference(c) {
                out.push_str(reference);
                continue;
            }
            if c == '\\'
                || delimiters.contains(&c)
                || (c == '&' && starts_character_reference(&value[i + 1..]))
            {
                out.push('\\');
            }
            out.push(c);
        }
    }

    let mut out = String::with_capacity(url.len() + title.len() + 5);
    let wrap = url.is_empty()
        || url.bytes().any(|b| match b {
            b'\r' | b'\n' => false,
            b' ' | b'(' | b')' | b'<' | b'>' => true,
            _ => b.is_ascii_control(),
        });
    if wrap {
        out.push('<');
    }
    push_escaped(&mut out, url, &['<', '>']);
    if wrap {
        out.push('>');
    }
    if !title.is_empty() {
        out.push_str(" \"");
        push_escaped(&mut out, title, &['"']);
        out.push('"');
    }
    out
}

/// GFM recognizes bare URLs and email addresses even after the user
/// removes a link. Escape a separator so the address stays plain text.
fn autolink_separator(before: &str, rest: &[char]) -> bool {
    match rest {
        [':', '/', '/', domain @ ..] => {
            let scheme = before
                .rsplit(|c: char| !c.is_ascii_alphabetic())
                .next()
                .unwrap();
            (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
                && domain
                    .iter()
                    .find(|&&c| !matches!(c, '.' | '-'))
                    .is_some_and(|c| !c.is_whitespace() && !c.is_ascii_punctuation())
        }
        // A closing mark after `www.` is enough for GFM to link `www`.
        ['.', ..] => before
            .as_bytes()
            .split_last_chunk::<3>()
            .is_some_and(|(prefix, www)| {
                www.eq_ignore_ascii_case(b"www")
                    && matches!(
                        prefix.last(),
                        None | Some(b' ' | b'\t' | b'\n' | b'(' | b'*' | b'_' | b'[' | b']' | b'~')
                    )
            }),
        ['@', domain @ ..] => {
            // An underscore is already escaped, so it splits the email token.
            let prefix = before.trim_end_matches(|c: char| {
                c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')
            });
            if prefix.len() == before.len() || prefix.ends_with('/') {
                return false;
            }
            // GFM needs a dot in the domain and a letter at its end.
            let mut dot = false;
            let mut letter = false;
            for (i, &c) in domain.iter().enumerate() {
                match c {
                    '.' if domain.get(i + 1).is_some_and(char::is_ascii_alphanumeric) => dot = true,
                    '/' if prefix
                        .as_bytes()
                        .last_chunk::<5>()
                        .is_some_and(|s| s.eq_ignore_ascii_case(b"xmpp:")) => {}
                    '-' | 'a'..='z' | 'A'..='Z' | '0'..='9' => {}
                    _ => break,
                }
                letter = c.is_ascii_alphabetic();
            }
            dot && letter
        }
        _ => false,
    }
}

/// Escapes text so it reads back as the same text: the characters that
/// open inline syntax everywhere, and what starts a block at a line's
/// start (`#`, `>`, list markers, setext underlines).
/// `start` counts the leading bytes of whitespace outside the marks.
fn escape(text: &str, mut line_start: bool, in_label: bool, start: usize) -> String {
    let inline_special = |c| matches!(c, '\\' | '*' | '_' | '`' | '[' | ']' | '<' | '~' | '|');
    let mut out = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    // GFM reads escapes inside a bare URL literally. Break the autolink
    // even in a label when it could swallow a backslash or a character reference.
    let escape_autolinks = !in_label
        || chars
            .iter()
            .any(|&c| inline_special(c) || matches!(c, '\r' | '\n' | '&'));
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if line_start {
            // The writer handles the initial indentation before opening
            // marks. A soft break can start another line within this node.
            if i > 0
                && let Some(reference) = space_reference(c)
            {
                out.push_str(reference);
                line_start = false;
                i += 1;
                continue;
            }
            match c {
                '#' | '>' | '-' | '+' | '=' => out.push('\\'),
                d if d.is_ascii_digit() => {
                    let end = chars[i..]
                        .iter()
                        .position(|c| !c.is_ascii_digit())
                        .map_or(chars.len(), |p| i + p);
                    if matches!(chars.get(end), Some('.' | ')')) {
                        out.extend(&chars[i..end]);
                        out.push('\\');
                        out.push(chars[end]);
                        i = end + 1;
                        line_start = false;
                        continue;
                    }
                }
                _ => {}
            }
        }
        match c {
            '\r' | '\n' if !in_label => {
                // Do not leave the opening delimiter against a soft break.
                if out.len() == start
                    && let Some(c) = out.chars().next_back().filter(|&c| unicode_space(c))
                {
                    out.pop();
                    let _ = write!(out, "&#{};", u32::from(c));
                } else {
                    escape_trailing_space(&mut out);
                }
            }
            c if inline_special(c) => out.push('\\'),
            '&' if chars
                .get(i + 1)
                .is_some_and(|c| c.is_ascii_alphanumeric() || *c == '#') =>
            {
                out.push('\\')
            }
            '!' if chars.get(i + 1) == Some(&'[') => out.push('\\'),
            ':' | '.' | '@'
                if escape_autolinks && autolink_separator(&out[start..], &chars[i..]) =>
            {
                out.push('\\')
            }
            _ => {}
        }
        if in_label && let Some(reference) = line_ending_reference(c) {
            out.push_str(reference);
        } else {
            out.push(c);
        }
        line_start = !in_label && c == '\n';
        i += 1;
    }
    out
}

/// `text` with each pipe the inline writer left bare escaped (in code
/// spans), so a GFM table cell ends only at its own pipes: pipes already
/// escaped (after an odd run of backslashes) stay as they are.
fn escape_cell_pipes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut backslashes = 0;
    for c in text.chars() {
        if c == '|' && backslashes % 2 == 0 {
            out.push('\\');
        }
        backslashes = if c == '\\' { backslashes + 1 } else { 0 };
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rich_editor::extensions::starter;

    fn round_trip(md: &str) -> (Node, String) {
        round_trip_in(starter::schema(), md)
    }

    /// [`round_trip`] with images in the text.
    fn round_trip_inline(md: &str) -> (Node, String) {
        round_trip_in(starter::inline_image_schema(), md)
    }

    fn round_trip_in(schema: Schema, md: &str) -> (Node, String) {
        let f = MarkdownFormat::default();
        let doc = f.parse(&schema, md).unwrap();
        let out = f.serialize(&doc).unwrap();
        let again = f.parse(&schema, &out).unwrap();
        assert!(doc.eq(&again), "not stable: {md:?} -> {out:?}");
        (doc, out)
    }

    /// Deeply nested Markdown (pasted or set by the app) is read with a
    /// bounded depth: deeper content is kept as text, and the tree is
    /// dropped without recursion, so no input runs the stack out on a
    /// thread of a common size.
    #[test]
    fn deeply_nested_markdown_is_read_without_running_the_stack_out() {
        let deep = |depth: usize| {
            // Each list item opens with its text: the starter schema's list
            // items start with a paragraph.
            let list: String = (0..depth / 10)
                .map(|i| format!("{}- deep\n", "  ".repeat(i)))
                .collect();
            [format!("{}deep\n", "> ".repeat(depth)), list]
        };
        std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(move || {
                let schema = starter::schema();
                let f = MarkdownFormat::default();
                for md in deep(5_000) {
                    let doc = f.parse(&schema, &md).unwrap();
                    assert!(doc.text_content().contains("deep"), "{md:.20}");
                    f.serialize(&doc).unwrap();
                }
                // Shallow nesting is read as before.
                let doc = f.parse(&schema, "> > > quoted\n").unwrap();
                assert_eq!(doc.child(0).child(0).child(0).ty().name(), "blockquote");
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn blocks_round_trip() {
        let md =
            "# One\n\n### Three\n\n> quote\n>\n> more\n\n```rust\nfn x() {}\n```\n\n---\n\nend\n";
        let (doc, out) = round_trip(md);
        assert_eq!(out, md);
        assert_eq!(doc.child(0).ty().name(), "heading");
        assert_eq!(doc.child(1).attrs().get("level"), Some(&Value::from(3)));
        assert_eq!(
            doc.child(3).attrs().get("language"),
            Some(&Value::from("rust"))
        );
        assert_eq!(doc.child(4).ty().name(), "horizontalRule");
    }

    #[test]
    fn backticks_in_code_languages_keep_the_following_blocks_outside() {
        for lang in ["foo`bar", "`first", "last`", "a``b", "`"] {
            let md = format!("~~~{lang}\nhello\n~~~\n\n# After\n\nBody\n");
            let (doc, _) = round_trip(&md);
            assert_eq!(
                doc.child(0).attrs().get("language"),
                Some(&Value::from(lang))
            );
            assert_eq!(doc.child(1).ty().name(), "heading");
            assert_eq!(doc.child(2).ty().name(), "paragraph");
        }
    }

    #[test]
    fn code_language_references_keep_the_fence_longer_than_the_code() {
        let md = "````a&#96;b\n```\n~~~\n````\n\nAfter\n";
        assert_eq!(round_trip(md).1, md);
    }

    #[test]
    fn backticks_in_code_languages_preserve_literal_escapes() {
        let (doc, _) = round_trip("~~~a&#92;`&amp;copy;&#32;b\nx\n~~~\n");
        assert_eq!(
            doc.child(0).attrs().get("language"),
            Some(&Value::from("a\\`&copy; b"))
        );
    }

    #[test]
    fn whitespace_in_code_languages_stays_in_one_token() {
        for (encoded, lang) in [
            ("Objective&#32;C", "Objective C"),
            ("&#9;one&#9;two&#32;", "\tone\ttwo "),
            ("&#32;", " "),
            ("a&#12;b", "a\x0cb"),
            ("a&#92;*&#32;&#38;copy;", "a\\* &copy;"),
        ] {
            let md = format!("```{encoded}\nhello\n```\n");
            let (doc, out) = round_trip(&md);
            assert_eq!(
                doc.child(0).attrs().get("language"),
                Some(&Value::from(lang))
            );
            assert_eq!(out, md);
        }
    }

    #[test]
    fn line_endings_in_code_languages_stay_out_of_the_code() {
        for (encoded, lang) in [
            ("a&#10;b", "a\nb"),
            ("a&#13;b", "a\rb"),
            ("a&#13;&#10;b", "a\r\nb"),
        ] {
            let md = format!("~~~{encoded}\nhello\n~~~\n\n# After\n");
            let (doc, _) = round_trip(&md);
            assert_eq!(
                doc.child(0).attrs().get("language"),
                Some(&Value::from(lang))
            );
            assert_eq!(doc.child(0).text_content(), "hello");
            assert_eq!(doc.child(1).ty().name(), "heading");
        }
    }

    #[test]
    fn multiline_headings_keep_their_level_and_content() {
        for md in [
            "First\nsecond\nthird\n===\n",
            "Release notes\nSecond line ###\n---\n\nBody\n",
            "> First\n> second\n> ---\n",
        ] {
            let (_, out) = round_trip(md);
            assert_eq!(out, md);
        }
        round_trip("Release notes\n[Guide](/doc) ###\n---\n\nBody\n");
        round_trip("> First\n> **second**\n> ---\n");
    }

    #[test]
    fn multiline_headings_preserve_line_endings_that_would_split_or_trim_text() {
        for md in [
            "First\rsecond\n---",
            "# First&#10;&#10;second",
            "## First&#10; second",
            "## &#10;First&#10;",
            "First&#13;&#10;&#13;&#10;second\n---",
            "### First&#10;second",
            r"### https\://example.org&#10;second",
        ] {
            round_trip(md);
        }
    }

    #[test]
    fn multiline_headings_keep_hard_breaks() {
        for md in ["One\\\ntwo\n===\n", "One  \ntwo\n---\n"] {
            let (doc, _) = round_trip(md);
            assert_eq!(doc.child(0).child(1).ty().name(), "hardBreak");
        }
    }

    #[test]
    fn heading_breaks_without_markdown_syntax_read_as_newlines() {
        let schema = starter::schema();
        let doc = DomParser::from_schema(&schema).parse(
            "<h3>One<br>two</h3><h2>End<br></h2>",
            &ParseOptions::default(),
        );
        let md = MarkdownFormat::default().serialize(&doc).unwrap();
        assert_eq!(md, "### One&#10;two\n\n## End&#10;\n");
        let (back, out) = round_trip(&md);
        assert_eq!(back.child(0).text_content(), "One\ntwo");
        assert_eq!(back.child(1).text_content(), "End\n");
        assert_eq!(out, md);
    }

    #[test]
    fn headings_keep_leading_and_trailing_whitespace() {
        for md in [
            "# &#32;# Plan\n",
            "## Plan&#9;\n",
            "### &#9;  Plan  &#32;\n",
            "#### &#32;**Plan**&#9;\n",
            "##### &#9;[Plan](/plan)&#32;\n",
            "###### &#32;\n",
        ] {
            assert_eq!(round_trip(md).1, md);
        }
    }

    #[test]
    fn multiline_headings_keep_leading_and_trailing_whitespace() {
        for md in [
            "&#32;First\\\nsecond&#9;\n===\n",
            "### &#32;First&#10;second&#9;\n",
        ] {
            assert_eq!(round_trip(md).1, md);
        }
        let (_, out) = round_trip("> &#9;**First**\n> second&#32;\n> ---\n");
        assert_eq!(out, "> ## &#9;**First**&#10;second&#32;\n");
    }

    #[test]
    fn headings_keep_literal_trailing_hashes() {
        for (md, expected) in [
            ("# Version \\#\n", "# Version \\#\n"),
            ("Version ##\n==========\n", "# Version \\##\n"),
            ("## **Version** &#35;\n", "## **Version** \\#\n"),
            ("# Version\t\\###\n", "# Version\t\\###\n"),
            ("# C#\n", "# C#\n"),
            ("# \\##\n", "# \\##\n"),
            ("# Version # tag\n", "# Version # tag\n"),
            ("# Version ###\n", "# Version\n"),
            ("Paragraph #\n", "Paragraph #\n"),
        ] {
            let (_, out) = round_trip(md);
            assert_eq!(out, expected);
        }
    }

    #[test]
    fn heading_hashes_before_trailing_whitespace_are_escaped() {
        let (_, out) = round_trip("# Version &#35;&#32;&#9;\n");
        assert_eq!(out, "# Version \\# &#9;\n");
    }

    #[test]
    fn lists_round_trip() {
        let (doc, out) = round_trip("- a\n- b\n  - nested\n\n3. three\n4. four\n");
        assert_eq!(out, "- a\n\n- b\n\n  - nested\n\n3. three\n4. four\n");
        assert_eq!(doc.child(0).ty().name(), "bulletList");
        assert_eq!(doc.child(1).attrs().get("start"), Some(&Value::from(3)));
    }

    #[test]
    fn list_items_keep_their_first_block() {
        for (md, kind) in [
            ("- # Heading\n- next\n", "heading"),
            ("- > quote\n- next\n", "blockquote"),
            ("- ```rs\n  let x = 1;\n  ```\n- next\n", "codeBlock"),
            ("- - nested\n- next\n", "bulletList"),
            ("- 3. nested\n- next\n", "orderedList"),
            ("- ***\n- next\n", "horizontalRule"),
        ] {
            let (doc, _) = round_trip(md);
            let list = doc.child(0);
            assert_eq!(list.child_count(), 2);
            assert_eq!(list.child(0).child(1).ty().name(), kind);
        }
    }

    #[test]
    fn ordered_list_items_indent_the_first_block_to_the_marker_width() {
        let md = "9. > quote\n10. # Heading\n\n    More\n\n11. next\n";
        let (doc, out) = round_trip(md);
        assert_eq!(doc.child(0).attrs().get("start"), Some(&Value::from(9)));
        assert_eq!(
            out,
            "9.\n   > quote\n\n10.\n    # Heading\n\n    More\n\n11. next\n"
        );
    }

    #[test]
    fn nested_list_items_keep_their_first_block() {
        let md = "-\n  -\n    # Heading\n\n  - next\n\n- last\n";
        assert_eq!(round_trip(md).1, md);
    }

    #[test]
    fn adjacent_ordered_lists_keep_their_starts() {
        let md = "1. one\n\n5) five\n6) six\n\n1. restart\n";
        let (doc, out) = round_trip(md);
        assert_eq!(doc.child_count(), 3);
        assert_eq!(doc.child(1).attrs().get("start"), Some(&Value::from(5)));
        assert_eq!(out, md);
    }

    #[test]
    fn adjacent_bullet_and_task_lists_stay_separate() {
        for md in [
            "- a\n\n+ b\n+ c\n\n- d\n",
            "- [x] done\n\n+ [ ] next\n\n- [x] last\n",
        ] {
            let (doc, out) = round_trip(md);
            assert_eq!(doc.child_count(), 3);
            assert_eq!(out, md);
        }
    }

    #[test]
    fn adjacent_list_markers_are_local_to_each_container() {
        let md = "- outer\n\n+ next\n\n  - nested\n\n  + another\n\nAfter\n\n- last\n";
        assert_eq!(round_trip(md).1, md);
    }

    #[test]
    fn task_lists_round_trip() {
        let (doc, out) = round_trip("- a\n\n- [x] done\n- [ ] todo\n");
        assert_eq!(doc.child(0).ty().name(), "bulletList");
        let tasks = doc.child(1);
        assert_eq!(tasks.ty().name(), "taskList");
        assert_eq!(
            tasks.child(0).attrs().get("checked"),
            Some(&Value::Bool(true))
        );
        assert_eq!(
            tasks.child(1).attrs().get("checked"),
            Some(&Value::Bool(false))
        );
        assert!(out.ends_with("- [x] done\n- [ ] todo\n"), "{out:?}");
    }

    #[test]
    fn parses_non_paragraph_first_list_and_task_items() {
        let schema = starter::schema();
        let f = MarkdownFormat::default();

        // Bullet item starting with a fenced code block.
        let doc = f.parse(&schema, "- ```rs\n  let x = 1;\n  ```\n").unwrap();
        let item = doc.child(0).child(0);
        assert_eq!(doc.child(0).ty().name(), "bulletList");
        assert_eq!(item.ty().name(), "listItem");
        assert_eq!(item.child_count(), 2);
        assert_eq!(item.child(0).ty().name(), "paragraph");
        assert_eq!(item.child(0).text_content(), "");
        assert_eq!(item.child(1).ty().name(), "codeBlock");
        assert_eq!(
            item.child(1).attrs().get("language"),
            Some(&Value::from("rs"))
        );
        assert_eq!(item.child(1).text_content(), "let x = 1;");

        // Unindented fenced code directly after a bullet marker also parses.
        let unindented = f.parse(&schema, "- ```rs\nlet x = 1;\n```\n").unwrap();
        let unindented_item = unindented.child(0).child(0);
        assert_eq!(unindented.child(0).ty().name(), "bulletList");
        assert_eq!(unindented_item.child(0).ty().name(), "paragraph");
        assert_eq!(unindented_item.child(1).ty().name(), "codeBlock");

        // Bullet item starting with a blockquote.
        let doc = f.parse(&schema, "- > quoted\n").unwrap();
        let item = doc.child(0).child(0);
        assert_eq!(item.child_count(), 2);
        assert_eq!(item.child(0).ty().name(), "paragraph");
        assert_eq!(item.child(0).text_content(), "");
        assert_eq!(item.child(1).ty().name(), "blockquote");
        assert_eq!(item.child(1).text_content(), "quoted");

        // Bullet item starting with a nested list: inner paragraph-first item keeps 1 child.
        let doc = f.parse(&schema, "- - nested\n").unwrap();
        let outer_item = doc.child(0).child(0);
        assert_eq!(outer_item.child_count(), 2);
        assert_eq!(outer_item.child(0).ty().name(), "paragraph");
        assert_eq!(outer_item.child(0).text_content(), "");
        let nested_list = outer_item.child(1);
        assert_eq!(nested_list.ty().name(), "bulletList");
        let inner_item = nested_list.child(0);
        assert_eq!(inner_item.child_count(), 1);
        assert_eq!(inner_item.child(0).ty().name(), "paragraph");
        assert_eq!(inner_item.child(0).text_content(), "nested");

        // Bullet item starting with a heading.
        let doc = f.parse(&schema, "- # heading\n").unwrap();
        let item = doc.child(0).child(0);
        assert_eq!(item.child_count(), 2);
        assert_eq!(item.child(0).ty().name(), "paragraph");
        assert_eq!(item.child(1).ty().name(), "heading");
        assert_eq!(item.child(1).attrs().get("level"), Some(&Value::from(1)));
        assert_eq!(item.child(1).text_content(), "heading");

        // Bullet and ordered items starting with a thematic break.
        let doc = f.parse(&schema, "- ***\n").unwrap();
        let item = doc.child(0).child(0);
        assert_eq!(doc.child(0).ty().name(), "bulletList");
        assert_eq!(item.child_count(), 2);
        assert_eq!(item.child(0).ty().name(), "paragraph");
        assert_eq!(item.child(1).ty().name(), "horizontalRule");

        let doc = f.parse(&schema, "1. ---\n").unwrap();
        let item = doc.child(0).child(0);
        assert_eq!(doc.child(0).ty().name(), "orderedList");
        assert_eq!(item.child_count(), 2);
        assert_eq!(item.child(0).ty().name(), "paragraph");
        assert_eq!(item.child(1).ty().name(), "horizontalRule");

        // Ordered items starting with a blockquote and heading.
        let doc = f.parse(&schema, "3. > quoted\n4. # heading\n").unwrap();
        let ordered = doc.child(0);
        assert_eq!(ordered.ty().name(), "orderedList");
        assert_eq!(ordered.attrs().get("start"), Some(&Value::from(3)));
        assert_eq!(ordered.child_count(), 2);
        assert_eq!(ordered.child(0).child(0).ty().name(), "paragraph");
        assert_eq!(ordered.child(0).child(1).ty().name(), "blockquote");
        assert_eq!(ordered.child(1).child(0).ty().name(), "paragraph");
        assert_eq!(ordered.child(1).child(1).ty().name(), "heading");

        // Empty list items (bare marker, ordered marker, definition-only item).
        for md in ["-\n", "1.\n", "- [def]: /url\n"] {
            let doc = f.parse(&schema, md).unwrap();
            let item = doc.child(0).child(0);
            assert_eq!(item.ty().name(), "listItem", "{md:?}");
            assert_eq!(item.child_count(), 1, "{md:?}");
            assert_eq!(item.child(0).ty().name(), "paragraph", "{md:?}");
            assert_eq!(item.child(0).text_content(), "", "{md:?}");
        }

        // Normal paragraph-first lists and GFM task items do not gain extra paragraphs.
        let doc = f.parse(&schema, "- first\n- second\n").unwrap();
        assert_eq!(doc.child(0).child(0).child_count(), 1);
        assert_eq!(doc.child(0).child(1).child_count(), 1);

        let doc = f.parse(&schema, "- [x] > quoted\n").unwrap();
        let task = doc.child(0).child(0);
        assert_eq!(doc.child(0).ty().name(), "taskList");
        assert_eq!(task.ty().name(), "taskItem");
        assert_eq!(task.attrs().get("checked"), Some(&Value::Bool(true)));
        assert_eq!(task.child_count(), 1);
        assert_eq!(task.child(0).ty().name(), "paragraph");
        assert_eq!(task.child(0).text_content(), "> quoted");

        let doc = f.parse(&schema, "- [ ] ```\ncode\n```\n").unwrap();
        let task = doc.child(0).child(0);
        assert_eq!(doc.child(0).ty().name(), "taskList");
        assert_eq!(task.attrs().get("checked"), Some(&Value::Bool(false)));
        assert_eq!(task.child(0).ty().name(), "paragraph");

        // Non-paragraph-first and empty mdast task items preserve `checked` and fill a paragraph.
        let task_mdast = mdast::Node::List(mdast::List {
            ordered: false,
            start: None,
            spread: false,
            position: None,
            children: vec![
                mdast::Node::ListItem(mdast::ListItem {
                    spread: false,
                    checked: Some(true),
                    position: None,
                    children: vec![mdast::Node::Blockquote(mdast::Blockquote {
                        position: None,
                        children: vec![mdast::Node::Paragraph(mdast::Paragraph {
                            position: None,
                            children: vec![mdast::Node::Text(mdast::Text {
                                value: "quoted".into(),
                                position: None,
                            })],
                        })],
                    })],
                }),
                mdast::Node::ListItem(mdast::ListItem {
                    spread: false,
                    checked: Some(false),
                    position: None,
                    children: vec![mdast::Node::Code(mdast::Code {
                        value: "let x = 1;".into(),
                        lang: Some("rs".into()),
                        meta: None,
                        position: None,
                    })],
                }),
                mdast::Node::ListItem(mdast::ListItem {
                    spread: false,
                    checked: Some(true),
                    position: None,
                    children: Vec::new(),
                }),
            ],
        });
        let reader = Reader {
            schema: &schema,
            names: &f.names,
            definitions: HashMap::new(),
            depth: Cell::new(0),
        };
        let blocks = reader.blocks(&[task_mdast]).unwrap();
        let doc = schema
            .node("doc", None, Fragment::from(blocks), Vec::new())
            .unwrap();
        doc.check().unwrap();
        let tasks = doc.child(0);
        assert_eq!(tasks.ty().name(), "taskList");
        assert_eq!(tasks.child_count(), 3);

        let checked_quote = tasks.child(0);
        assert_eq!(checked_quote.ty().name(), "taskItem");
        assert_eq!(
            checked_quote.attrs().get("checked"),
            Some(&Value::Bool(true))
        );
        assert_eq!(checked_quote.child_count(), 2);
        assert_eq!(checked_quote.child(0).ty().name(), "paragraph");
        assert_eq!(checked_quote.child(0).text_content(), "");
        assert_eq!(checked_quote.child(1).ty().name(), "blockquote");
        assert_eq!(checked_quote.child(1).text_content(), "quoted");

        let unchecked_code = tasks.child(1);
        assert_eq!(
            unchecked_code.attrs().get("checked"),
            Some(&Value::Bool(false))
        );
        assert_eq!(unchecked_code.child_count(), 2);
        assert_eq!(unchecked_code.child(0).ty().name(), "paragraph");
        assert_eq!(unchecked_code.child(1).ty().name(), "codeBlock");
        assert_eq!(unchecked_code.child(1).text_content(), "let x = 1;");

        let empty_task = tasks.child(2);
        assert_eq!(empty_task.attrs().get("checked"), Some(&Value::Bool(true)));
        assert_eq!(empty_task.child_count(), 1);
        assert_eq!(empty_task.child(0).ty().name(), "paragraph");
        assert_eq!(empty_task.child(0).text_content(), "");
    }

    #[test]
    fn list_items_respect_custom_schema_content_expressions() {
        let f = MarkdownFormat::default();

        // A schema allowing `block+` directly in `listItem` does not prepend an empty paragraph.
        let mut spec = starter::schema_spec();
        spec.nodes
            .iter_mut()
            .find(|(name, _)| name == "listItem")
            .unwrap()
            .1
            .content = Some("block+".into());
        let block_list_schema = Schema::new(spec).unwrap();

        let doc = f.parse(&block_list_schema, "- > quoted\n").unwrap();
        let item = doc.child(0).child(0);
        assert_eq!(item.child_count(), 1);
        assert_eq!(item.child(0).ty().name(), "blockquote");
        assert_eq!(item.child(0).text_content(), "quoted");

        let doc = f
            .parse(&block_list_schema, "- ```rs\n  let x = 1;\n  ```\n")
            .unwrap();
        let item = doc.child(0).child(0);
        assert_eq!(item.child_count(), 1);
        assert_eq!(item.child(0).ty().name(), "codeBlock");
        assert_eq!(item.child(0).text_content(), "let x = 1;");

        let doc = f.parse(&block_list_schema, "-\n").unwrap();
        let item = doc.child(0).child(0);
        assert_eq!(item.child_count(), 1);
        assert_eq!(item.child(0).ty().name(), "paragraph");

        // A schema restricting `listItem` to `paragraph+` still rejects unfillable non-paragraphs.
        let mut strict_spec = starter::schema_spec();
        strict_spec
            .nodes
            .iter_mut()
            .find(|(name, _)| name == "listItem")
            .unwrap()
            .1
            .content = Some("paragraph+".into());
        let strict_schema = Schema::new(strict_spec).unwrap();

        assert!(matches!(
            f.parse(&strict_schema, "- > quoted\n"),
            Err(FormatError::Schema(_))
        ));
        assert!(f.parse(&strict_schema, "- plain\n").is_ok());
    }

    #[test]
    fn marks_round_trip() {
        let md = "**bold** and *it **both*** ``co`de`` ~~gone~~ [link](https://x.y \"T\")\n";
        let (doc, out) = round_trip(md);
        assert_eq!(out, md);
        let para = doc.child(0);
        assert!(para.child(0).marks().iter().any(|m| m.ty.name() == "bold"));
    }

    #[test]
    fn nested_emphasis_keeps_the_longer_mark_open() {
        for (md, expected) in [
            ("**_重要_：请保存**", "***重要*：请保存**"),
            ("__*Note* to self__", "***Note* to self**"),
            ("*__Note__: save*", "***Note**: save*"),
            ("**_both_**", "***both***"),
        ] {
            let (_, out) = round_trip(md);
            assert_eq!(out.trim_end(), expected);
        }
    }

    #[test]
    fn nested_emphasis_spans_inline_nodes() {
        for md in [
            "[**_Note_: save**](/guide)",
            "**_one [two](/guide) three_: save**",
            "**_one ~~two~~ three_!**",
            "**_one\\\ntwo_!**",
        ] {
            round_trip(md);
        }
    }

    #[test]
    fn nested_emphasis_respects_link_and_strike_boundaries() {
        for md in [
            "**_[first](/a) last_: save**",
            "pre**_[Note](/a)\tanother_!**",
            "pre[***Note***](/a)**next**",
            "[***Note***](/a)[**ok**](/b)tail",
            "~~***Note!***~~***next***",
            "pre*__~~Note~~ another__!*",
            "~~***Note***~~[**ok**](/b)tail",
        ] {
            round_trip(md);
        }
    }

    #[test]
    fn nested_emphasis_is_independent_of_schema_order() {
        let mut spec = starter::schema_spec();
        spec.marks.reverse();
        let schema = Schema::new(spec).unwrap();
        let f = MarkdownFormat::default();
        let doc = f.parse(&schema, "*__Note__: save*").unwrap();
        let out = f.serialize(&doc).unwrap();
        assert!(doc.eq(&f.parse(&schema, &out).unwrap()), "{out:?}");
    }

    #[test]
    fn code_spans_preserve_surrounding_spaces() {
        for md in [
            "`  a  `\n",
            "`   a  `\n",
            "`  \t  `\n",
            "`\ta\t`\n",
            "` a`\n",
            "`a `\n",
            "`   `\n",
            "`` `a` ``\n",
        ] {
            let (_, out) = round_trip(md);
            assert_eq!(out, md);
        }
    }

    #[test]
    fn urls_in_link_labels_keep_the_explicit_destination_and_title() {
        for md in [
            r#"[https://example.org](/guide "Guide")"#,
            r#"[See https://example.org here](/guide "Guide")"#,
        ] {
            let (_, out) = round_trip(md);
            assert_eq!(out.trim_end(), md);
        }
    }

    #[test]
    fn urls_in_reference_link_labels_keep_the_definition() {
        let (_, out) =
            round_trip("[**www.example.org**][doc] and www.example.org\n\n[doc]: /guide \"Guide\"");
        assert_eq!(
            out.trim_end(),
            r#"[**www.example.org**](/guide "Guide") and [www.example.org](http://www.example.org)"#
        );
    }

    #[test]
    fn urls_in_link_text_do_not_accumulate_backslashes() {
        for md in [
            "https://example.org/file_name",
            r#"[https://example.org/a*b](/guide "Guide")"#,
            "[www.example.org/a~b][doc]\n\n[doc]: /guide",
        ] {
            let (_, out) = round_trip(md);
            assert_eq!(round_trip(&out).1, out);
        }
    }

    #[test]
    fn urls_in_image_alt_text_do_not_accumulate_backslashes() {
        for md in [
            "![https://example.org/file_name](/map.png)",
            r#"![http://example.org/a\b](/map.png "Map")"#,
            "![www.example.org/a|b][map]\n\n[map]: /map.png",
        ] {
            let (_, out) = round_trip(md);
            assert_eq!(round_trip(&out).1, out);
        }
    }

    #[test]
    fn link_destinations_preserve_backslashes() {
        for md in [r"[folder](C:\\docs\\)", r"[guide](guides\\#intro)"] {
            let (_, out) = round_trip(md);
            assert_eq!(out.trim_end(), md);
        }
    }

    #[test]
    fn image_destinations_preserve_backslashes() {
        for md in [
            r#"![plan](<C:\\My Docs\\> "Plan")"#,
            r"![chart](plots\\#1.png)",
            r"![arrow](<a\\\>b>)",
        ] {
            let (_, out) = round_trip(md);
            assert_eq!(out.trim_end(), md);
        }
    }

    #[test]
    fn destinations_preserve_tabs() {
        for md in [
            "[doc](<docs\tv2>)",
            "![map](<maps\t1.png> \"Map\")",
            "[start](<\tstart>)",
            "![end](<end\t>)",
        ] {
            let (_, out) = round_trip(md);
            assert_eq!(out.trim_end(), md);
        }
    }

    #[test]
    fn reference_image_preserves_decoded_tab() {
        let (_, out) = round_trip("![map][id]\n\n[id]: maps&#9;1.png");
        assert_eq!(out, "![map](<maps\t1.png>)\n");
    }

    #[test]
    fn destinations_preserve_ascii_controls() {
        for c in ('\0'..='\x1f').chain(['\x7f']) {
            if matches!(c, '\r' | '\n') {
                continue;
            }
            let md = format!("[doc](<a{c}b>)![map](<c{c}d.png>)");
            let (_, out) = round_trip_inline(&md);
            assert_eq!(out.trim_end(), md);
        }
    }

    #[test]
    fn destinations_preserve_line_endings() {
        for md in [
            "[doc](a&#13;b)",
            "![map](a&#10;b.png \"Map\")",
            r"[both](<a b&#13;&#10;c\&#10;>)",
        ] {
            let (_, out) = round_trip(md);
            assert_eq!(out.trim_end(), md);
        }
    }

    #[test]
    fn destinations_preserve_literal_character_references() {
        for md in [
            r"[doc](docs/\&copy;.html)",
            r"![map](<My Maps/\&#35;1.png>)",
            r"[path](dir\\\&#x2F;file)",
            r"[math](/\&CounterClockwiseContourIntegral;\&#X00003B;)",
        ] {
            let (_, out) = round_trip(md);
            assert_eq!(out.trim_end(), md);
        }
    }

    #[test]
    fn titles_preserve_line_endings() {
        for md in [
            r#"[doc](/a "first&#10;&#10;last")"#,
            r#"![map](/map.png "a&#13;&#10;&#13;&#10;b")"#,
            r#"[doc](/a "a&#13;  &#13;b")"#,
            r#"![map](/map.png "a&#10;# heading")"#,
        ] {
            let (_, out) = round_trip(md);
            assert_eq!(out.trim_end(), md);
        }
    }

    #[test]
    fn reference_image_title_preserves_blank_lines_and_literal_references() {
        let (_, out) = round_trip("![map][id]\n\n[id]: /map.png \"a&#10;&#10;&amp;#10;\"");
        assert_eq!(out.trim_end(), r#"![map](/map.png "a&#10;&#10;\&#10;")"#);
    }

    #[test]
    fn link_text_and_image_alt_preserve_blank_lines() {
        for md in [
            r#"[first&#10;&#10;last](/doc "Guide")"#,
            r#"![first&#13;&#10;&#13;&#10;last](/map.png "Map")"#,
            r"[a&#13;  &#13;b](/doc)",
            r"![a&#10;&#10;\&#10;](/map.png)",
            r"[**a&#10;&#10;b**](/doc)",
            r"[![a&#10;&#10;b](/map.png)](/doc)",
            r"[https\://example.org&#10;&#10;guide](/doc)",
            r"[https\://example.org\&#10;\&#10;guide](/doc)",
            r"![www\.example.org&#13;&#10;&#13;&#10;map](/map.png)",
        ] {
            let (_, out) = round_trip_inline(md);
            assert_eq!(out.trim_end(), md);
        }
    }

    #[test]
    fn reference_labels_preserve_blank_lines() {
        let (_, out) = round_trip_inline(
            "[a&#10;&#10;b][doc] ![c&#10;&#10;d][map]\n\n[doc]: /doc\n[map]: /map.png",
        );
        assert_eq!(out, "[a&#10;&#10;b](/doc) ![c&#10;&#10;d](/map.png)\n");
    }

    #[test]
    fn titles_preserve_literal_character_references() {
        let (_, out) = round_trip(r#"![plan](/plan.png "A &amp;amp; \"B\"")"#);
        assert_eq!(out.trim_end(), r#"![plan](/plan.png "A \&amp; \"B\"")"#);
    }

    #[test]
    fn destinations_leave_other_ampersands_unescaped() {
        let (_, out) = round_trip("[search](/?q=a&amp;sort=asc&page=2)");
        assert_eq!(out.trim_end(), "[search](/?q=a&sort=asc&page=2)");

        let md = "[doc](/&unknown;/&copy/&#xZZ;/&#12345678;)";
        let (_, out) = round_trip(md);
        assert_eq!(out.trim_end(), md);
    }

    #[test]
    fn reference_links_and_images_match_their_inline_forms() {
        let references = r#"See [**guide**][Doc], [doc][], [DOC], and ![preview][img].

> Quoted text.
>
> [doc]: /guide "Manual"

[doc]: /ignored
[IMG]: /preview.png "Preview"
"#;
        let inline = r#"See [**guide**](/guide "Manual"), [doc](/guide "Manual"), [DOC](/guide "Manual"), and ![preview](/preview.png "Preview").

> Quoted text."#;
        let (actual, _) = round_trip(references);
        let (expected, _) = round_trip(inline);
        assert!(actual.eq(&expected));
    }

    #[test]
    fn a_definition_alone_in_a_quote_still_resolves() {
        let (doc, _) = round_trip("[guide]\n\n> [guide]: /guide\n");
        let (expected, _) = round_trip("[guide](/guide)\n\n>\n");
        assert!(doc.eq(&expected));
    }

    #[test]
    fn references_keep_their_text_when_the_schema_has_no_link_or_image() {
        let format = MarkdownFormat::new(MarkdownNames {
            link: "missingLink".into(),
            image: "missingImage".into(),
            ..Default::default()
        });
        let schema = starter::schema();
        let doc = format
            .parse(&schema, "[label][id] ![alt][id] [unknown]\n\n[id]: /target")
            .unwrap();
        assert_eq!(doc.text_content(), "label alt [unknown]");
    }

    #[test]
    fn hard_breaks_round_trip() {
        let (doc, out) = round_trip("one\\\ntwo\n");
        assert_eq!(out, "one\\\ntwo\n");
        assert_eq!(doc.child(0).child(1).ty().name(), "hardBreak");

        let md = "one\ntwo\n\n[three\\\nfour](/doc)\n";
        let (doc, out) = round_trip(md);
        assert_eq!(out, md);
        assert_eq!(doc.child(1).child(1).ty().name(), "hardBreak");
    }

    #[test]
    fn paragraph_indentation_does_not_start_a_block() {
        for md in [
            "&#32;# Title",
            "&#32; - item",
            "&#32;  1. item",
            "&#32;> quote",
            "&#32;---",
            "&#32;   plain text",
            "&#9;code",
        ] {
            let (doc, out) = round_trip(md);
            assert_eq!(doc.child(0).ty().name(), "paragraph");
            assert_eq!(out.trim_end(), md);
        }
    }

    #[test]
    fn paragraph_indentation_survives_breaks_and_containers() {
        for md in [
            "first\n&#32;# second",
            "first\\\n&#32;- second",
            "first\\\n&#9;second",
            "> &#32;# Title",
            "- &#32;   **bold**",
            "3. &#9;[label](/doc)",
            "&#32;   ![map](/map.png)",
        ] {
            round_trip(md);
        }
    }

    #[test]
    fn paragraph_indentation_in_copied_inline_content() {
        let schema = starter::schema();
        let f = MarkdownFormat::default();
        let text = "  # Plan";
        let fragment = Fragment::from(vec![schema.text(text, Vec::new())]);
        let md = f.serialize_fragment(&fragment);
        let blocks = f.parse_fragment(&schema, &md).unwrap();
        assert_eq!(blocks.child(0).ty().name(), "paragraph");
        assert_eq!(blocks.child(0).text_content(), text);
    }

    #[test]
    fn paragraph_indentation_leaves_code_literal() {
        for md in ["`first\n    second`\n", "```rs\n    code\n```\n"] {
            assert_eq!(round_trip(md).1, md);
        }
    }

    #[test]
    fn paragraph_trailing_whitespace_round_trips() {
        for md in [
            "\u{a0}&#32;\n",
            "\u{3000}&#9;\n",
            "text&#32;\n",
            "text &#32;\n",
            "text\t&#9;\n",
            "&#32;text&#32;\n",
            "**bold**&#32;\n",
            "first\\\n&#32; &#9;\n",
            "> quote&#9;\n",
            "- item &#32;\n",
        ] {
            assert_eq!(round_trip(md).1, md);
        }
    }

    #[test]
    fn paragraph_trailing_whitespace_keeps_soft_breaks() {
        for md in [
            "first &#32;\nsecond",
            "first&#9;\nsecond",
            "first &#32;\rsecond",
            "first &#32;\r\nsecond",
            "**first &#32;\nsecond**",
            "&#32;**&#32;\nsecond**",
            "a ~~&#12288;\nb~~",
            "a **b\n&#160;** c",
            "> first &#32;\n> second",
            "- first &#32;\n  second",
        ] {
            round_trip(md);
        }
    }

    #[test]
    fn paragraph_trailing_whitespace_in_copied_inline_content() {
        let schema = starter::schema();
        let f = MarkdownFormat::default();
        let bold = schema.mark("bold", None).unwrap();
        let fragment = Fragment::from(vec![
            schema.text("first  ", vec![bold]),
            schema.text("\nsecond\t", Vec::new()),
        ]);
        let md = f.serialize_fragment(&fragment);
        assert_eq!(md, "**first** &#32;\nsecond&#9;");
        let blocks = f.parse_fragment(&schema, &md).unwrap();
        assert_eq!(blocks.child(0).text_content(), "first  \nsecond\t");
    }

    #[test]
    fn paragraph_trailing_whitespace_leaves_hard_breaks_and_code_alone() {
        for md in [
            "first  \\\nsecond\n",
            "`first  \nsecond`\n",
            "```rs\nfirst  \nsecond\t\n```\n",
        ] {
            assert_eq!(round_trip(md).1, md);
        }
    }

    #[test]
    fn whitespace_moves_outside_marks() {
        let schema = starter::schema();
        let bold = schema.mark("bold", None).unwrap();
        let para = schema
            .node(
                "paragraph",
                None,
                Fragment::from(vec![
                    schema.text("a", Vec::new()),
                    schema.text(" b ", vec![bold]),
                    schema.text("c", Vec::new()),
                ]),
                Vec::new(),
            )
            .unwrap();
        let doc = schema
            .node("doc", None, Fragment::from(vec![para]), Vec::new())
            .unwrap();
        assert_eq!(
            MarkdownFormat::default().serialize(&doc).unwrap(),
            "a **b** c\n"
        );
    }

    #[test]
    fn unicode_spaces_move_outside_emphasis_and_strikethrough() {
        let schema = starter::schema();
        let f = MarkdownFormat::default();
        for (input, expected) in [
            ("pla&#110;**&#160;A**", "plan\u{a0}**A**"),
            ("**&#160;www.example.org**", "\u{a0}**www\\.example.org**"),
            ("[**&#160;**](/u)", "[\u{a0}](/u)"),
            ("~~A[&#12288;](/u)~~&#20057;", "~~A~~[\u{3000}](/u)乙"),
            ("**A[B&#160;](/u)**&#20057;", "**A[B](/u)**\u{a0}乙"),
            ("## *计划&#12288;*", "## *计划*\u{3000}"),
            (
                "&#30002;~~&#12288;旧&#8239;~~&#20057;",
                "甲\u{3000}~~旧~~\u{202f}乙",
            ),
            (
                "**one *&#8195;two&#160;* three**",
                "**one \u{2003}*two*\u{a0} three**",
            ),
            ("***&#160;***", "\u{a0}"),
        ] {
            let doc = f.parse(&schema, input).unwrap();
            let out = f.serialize(&doc).unwrap();
            assert_eq!(out, format!("{expected}\n"));
            let (again, stable) = round_trip(&out);
            assert_eq!(again.text_content(), doc.text_content());
            assert_eq!(stable, out);
        }
    }

    #[test]
    fn unicode_spaces_in_text_links_and_code_stay_literal() {
        for md in [
            "a\u{a0}**one\u{202f}two**\u{3000}b\n",
            "[\u{a0}Plan\u{3000}](/guide)\n",
            "**A [\u{a0}](/guide)**\n",
            "~~A [\u{3000}B\u{202f}](/guide)~~ C\n",
            "**A [\u{a0}](/guide)B**\n",
            "`\u{202f}code\u{a0}`\n",
        ] {
            assert_eq!(round_trip(md).1, md);
        }
    }

    #[test]
    fn whitespace_only_and_empty_nodes_do_not_open_empty_marks() {
        let schema = starter::schema();
        let bold = schema.mark("bold", None).unwrap();
        let italic = schema.mark("italic", None).unwrap();
        let strike = schema.mark("strike", None).unwrap();
        let code = schema.mark("code", None).unwrap();
        let underline = schema.mark("underline", None).unwrap();
        let mut link_attrs = Attrs::new();
        link_attrs.insert("href".into(), Value::from("https://example.com"));
        let link = schema.mark("link", Some(link_attrs)).unwrap();

        let serialize_para = |schema: &Schema, children: Vec<Node>| {
            let para = schema
                .node("paragraph", None, Fragment::from(children), Vec::new())
                .unwrap();
            let doc = schema
                .node("doc", None, Fragment::from(vec![para]), Vec::new())
                .unwrap();
            MarkdownFormat::default().serialize(&doc).unwrap()
        };

        // 1. Standalone whitespace-only marked text nodes emit only whitespace.
        assert_eq!(
            serialize_para(&schema, vec![schema.text("   ", vec![bold.clone()])]),
            "   \n"
        );
        assert_eq!(
            serialize_para(&schema, vec![schema.text("\t", vec![italic.clone()])]),
            "\t\n"
        );
        assert_eq!(
            serialize_para(&schema, vec![schema.text("  ", vec![strike])]),
            "  \n"
        );
        assert_eq!(
            serialize_para(&schema, vec![schema.text("   ", vec![link.clone()])]),
            "   \n"
        );
        assert_eq!(
            serialize_para(
                &schema,
                vec![schema.text("  ", vec![bold.clone(), italic.clone()])]
            ),
            "  \n"
        );
        assert_eq!(
            serialize_para(
                &schema,
                vec![
                    schema.text("foo", vec![italic.clone()]),
                    schema.text(" ", vec![bold.clone()]),
                ]
            ),
            "*foo*&#32;\n"
        );

        // 2. Whitespace-only marked text before another marked node opens cleanly on text.
        assert_eq!(
            serialize_para(
                &schema,
                vec![
                    schema.text("   ", vec![bold.clone()]),
                    schema.text("hi", vec![bold.clone()]),
                ]
            ),
            "&#32;  **hi**\n"
        );
        assert_eq!(
            serialize_para(
                &schema,
                vec![
                    schema.text("  ", vec![bold.clone()]),
                    schema.text(" hi", vec![bold.clone(), italic.clone()]),
                ]
            ),
            "&#32;  ***hi***\n"
        );
        assert_eq!(
            serialize_para(
                &schema,
                vec![
                    schema.text("   ", vec![bold.clone(), underline.clone()]),
                    schema.text(" hi", vec![bold.clone()]),
                ]
            ),
            "&#32;   **hi**\n"
        );
        assert_eq!(
            serialize_para(
                &schema,
                vec![
                    schema.text("   ", vec![bold.clone()]),
                    schema.text("hi", vec![italic.clone()]),
                ]
            ),
            "&#32;  *hi*\n"
        );

        // 3. An already-open mark keeps spanning a whitespace-only node (and moves
        // trailing whitespace outside when it closes).
        assert_eq!(
            serialize_para(
                &schema,
                vec![
                    schema.text("foo", vec![bold.clone()]),
                    schema.text(" ", vec![bold.clone(), underline.clone()]),
                    schema.text("bar", vec![bold.clone()]),
                ]
            ),
            "**foo bar**\n"
        );
        assert_eq!(
            serialize_para(
                &schema,
                vec![
                    schema.text("foo", vec![bold.clone()]),
                    schema.text(" ", vec![bold.clone(), underline.clone()]),
                    schema.text("bar", Vec::new()),
                ]
            ),
            "**foo** bar\n"
        );

        // 4. Nested marks opening on a whitespace-only node inside an already-open mark
        // are skipped while keeping the outer mark intact.
        assert_eq!(
            serialize_para(
                &schema,
                vec![
                    schema.text("foo", vec![bold.clone()]),
                    schema.text(" ", vec![bold.clone(), italic.clone()]),
                    schema.text("bar", vec![bold.clone()]),
                ]
            ),
            "**foo bar**\n"
        );
        assert_eq!(
            serialize_para(
                &schema,
                vec![
                    schema.text("foo", vec![bold.clone()]),
                    schema.text(" ", vec![bold.clone(), italic.clone(), underline]),
                    schema.text(" bar", vec![bold.clone(), italic.clone()]),
                ]
            ),
            "**foo  *bar***\n"
        );
        assert_eq!(
            serialize_para(
                &schema,
                vec![
                    schema.text("foo", vec![bold.clone()]),
                    schema.text(" ", vec![bold.clone(), italic.clone()]),
                    schema.text("bar", vec![italic]),
                ]
            ),
            "**foo** *bar*\n"
        );
        assert_eq!(
            serialize_para(
                &schema,
                vec![
                    schema.text("foo", vec![bold.clone()]),
                    schema.text(" ", vec![bold.clone(), link.clone()]),
                    schema.text("bar", vec![bold.clone()]),
                ]
            ),
            "**foo bar**\n"
        );

        // 5. Non-empty Markdown forms (whitespace code spans, images, hard breaks) still
        // open their enclosing marks.
        assert_eq!(
            serialize_para(&schema, vec![schema.text(" ", vec![bold.clone(), code])]),
            "**` `**\n"
        );
        let mut img_attrs = Attrs::new();
        img_attrs.insert("src".into(), Value::from("https://example.com/a.png"));
        img_attrs.insert("alt".into(), Value::from("alt"));
        let img = schema
            .node("image", Some(img_attrs), Fragment::empty(), vec![link])
            .unwrap();
        assert_eq!(
            serialize_para(&schema, vec![img]),
            "[![alt](https://example.com/a.png)](https://example.com)\n"
        );
        let br = schema
            .node("hardBreak", None, Fragment::empty(), vec![bold])
            .unwrap();
        assert_eq!(serialize_para(&schema, vec![br]), "**\\\n**\n");

        // 6. Unrendered custom inline nodes do not emit empty mark delimiters.
        let mut spec = starter::schema_spec();
        spec.nodes.push((
            "mention".into(),
            crate::rich_editor::model::NodeSpec {
                inline: true,
                group: Some("inline".into()),
                ..Default::default()
            },
        ));
        let custom = Schema::new(spec).unwrap();
        let custom_bold = custom.mark("bold", None).unwrap();
        let mention = custom
            .node("mention", None, Fragment::empty(), vec![custom_bold])
            .unwrap();
        assert_eq!(serialize_para(&custom, vec![mention.clone()]), "");
        assert_eq!(
            serialize_para(
                &custom,
                vec![
                    custom.text("a", Vec::new()),
                    mention,
                    custom.text("b", Vec::new()),
                ]
            ),
            "ab\n"
        );
    }

    #[test]
    fn text_is_escaped() {
        let schema = starter::schema();
        let tricky = "# not *a* _heading_ [x](y) `z` <b> &amp; 1. \\ ~~s~~ ![i]";
        let para = schema
            .node(
                "paragraph",
                None,
                Fragment::from(vec![schema.text(tricky, Vec::new())]),
                Vec::new(),
            )
            .unwrap();
        let doc = schema
            .node("doc", None, Fragment::from(vec![para]), Vec::new())
            .unwrap();
        let f = MarkdownFormat::default();
        let out = f.serialize(&doc).unwrap();
        let again = f.parse(&schema, &out).unwrap();
        assert_eq!(again.text_content(), tricky, "{out}");
        for start in ["- item", "+ item", "> q", "12. x", "=", "3) y"] {
            let p = schema
                .node(
                    "paragraph",
                    None,
                    Fragment::from(vec![schema.text(start, Vec::new())]),
                    Vec::new(),
                )
                .unwrap();
            let doc = schema
                .node("doc", None, Fragment::from(vec![p]), Vec::new())
                .unwrap();
            let back = f.parse(&schema, &f.serialize(&doc).unwrap()).unwrap();
            assert!(doc.eq(&back), "{start:?}");
        }
    }

    #[test]
    fn unlinked_urls_and_email_stay_text() {
        for md in [
            r"https\://example.org",
            r"See (HTTP\://localhost:8080/a) and WWW\.example.org",
            r"**www\.**",
            r"Email **first.last+tag\@example.org** or visit www\.example.org.",
            r"Contact dev\@host.1alpha or xmpp:user\@host/path.example",
            r"See /user\_name\@domain.example",
            r"联系 user\@example.org，或看 https\://example.org/a",
        ] {
            let (_, out) = round_trip(md);
            assert_eq!(out.trim_end(), md);
        }
    }

    #[test]
    fn autolink_escapes_leave_links_code_and_ordinary_punctuation_alone() {
        for md in [
            "[https://example.org](https://example.org)",
            "[www.example.org](http://www.example.org)",
            "[user@example.org](mailto:user@example.org)",
            "`https://example.org www.example.org user@example.org`",
            "![www.example.org](https://images.example.org/p.png)",
            "Ask @alice.smith at 12:30 about v1.2, name@1.0 and name@localhost.",
            r"Use a scheme (http://) or a local name like abc\_@example.org.",
        ] {
            let (_, out) = round_trip(md);
            assert_eq!(out.trim_end(), md);
        }
    }

    /// A `!` ending the text before a link would make it an image.
    #[test]
    fn an_exclamation_mark_before_a_link_stays_text() {
        // Plain, inside a mark the link shares, and after a backslash.
        for md in [
            "Wow\\![docs](/d)\n",
            "**Wow\\![docs](/d)**\n",
            "a\\\\\\![docs](/d)\n",
        ] {
            let (_, out) = round_trip(md);
            assert_eq!(out, md);
        }
    }

    #[test]
    fn losses_are_reported() {
        let schema = starter::schema();
        let f = MarkdownFormat::default();
        assert!(!f.is_lossless_for(&schema));
        let underline = schema.mark("underline", None).unwrap();
        let para = schema
            .node(
                "paragraph",
                None,
                Fragment::from(vec![schema.text("u", vec![underline])]),
                Vec::new(),
            )
            .unwrap();
        let doc = schema
            .node("doc", None, Fragment::from(vec![para]), Vec::new())
            .unwrap();
        assert_eq!(f.losses(&doc), vec!["underline".to_string()]);
        assert_eq!(f.serialize(&doc).unwrap(), "u\n");
        let plain = f.parse(&schema, "plain").unwrap();
        assert!(f.losses(&plain).is_empty());
    }

    #[test]
    fn gfm_tables_round_trip() {
        use crate::rich_editor::tables::test_util::schema;
        let schema = schema();
        let f = MarkdownFormat::default();
        let md = "| a | **b** |\n| --- | --- |\n| c \\| d |  |\n";
        let doc = f.parse(&schema, md).unwrap();
        let table = doc.child(0);
        assert_eq!(table.ty().name(), "table");
        assert_eq!(table.child(0).child(0).ty().name(), "tableHeader");
        assert_eq!(table.child(1).child(0).ty().name(), "tableCell");
        assert_eq!(table.child(1).child(0).text_content(), "c | d");
        let out = f.serialize(&doc).unwrap();
        assert_eq!(out, md);
        assert!(f.losses(&doc).is_empty());
        // Rows short of cells are filled.
        let doc = f.parse(&schema, "| a | b |\n| - | - |\n| c |\n").unwrap();
        assert_eq!(doc.child(0).child(1).child_count(), 2);
    }

    #[test]
    fn gfm_column_alignment_is_its_paragraphs_text_align() {
        let schema = crate::rich_editor::tables::test_util::schema();
        let schema = &schema;
        let f = MarkdownFormat::default();
        let md = "| a | b | c |\n| :--- | :---: | --- |\n| 1 | 2 | 3 |\n";
        let doc = f.parse(schema, md).unwrap();
        let align = |row: usize, col: usize| {
            doc.child(0)
                .child(row)
                .child(col)
                .child(0)
                .attrs()
                .get("textAlign")
                .cloned()
        };
        assert_eq!(align(1, 0), Some(Value::from("left")));
        assert_eq!(align(0, 1), Some(Value::from("center")));
        assert_eq!(align(1, 2), Some(Value::Null));
        assert_eq!(f.serialize(&doc).unwrap(), md);
    }

    #[test]
    fn a_table_past_the_slot_cap_keeps_its_rows_short() {
        let table = |cols: usize, rows: usize| {
            let text = format!(
                "|{}\n|{}\n{}",
                "h|".repeat(cols),
                "-|".repeat(cols),
                "|a|\n".repeat(rows)
            );
            MarkdownFormat::default()
                .parse(&crate::rich_editor::tables::test_util::schema(), &text)
                .unwrap()
                .child(0)
                .clone()
        };
        let small = table(3, 2);
        assert_eq!(small.child(2).child_count(), 3);
        let large = table(1100, 1000);
        assert_eq!(
            (large.child_count(), large.child(1).child_count()),
            (1001, 1)
        );
    }

    #[test]
    fn other_tables_are_written_as_html() {
        use crate::rich_editor::tables::test_util::{doc, table, td, tds, tr};
        let schema = crate::rich_editor::tables::test_util::schema();
        let f = MarkdownFormat::default();
        // Merged cells and no header row: GFM cannot hold them.
        let d = doc(vec![table(vec![
            tr(vec![tds("a", 2, 1)]),
            tr(vec![td("c"), td("d")]),
        ])]);
        let out = f.serialize(&d).unwrap();
        assert!(out.starts_with("<table"), "{out}");
        let back = f.parse(&schema, &out).unwrap();
        assert!(back.eq(&d), "{out}");
        // Without tables in the schema, a pipe table keeps its text.
        let plain = f
            .parse(&starter::schema(), "| a | b |\n| - | - |\n| c | d |\n")
            .unwrap();
        assert!(plain.text_content().contains('c'));
    }

    #[test]
    fn empty_input_is_one_paragraph() {
        let schema = starter::schema();
        let doc = MarkdownFormat::default().parse(&schema, "").unwrap();
        assert_eq!(doc.child_count(), 1);
    }
}

#[cfg(test)]
mod part_tests {
    use super::*;
    use crate::rich_editor::extensions::starter;

    fn whole(md: &str) -> Node {
        let schema = starter::schema();
        let root = Mdast(markdown::to_mdast(md, &markdown::ParseOptions::gfm()).unwrap());
        let reader = Reader {
            schema: &schema,
            names: &MarkdownNames::default(),
            definitions: link_definitions(std::slice::from_ref(&root)),
            depth: Cell::new(0),
        };
        let blocks = reader.blocks(root.children().unwrap()).unwrap();
        schema
            .node("doc", None, Fragment::from(blocks), Vec::new())
            .unwrap()
    }

    fn sections(n: usize) -> String {
        let mut s = String::from("# Long\n\n");
        for i in 0..n {
            s += &format!(
                "## Section {i}\n\nalpha **bold** and `code` text.\n\n- a\n- b\n\n- loose\n\n\
                 ```rust\nlet x = {i};\n\nlet y = 2;\n```\n\n> quote {i}\n\nlazy\n\n\
                 <!-- note\n\nstill a comment -->\n\n1. one\n\n2. two\n\n    indented\n\n\
                 | a | b |\n| - | - |\n| 1 | 2 |\n\n~~~\n```\n\nx\n~~~\n\n"
            );
        }
        s
    }

    /// A long text read in parts reads as it does whole.
    #[test]
    fn parts_read_as_the_whole() {
        let md = sections(400);
        let ends = part_ends(&md, PART);
        assert!(ends.len() > 4, "{} parts", ends.len());
        let schema = starter::schema();
        let doc = MarkdownFormat::default().parse(&schema, &md).unwrap();
        assert!(doc.eq(&whole(&md)));
        // Every split, even a small one, keeps the blocks.
        for size in [1, 64, 300] {
            let ends = part_ends(&md, size);
            let mut start = 0;
            let mut blocks = Vec::new();
            for end in ends {
                let part = whole(&md[start..end]);
                blocks.extend(part.content().iter().cloned());
                start = end;
            }
            let parted = schema
                .node("doc", None, Fragment::from(blocks), Vec::new())
                .unwrap();
            assert!(parted.eq(&whole(&md)), "size {size}");
        }
    }

    /// Definitions apply to the whole text: a text defining any is read
    /// whole.
    #[test]
    fn definitions_read_the_whole_text() {
        let mut md = String::from("See [docs][d] and a note[^n].\n\n");
        md += &"filler paragraph text here.\n\n".repeat(2000);
        md += "[d]: https://nsh.dev\n\n[^n]: The note.\n";
        let schema = starter::schema();
        let doc = MarkdownFormat::default().parse(&schema, &md).unwrap();
        assert!(doc.eq(&whole(&md)));
        let markdown = MarkdownFormat::default().serialize(&doc).unwrap();
        assert!(markdown.starts_with("See [docs](https://nsh.dev)"));
    }

    /// Reading grows about linearly with the text (#3949).
    #[test]
    #[ignore = "timing: cargo test --release -- --ignored --nocapture"]
    fn reading_time() {
        let schema = starter::schema();
        let f = MarkdownFormat::default();
        for n in [1000usize, 4000] {
            let md = sections(n);
            let t = std::time::Instant::now();
            let doc = f.parse(&schema, &md).unwrap();
            let parted = t.elapsed();
            let t = std::time::Instant::now();
            let _ = whole(&md);
            eprintln!(
                "{} bytes, {} blocks: parts {parted:?}, whole {:?}",
                md.len(),
                doc.child_count(),
                t.elapsed()
            );
        }
    }
}
