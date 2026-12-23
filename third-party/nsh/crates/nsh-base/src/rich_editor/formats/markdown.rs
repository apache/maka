//! Markdown (CommonMark with GFM's strikethrough, tables and task lists), read with
//! the `markdown` crate's syntax tree and written as prosemirror-markdown
//! writes: escaped text, marks opened and closed around runs, whitespace
//! moved outside delimiters, fences longer than the code's backtick runs.
//! A URL in a link label keeps the enclosing link's destination and title.
//! A reference link or image uses the first matching definition in the
//! document and is written with an inline destination and title.
//! Both escape literal character references so they survive a second read.
//! The writer encodes CR and LF in destinations and titles as character
//! references and encloses destinations with spaces or other ASCII
//! controls in angle brackets.
//! The writer escapes plain URLs and email addresses so they stay unlinked.
//!
//! Tables (the schema's types with table roles, `tables::table_role`)
//! read from GFM pipe tables, the first row as header cells, and from
//! HTML `<table>` blocks. A table GFM can express (a header row of header
//! cells, no merged cells, each cell one paragraph without line breaks)
//! is written as a pipe table; any other is written as its HTML, which
//! reads back as it was.

use std::{
    cell::Cell,
    collections::{BTreeSet, HashMap},
};

use markdown::mdast;
use serde_json::Value;

use super::{DocFormat, DomParser, DomSerializer, FormatError, ParseOptions};
use crate::{
    mdast_tree::{Mdast, plain_text},
    rich_editor::{
        model::{Attrs, Fragment, Mark, Node, Schema},
        tables::{TableRole, colspan, rowspan, table_node_types, table_role},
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
        // empty paragraphs and leading whitespace, which Markdown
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
        markdown::to_mdast(text, &markdown::ParseOptions::gfm())
            .map(Mdast)
            .map_err(|e| FormatError::Markdown(e.to_string()))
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

/// The text that ends an HTML block a blank line does not end, starting
/// `line` (lower case), CommonMark's kinds 1 to 5.
fn html_end(line: &str) -> Option<&'static str> {
    for tag in ["script", "pre", "style", "textarea"] {
        if let Some(after) = line[1..].strip_prefix(tag)
            && after
                .chars()
                .next()
                .is_none_or(|c| c == '>' || c.is_whitespace())
        {
            return Some(match tag {
                "script" => "</script>",
                "pre" => "</pre>",
                "style" => "</style>",
                _ => "</textarea>",
            });
        }
    }
    if line.starts_with("<!--") {
        Some("-->")
    } else if line.starts_with("<?") {
        Some("?>")
    } else if line.starts_with("<![cdata[") {
        Some("]]>")
    } else if line[1..].starts_with('!') && line[2..].starts_with(|c: char| c.is_ascii_alphabetic())
    {
        Some(">")
    } else {
        None
    }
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
                out.push(self.paragraph(inline)?);
            }
            mdast::Node::Heading(h) => {
                let inline = self.inlines(&h.children, &[]);
                if self.has_node(&n.heading) {
                    let mut attrs = Attrs::new();
                    attrs.insert(n.heading_level.clone(), Value::from(h.depth));
                    out.push(self.node(&n.heading, attrs, inline)?);
                } else {
                    out.push(self.paragraph(inline)?);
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
                        out.push(self.paragraph(inline)?);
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
        for (i, row) in table.children.iter().enumerate() {
            let ty = if i == 0 {
                &types.header_cell
            } else {
                &types.cell
            };
            let cells_in = row.children().map(Vec::as_slice).unwrap_or(&[]);
            let mut cells = Vec::new();
            for j in 0..width {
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
                let paragraph = self.node(&self.names.paragraph, attrs, inline)?;
                cells.push(
                    ty.create(None, Fragment::from(vec![paragraph]), Vec::new())
                        .map_err(make)?,
                );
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
        match self.schema.node(
            &self.names.image,
            Some(attrs),
            Fragment::empty(),
            marks.to_vec(),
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
            return self.inline(fragment);
        }
        let mut parts = Vec::new();
        for i in 0..fragment.child_count() {
            parts.push(self.block(fragment.child(i)));
        }
        parts.join("\n\n")
    }

    fn block(&self, node: &Node) -> String {
        let n = self.names;
        let name = node.ty().name();
        if name == n.heading {
            let level = node
                .attrs()
                .get(&n.heading_level)
                .and_then(Value::as_u64)
                .unwrap_or(1)
                .clamp(1, 6);
            // A final run of hashes after a space or tab closes an ATX
            // heading. Escaping the first hash keeps the whole run as text.
            let mut title = self.inline(node.content());
            let end = title.trim_end_matches([' ', '\t']);
            let before = end.trim_end_matches('#');
            if before.len() < end.len() && before.ends_with([' ', '\t']) {
                title.insert(before.len(), '\\');
            }
            format!("{} {title}", "#".repeat(level as usize))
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
            format!("{fence}{lang}\n{text}\n{fence}")
        } else if name == n.horizontal_rule {
            "---".into()
        } else if name == n.bullet_list || name == n.ordered_list || name == n.task_list {
            self.list(node, name == n.ordered_list)
        } else if table_role(node.ty()) == Some(TableRole::Table) {
            self.table(node)
        } else if node.is_textblock() {
            self.inline(node.content())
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
                let text = self.inline(paragraph.content());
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

    fn list(&self, node: &Node, ordered: bool) -> String {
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
                format!("{}. ", start + i as u64)
            } else {
                "- ".to_string()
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
            let body = self.blocks(node.child(i));
            let mut item = String::new();
            for (j, line) in body.split('\n').enumerate() {
                if j == 0 {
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
    fn inline(&self, block: &Fragment) -> String {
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
            // Marks already open stay open: they go first, so `*a **b***`
            // does not close and reopen the emphasis around `b`.
            let keep = open
                .iter()
                .take_while(|m| marks.iter().any(|x| x.eq(m)))
                .count();
            marks.retain(|m| !open[..keep].iter().any(|o| o.eq(m)));
            marks.splice(0..0, open[..keep].iter().cloned());
            // Close the open marks this child does not continue, from the
            // innermost, with trailing whitespace moved after them.
            if keep < open.len() {
                let trimmed = out.trim_end_matches([' ', '\t']).len();
                let ws = out.split_off(trimmed);
                for mark in open.drain(keep..).rev() {
                    out.push_str(&self.close(&mark));
                }
                out.push_str(&ws);
            }
            let content = if let Some(text) = child.text() {
                if code {
                    code_span(text)
                } else {
                    let linked = marks.iter().any(|m| m.ty.name() == n.link);
                    escape(text, line_start, !linked)
                }
            } else if child.ty().name() == n.hard_break {
                "\\\n".to_string()
            } else if child.ty().name() == n.image {
                let attr = |k: &str| {
                    child
                        .attrs()
                        .get(k)
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string()
                };
                format!(
                    "![{}]({})",
                    escape(&attr("alt"), false, false),
                    destination(&attr("src"), &attr("title"))
                )
            } else {
                String::new()
            };
            if keep < marks.len() {
                // Leading whitespace stays outside the delimiters, which
                // must touch the text to open. When nothing follows the
                // whitespace (or the node has no Markdown form), skip
                // opening marks so they do not close empty.
                let trimmed = content.trim_start_matches([' ', '\t']);
                out.push_str(&content[..content.len() - trimmed.len()]);
                if !trimmed.is_empty() {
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
        let trimmed = out.trim_end_matches([' ', '\t']).len();
        let ws = out.split_off(trimmed);
        for mark in open.drain(..).rev() {
            out.push_str(&self.close(&mark));
        }
        out.push_str(&ws);
        out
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

/// A link or image destination and its optional quoted title.
fn destination(url: &str, title: &str) -> String {
    fn push_escaped(out: &mut String, value: &str, delimiters: &[char]) {
        for (i, c) in value.char_indices() {
            // Line endings are forbidden in destinations and can start a
            // new block even inside a quoted title.
            if matches!(c, '\r' | '\n') {
                out.push_str(if c == '\r' { "&#13;" } else { "&#10;" });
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
fn escape(text: &str, mut line_start: bool, escape_autolinks: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if line_start {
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
            '\\' | '*' | '_' | '`' | '[' | ']' | '<' | '~' | '|' => out.push('\\'),
            '&' if chars
                .get(i + 1)
                .is_some_and(|c| c.is_ascii_alphanumeric() || *c == '#') =>
            {
                out.push('\\')
            }
            '!' if chars.get(i + 1) == Some(&'[') => out.push('\\'),
            ':' | '.' | '@' if escape_autolinks && autolink_separator(&out, &chars[i..]) => {
                out.push('\\')
            }
            _ => {}
        }
        out.push(c);
        line_start = c == '\n';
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
        let schema = starter::schema();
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
        let schema = starter::schema();
        let f = MarkdownFormat::default();
        let doc = f.parse(&schema, "# Version &#35;&#32;&#9;\n").unwrap();
        assert_eq!(f.serialize(&doc).unwrap(), "# Version \\# \t\n");
    }

    #[test]
    fn lists_round_trip() {
        let (doc, out) = round_trip("- a\n- b\n  - nested\n\n3. three\n4. four\n");
        assert_eq!(out, "- a\n\n- b\n\n  - nested\n\n3. three\n4. four\n");
        assert_eq!(doc.child(0).ty().name(), "bulletList");
        assert_eq!(doc.child(1).attrs().get("start"), Some(&Value::from(3)));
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
            let (_, out) = round_trip(&md);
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
            "*foo* \n"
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
            "   **hi**\n"
        );
        assert_eq!(
            serialize_para(
                &schema,
                vec![
                    schema.text("  ", vec![bold.clone()]),
                    schema.text(" hi", vec![bold.clone(), italic.clone()]),
                ]
            ),
            "   ***hi***\n"
        );
        assert_eq!(
            serialize_para(
                &schema,
                vec![
                    schema.text("   ", vec![bold.clone(), underline.clone()]),
                    schema.text(" hi", vec![bold.clone()]),
                ]
            ),
            "    **hi**\n"
        );
        assert_eq!(
            serialize_para(
                &schema,
                vec![
                    schema.text("   ", vec![bold.clone()]),
                    schema.text("hi", vec![italic.clone()]),
                ]
            ),
            "   *hi*\n"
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
