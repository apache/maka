/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

//! Draw a Markdown document over the composer’s existing source coordinates.

use std::{collections::HashMap, ops::Range, sync::Arc};

use nsh_base::{
    rich_editor::{
        model::Node,
        state::{
            ClickEvent, Decoration, DecorationSet, EditorState, EditorStateConfig, PluginSpec,
            PluginState, Transaction,
        },
    },
    text_view::{MarkdownOptions, Parser, mdast},
};
use nsh_core::{Color, prelude::Prop};
use serde_json::Value;

use super::model::Projection;

pub(super) struct Formatting {
    read_only: Prop<bool>,
    link_color: Prop<Color>,
    file_focused: Option<nsh_core::prelude::ReadSignal<bool>>,
}

impl Formatting {
    pub fn new(read_only: Prop<bool>, link_color: Prop<Color>) -> Self {
        Self {
            read_only,
            link_color,
            file_focused: None,
        }
    }

    pub fn file(link_color: Prop<Color>, focused: nsh_core::prelude::ReadSignal<bool>) -> Self {
        Self {
            read_only: false.into(),
            link_color,
            file_focused: Some(focused),
        }
    }

    fn presentation(&self, state: &EditorState) -> Option<Arc<Presentation>> {
        state.plugin_state(&self.key())?.downcast().ok()
    }
}

impl PluginSpec for Formatting {
    fn init_state(&self, _: &EditorStateConfig, state: &EditorState) -> Option<PluginState> {
        Some(Arc::new(Presentation::new(state.doc())))
    }

    fn apply_state(
        &self,
        tr: &Transaction,
        value: &PluginState,
        _: &EditorState,
        new: &EditorState,
    ) -> PluginState {
        if tr.doc_changed() {
            Arc::new(Presentation::new(new.doc()))
        } else {
            value.clone()
        }
    }

    fn decorations(&self, state: &EditorState) -> Option<DecorationSet> {
        let presentation = self.presentation(state)?;
        let cursor = (!self.read_only.get_untracked()
            && self.file_focused.is_none_or(|focus| focus.get_untracked()))
        .then(|| state.selection().head());
        let mut decorations = presentation.decorations(cursor, self.link_color.get_untracked());
        if self.file_focused.is_some() {
            let doc = state.doc();
            for (span, code) in &presentation.diagrams {
                if cursor.is_none_or(|pos| !touches(span, pos)) {
                    push_block_preview(
                        doc,
                        span,
                        "diagram",
                        Value::from(code.clone()),
                        &mut decorations,
                    );
                }
            }
            for (span, table) in &presentation.tables {
                if cursor.is_none_or(|pos| !touches(span, pos)) {
                    push_block_preview(
                        doc,
                        span,
                        "table",
                        Value::from(table.clone()),
                        &mut decorations,
                    );
                }
            }
            for span in &presentation.rules {
                if cursor.is_none_or(|pos| !touches(span, pos)) {
                    push_block_preview(doc, span, "rule", Value::Bool(true), &mut decorations);
                }
            }
        }
        (!decorations.is_empty()).then(|| DecorationSet::create(state.doc(), decorations))
    }

    fn handle_click(
        &self,
        state: &EditorState,
        pos: usize,
        event: &ClickEvent,
        _: &mut dyn FnMut(Transaction),
    ) -> bool {
        if event.button != 0 || (!event.mod_key && !event.read_only) {
            return false;
        }
        let Some(presentation) = self.presentation(state) else {
            return false;
        };
        let Some(link) = presentation.links.iter().find_map(|link| {
            link.text
                .contains(&pos)
                .then_some(link.url.as_ref())
                .flatten()
        }) else {
            return false;
        };
        drop(nsh_core::element::open_url(link.clone()));
        true
    }
}

#[derive(Default)]
struct Presentation {
    styles: Vec<Decoration>,
    syntax: Vec<(Range<usize>, Decoration)>,
    links: Vec<Link>,
    diagrams: Vec<(Range<usize>, String)>,
    tables: Vec<(Range<usize>, String)>,
    rules: Vec<Range<usize>>,
}

struct Link {
    text: Range<usize>,
    url: Option<String>,
}

impl Presentation {
    fn new(doc: &Node) -> Self {
        let source = Projection::new(doc);
        let tree = Parser::new()
            .options(MarkdownOptions {
                math: false,
                ..MarkdownOptions::default()
            })
            .markdown_syntax(&source.source);
        let mut utf16 = 0;
        let offsets = source
            .source
            .char_indices()
            .map(|(byte, character)| {
                let entry = (byte, utf16);
                utf16 += character.len_utf16() as u32;
                entry
            })
            .collect::<Vec<_>>();
        let mut reader = Reader {
            source: &source,
            offsets,
            end: utf16,
            destinations: HashMap::new(),
            in_container: 0,
            active_table: None,
            result: Self::default(),
        };
        reader.collect_destinations(&tree);
        reader.visit(&tree);
        reader.result
    }

    fn decorations(&self, cursor: Option<usize>, link_color: Color) -> Vec<Decoration> {
        let mut result = self.styles.clone();
        let link_class = format!("underline text-[#{:08x}]", link_color.0);
        result.extend(self.links.iter().map(|link| {
            Decoration::inline(
                link.text.start,
                link.text.end,
                [("class".into(), Value::from(link_class.as_str()))].into(),
            )
        }));
        result.extend(
            self.syntax
                .iter()
                .filter(|(owner, _)| cursor.is_none_or(|pos| !touches(owner, pos)))
                .map(|(_, decoration)| decoration.clone()),
        );
        result
    }
}

struct Reader<'a, 'doc, 'tree> {
    source: &'a Projection<'doc>,
    offsets: Vec<(usize, u32)>,
    end: u32,
    destinations: HashMap<&'tree str, &'tree str>,
    in_container: usize,
    active_table: Option<Range<usize>>,
    result: Presentation,
}

impl<'tree> Reader<'_, '_, 'tree> {
    fn collect_destinations(&mut self, node: &'tree mdast::Node) {
        if let mdast::Node::Definition(definition) = node {
            self.destinations
                .entry(&definition.identifier)
                .or_insert(&definition.url);
        }
        if let Some(children) = node.children() {
            for child in children {
                self.collect_destinations(child);
            }
        }
    }

    fn span(&self, range: Range<usize>) -> Option<Range<usize>> {
        let pos = |byte: usize, end: bool| {
            let coordinate = if byte == self.source.source.len() {
                self.end
            } else {
                self.offsets[self
                    .offsets
                    .binary_search_by_key(&byte, |&(at, _)| at)
                    .ok()?]
                .1
            };
            self.source.doc_at(coordinate, end)
        };
        let start = pos(range.start, false)?;
        let end = pos(range.end, true)?;
        (start < end).then_some(start..end)
    }

    fn style(&mut self, range: Range<usize>, class: &str) {
        if let Some(span) = self.span(range) {
            self.result.styles.push(Decoration::inline(
                span.start,
                span.end,
                [("class".to_owned(), Value::from(class))].into(),
            ));
        }
    }

    fn conceal(&mut self, owner: Range<usize>, syntax: Range<usize>) {
        if syntax.is_empty() {
            return;
        }
        let owner = self.active_table.clone().unwrap_or(owner);
        if let (Some(owner), Some(syntax)) = (self.span(owner), self.span(syntax)) {
            self.result
                .syntax
                .push((owner, Decoration::conceal(syntax.start, syntax.end)));
        }
    }

    fn list_marker(&mut self, start: usize) {
        let source = self.source.source.as_bytes();
        if matches!(source[start], b'-' | b'+' | b'*')
            && matches!(source.get(start + 1), Some(b' ' | b'\t'))
            && let Some(marker) = self.span(start..start + 1)
        {
            let bullet = Decoration::replace_char(marker.start, '•');
            self.result.syntax.push((marker, bullet));
        }
    }

    fn task_list_marker(&mut self, start: usize, end: usize, checked: bool) -> bool {
        let bytes = self.source.source.as_bytes();
        let slice = &bytes[start..end];
        let (unordered, after_marker) = match slice.first() {
            Some(b'-' | b'+' | b'*') => (true, 1),
            Some(b'0'..=b'9') => {
                let digits = slice.iter().take_while(|b| b.is_ascii_digit()).count();
                if matches!(slice.get(digits), Some(b'.' | b')')) {
                    (false, digits + 1)
                } else {
                    return false;
                }
            }
            _ => return false,
        };
        let spaces = slice[after_marker..]
            .iter()
            .take_while(|b| matches!(b, b' ' | b'\t'))
            .count();
        if spaces == 0 {
            return false;
        }
        let open = start + after_marker + spaces;
        if open + 3 > end
            || bytes[open] != b'['
            || !matches!(bytes[open + 1], b' ' | b'x' | b'X')
            || bytes[open + 2] != b']'
        {
            return false;
        }
        if let Some(&after) = bytes.get(open + 3)
            && !matches!(after, b' ' | b'\t' | b'\r' | b'\n')
        {
            return false;
        }
        let owner_range = if unordered {
            start..open + 3
        } else {
            open..open + 3
        };
        let Some(owner) = self.span(owner_range) else {
            return false;
        };
        let Some(state_span) = self.span(open + 1..open + 2) else {
            return false;
        };
        let glyph = if checked { '☑' } else { '☐' };
        let prefix_range = if unordered {
            start..open + 1
        } else {
            open..open + 1
        };
        if let Some(prefix) = self.span(prefix_range) {
            self.result
                .syntax
                .push((owner.clone(), Decoration::conceal(prefix.start, prefix.end)));
        }
        self.result.syntax.push((
            owner.clone(),
            Decoration::replace_char(state_span.start, glyph),
        ));
        if let Some(close) = self.span(open + 2..open + 3) {
            self.result
                .syntax
                .push((owner, Decoration::conceal(close.start, close.end)));
        }
        if !checked {
            self.style(open + 1..open + 2, "text-muted-foreground");
        }
        true
    }

    fn table_markdown(&self, node: &mdast::Node, range: Range<usize>) -> String {
        let raw = &self.source.source[range];
        let mut refs = Vec::new();
        collect_link_references(node, &mut refs);
        if refs.is_empty() {
            return raw.to_owned();
        }
        let mut markdown = raw.to_owned();
        let mut seen = std::collections::HashSet::new();
        let mut appended = false;
        for id in refs {
            if seen.insert(id)
                && let Some(&url) = self.destinations.get(id)
                && !url.contains(['<', '>', '\r', '\n'])
            {
                if !appended {
                    markdown.push_str("\n\n");
                    appended = true;
                }
                markdown.push('[');
                markdown.push_str(id);
                markdown.push_str("]: <");
                markdown.push_str(url);
                markdown.push_str(">\n");
            }
        }
        markdown
    }

    fn format(&mut self, owner: Range<usize>, inner: Range<usize>, class: &str) {
        self.style(inner.clone(), class);
        self.conceal(owner.clone(), owner.start..inner.start);
        self.conceal(owner.clone(), inner.end..owner.end);
    }

    fn link(&mut self, owner: Range<usize>, text: Range<usize>, destination: &str) {
        if (destination.starts_with("maka://session/")
            || (destination.starts_with("maka://root/") && destination.contains("/session/")))
            && self.source.source[text.clone()].starts_with(['@', '#'])
        {
            return;
        }
        let url = safe_external_url(destination);
        if let Some(span) = self.span(text.clone()) {
            self.conceal(owner.clone(), owner.start..text.start);
            self.conceal(owner.clone(), text.end..owner.end);
            self.result.links.push(Link { text: span, url });
        }
    }

    fn code_block(&mut self, range: Range<usize>, value: &str) -> bool {
        let source = &self.source.source[range.clone()];
        self.style(range.clone(), "font-mono");
        let first_line = source.split(['\r', '\n']).next().unwrap_or("");
        let Some(open) = strip_fence_indent(first_line) else {
            return false;
        };
        let mut prefix = open.chars();
        let Some(marker @ ('`' | '~')) = prefix.next() else {
            return false;
        };
        let fence_len = 1 + prefix.take_while(|&ch| ch == marker).count();
        if fence_len < 3 {
            return false;
        }
        let Some(last_break) = source.rfind(['\r', '\n']) else {
            return false;
        };
        let Some(close) = strip_fence_indent(&source[last_break + 1..]) else {
            return false;
        };
        let fence = close.trim_end_matches([' ', '\t', '\r']);
        if fence.len() < fence_len || !fence.chars().all(|ch| ch == marker) {
            return false;
        }
        if value.trim().is_empty() {
            return false;
        }
        self.conceal(range.clone(), range.start..range.start + first_line.len());
        self.conceal(range.clone(), range.start + last_break + 1..range.end);
        true
    }

    fn quote(&mut self, range: Range<usize>) {
        self.style(range.clone(), "text-muted-foreground italic");
        let source = &self.source.source[range.clone()];
        let mut offset = range.start;
        for line in source.split_inclusive('\n') {
            let trimmed = line.trim_start_matches([' ', '\t']);
            if let Some(tail) = trimmed.strip_prefix('>')
                && !tail.trim_start_matches([' ', '\t', '>']).trim().is_empty()
            {
                let marker_end =
                    offset + (line.len() - tail.len()) + usize::from(tail.starts_with(' '));
                self.conceal(range.clone(), offset..marker_end);
            }
            offset += line.len();
        }
    }

    fn visit(&mut self, node: &mdast::Node) {
        use mdast::Node::*;
        let children = node.children();
        if let Some(range) = bounds(node) {
            let content = children.and_then(|children| {
                Some(bounds(children.first()?)?.start..bounds(children.last()?)?.end)
            });
            match node {
                Strong(_) => {
                    if let Some(content) = content {
                        self.format(range, content, "font-semibold");
                    }
                }
                Emphasis(_) => {
                    if let Some(content) = content {
                        self.format(range, content, "italic");
                    }
                }
                Delete(_) => {
                    if let Some(content) = content {
                        self.format(range, content, "line-through");
                    }
                }
                Heading(heading) => {
                    if let Some(content) = content {
                        let class = match heading.depth {
                            1 => "font-semibold text-lg",
                            2 => "font-semibold text-base",
                            _ => "font-semibold",
                        };
                        self.format(range, content, class);
                    }
                }
                Link(link) => {
                    if let Some(content) = content {
                        self.link(range, content, &link.url);
                    }
                }
                LinkReference(link) => {
                    if let Some(content) = content
                        && let Some(&url) = self.destinations.get(link.identifier.as_str())
                    {
                        self.link(range, content, url);
                    }
                }
                InlineCode(_) => {
                    let delimiter = self.source.source[range.clone()]
                        .bytes()
                        .take_while(|byte| *byte == b'`')
                        .count();
                    let inner = range.start + delimiter..range.end - delimiter;
                    self.format(range, inner, "font-mono");
                }
                Blockquote(_) => self.quote(range),
                Code(code) => {
                    if self.code_block(range.clone(), &code.value)
                        && code
                            .lang
                            .as_deref()
                            .is_some_and(|lang| lang.eq_ignore_ascii_case("mermaid"))
                        && let Some(span) = self.span(range)
                    {
                        self.result.diagrams.push((span, code.value.clone()));
                    }
                }
                ThematicBreak(_) => {
                    self.style(range.clone(), "text-muted-foreground");
                    if self.in_container == 0
                        && let Some(span) = self.span(range)
                    {
                        self.result.rules.push(span);
                    }
                }
                ListItem(item) => {
                    if let Some(checked) = item.checked {
                        if !self.task_list_marker(range.start, range.end, checked) {
                            self.list_marker(range.start);
                        }
                    } else {
                        self.list_marker(range.start);
                    }
                }
                _ => {}
            }
        }
        let is_container = matches!(node, Blockquote(_) | ListItem(_) | FootnoteDefinition(_));
        let entered_table = if let Table(_) = node
            && self.in_container == 0
            && let Some(range) = bounds(node)
            && let Some(span) = self.span(range.clone())
        {
            let markdown = self.table_markdown(node, range.clone());
            self.result.tables.push((span, markdown));
            self.style(range.clone(), "font-mono");
            Some(self.active_table.replace(range))
        } else {
            None
        };
        if is_container {
            self.in_container += 1;
        }
        if let Some(children) = children {
            for child in children {
                self.visit(child);
            }
        }
        if is_container {
            self.in_container -= 1;
        }
        if let Some(previous) = entered_table {
            self.active_table = previous;
        }
    }
}

pub(super) fn safe_external_url(destination: &str) -> Option<String> {
    url::Url::parse(destination)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https") && url.has_host())
        .map(Into::into)
}

fn push_block_preview(
    doc: &Node,
    span: &Range<usize>,
    key: &str,
    value: Value,
    decorations: &mut Vec<Decoration>,
) {
    let (Ok(first), Ok(last)) = (doc.resolve(span.start), doc.resolve(span.end)) else {
        return;
    };
    let mut at = first.before(1);
    for index in first.index(0)..=last.index(0) {
        let end = at + doc.child(index).node_size();
        let deco = if index == first.index(0) {
            Decoration::node(at, end, Default::default())
                .with_spec([(key.to_owned(), value.clone())].into())
        } else {
            Decoration::node(at, end, [("class".into(), Value::from("hidden"))].into())
        };
        decorations.push(deco);
        at = end;
    }
}

fn collect_link_references<'a>(node: &'a mdast::Node, out: &mut Vec<&'a str>) {
    if let mdast::Node::LinkReference(reference) = node {
        out.push(reference.identifier.as_str());
    }
    if let Some(children) = node.children() {
        for child in children {
            collect_link_references(child, out);
        }
    }
}

fn strip_fence_indent(line: &str) -> Option<&str> {
    let spaces = line.bytes().take_while(|&b| b == b' ').count();
    (spaces <= 3).then(|| &line[spaces..])
}

fn touches(owner: &Range<usize>, pos: usize) -> bool {
    owner.start <= pos && pos <= owner.end
}

fn bounds(node: &mdast::Node) -> Option<Range<usize>> {
    let position = node.position()?;
    Some(position.start.offset..position.end.offset)
}

#[cfg(test)]
mod tests {
    use nsh_base::rich_editor::{
        extensions::history::{history, redo, undo},
        state::{DecorationKind, EditorState, EditorStateConfig, TextSelection},
    };
    use nsh_core::prelude::signal;

    use super::*;
    use crate::composer_input::model;

    fn with_runtime<T>(f: impl FnOnce() -> T) -> T {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        f()
    }

    fn file_state(source: &str, focused: bool) -> EditorState {
        with_runtime(|| {
            let focus = signal(focused);
            let schema = model::schema();
            let doc = model::file_document(&schema, source);
            EditorState::create(EditorStateConfig::new(schema).doc(doc).plugins(vec![
                Arc::new(Formatting::file(
                    Color(0x2563ebff).into(),
                    focus.read_only(),
                )),
                history(Default::default()),
            ]))
            .expect("file editor state")
        })
    }

    fn file_decorations(source: &str, focused: bool, caret: Option<usize>) -> Vec<Decoration> {
        with_runtime(|| {
            let focus = signal(focused);
            let plugin = Arc::new(Formatting::file(
                Color(0x2563ebff).into(),
                focus.read_only(),
            ));
            let schema = model::schema();
            let doc = model::file_document(&schema, source);
            let mut state = EditorState::create(
                EditorStateConfig::new(schema)
                    .doc(doc)
                    .plugins(vec![plugin.clone()]),
            )
            .expect("file editor state");
            if let Some(pos) = caret {
                let mut tr = state.tr();
                tr.set_selection(TextSelection::create(state.doc(), pos, None));
                state = state.apply(tr).expect("selection update");
            }
            let Some(set) = plugin.decorations(&state) else {
                return Vec::new();
            };
            set.find(None, None).into_iter().cloned().collect()
        })
    }

    fn paragraph_start(state: &EditorState, index: usize) -> usize {
        let mut pos = 0;
        for i in 0..index {
            pos += state.doc().child(i).node_size();
        }
        pos
    }

    fn table_specs(decos: &[Decoration]) -> Vec<(usize, String)> {
        decos
            .iter()
            .filter_map(|d| {
                d.spec
                    .get("table")
                    .and_then(Value::as_str)
                    .map(|s| (d.from, s.to_owned()))
            })
            .collect()
    }

    fn hidden_nodes(decos: &[Decoration]) -> Vec<usize> {
        decos
            .iter()
            .filter_map(|d| match &d.kind {
                DecorationKind::Node { attrs }
                    if attrs.get("class").and_then(Value::as_str) == Some("hidden") =>
                {
                    Some(d.from)
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn gfm_table_renders_preview_outside_and_reveals_source_inside() {
        let source = concat!(
            "# Report\n",
            "\n",
            "| Name | Score | Notes |\n",
            "| :--- | :---: | ---: |\n",
            "| **Alice** | `98` | ~~old~~ [docs](https://example.com) |\n",
            "\n",
            "After table"
        );
        let state = file_state(source, false);
        let p_table_0 = paragraph_start(&state, 2);
        let p_table_1 = paragraph_start(&state, 3);
        let p_table_2 = paragraph_start(&state, 4);
        let p_after = paragraph_start(&state, 6);

        // Unfocused: table renders as preview, body rows hidden.
        let unfocused = file_decorations(source, false, None);
        let tables = table_specs(&unfocused);
        assert_eq!(tables.len(), 1);
        assert_eq!(tables[0].0, p_table_0);
        assert!(tables[0].1.starts_with("| Name | Score | Notes |"));
        assert!(tables[0].1.ends_with("[docs](https://example.com) |"));
        assert_eq!(hidden_nodes(&unfocused), vec![p_table_1, p_table_2]);

        // Focused on heading (outside table): table stays rendered.
        let on_heading = file_decorations(source, true, Some(2));
        assert_eq!(table_specs(&on_heading).len(), 1);
        assert_eq!(hidden_nodes(&on_heading), vec![p_table_1, p_table_2]);

        // Focused inside table header / delimiter / body: switches to raw source.
        for pos in [p_table_0 + 1, p_table_1 + 3, p_table_2 + 5] {
            let inside = file_decorations(source, true, Some(pos));
            assert!(
                table_specs(&inside).is_empty(),
                "pos {pos} should reveal table"
            );
            assert!(
                hidden_nodes(&inside).is_empty(),
                "pos {pos} should unhide rows"
            );
            assert!(inside.iter().any(|d| {
                d.from == p_table_0 + 1
                    && matches!(
                        &d.kind,
                        DecorationKind::Inline { attrs, .. }
                            if attrs.get("class").and_then(Value::as_str) == Some("font-mono")
                    )
            }));
            let table_end = p_table_2 + state.doc().child(4).node_size() - 1;
            let concealed_in_table = inside.iter().any(|d| {
                matches!(d.kind, DecorationKind::Replacement(None))
                    && d.from > p_table_0
                    && d.to <= table_end
            });
            assert!(
                !concealed_in_table,
                "delimiters inside active table should stay visible while editing"
            );
        }

        // Focused on trailing paragraph: table renders again.
        let after = file_decorations(source, true, Some(p_after + 1));
        assert_eq!(table_specs(&after).len(), 1);
        assert_eq!(hidden_nodes(&after), vec![p_table_1, p_table_2]);
    }

    #[test]
    fn two_tables_toggle_independently() {
        let source = concat!(
            "| A | B |\n",
            "| --- | --- |\n",
            "| 1 | 2 |\n",
            "\n",
            "| C | D |\n",
            "| :--- | ---: |\n",
            "| 3 | 4 |"
        );
        let state = file_state(source, true);
        let t1_start = paragraph_start(&state, 0);
        let t2_start = paragraph_start(&state, 4);

        let all = file_decorations(source, false, None);
        assert_eq!(table_specs(&all).len(), 2);

        let edit_t1 = file_decorations(source, true, Some(t1_start + 2));
        let rendered_t1 = table_specs(&edit_t1);
        assert_eq!(rendered_t1.len(), 1);
        assert_eq!(rendered_t1[0].0, t2_start);

        let edit_t2 = file_decorations(source, true, Some(t2_start + 2));
        let rendered_t2 = table_specs(&edit_t2);
        assert_eq!(rendered_t2.len(), 1);
        assert_eq!(rendered_t2[0].0, t1_start);
    }

    #[test]
    fn gfm_table_appends_referenced_link_definitions() {
        let source = concat!(
            "| Project | Link |\n",
            "| --- | --- |\n",
            "| Maka | [Apache][asf] |\n",
            "\n",
            "[asf]: https://apache.org\n",
            "[unused]: https://unused.example"
        );
        let decos = file_decorations(source, false, None);
        let tables = table_specs(&decos);
        assert_eq!(tables.len(), 1);
        assert!(tables[0].1.contains("[asf]: <https://apache.org>"));
        assert!(!tables[0].1.contains("[unused]"));
    }

    #[test]
    fn gfm_table_edge_cases_and_non_tables() {
        let valid = concat!(
            "| Expr | Output |\n",
            "| :--- | ---: |\n",
            "| a \\| b | `c | d` |\n",
            "| | |\n",
            "| short |\n",
            "| extra | two | three |"
        );
        let decos = file_decorations(valid, false, None);
        let tables = table_specs(&decos);
        assert_eq!(tables.len(), 1);
        assert_eq!(tables[0].1, valid);

        let header_only = "| Only | Header |\n| --- | :---: |";
        assert_eq!(
            table_specs(&file_decorations(header_only, false, None)).len(),
            1
        );

        let no_outer_pipes = "Col A | Col B\n:--- | ---:\nleft | right";
        assert_eq!(
            table_specs(&file_decorations(no_outer_pipes, false, None)).len(),
            1
        );

        let plain_pipes = "foo | bar\nbaz | qux";
        assert!(table_specs(&file_decorations(plain_pipes, false, None)).is_empty());

        let mismatched = "| A | B |\n| --- |\n| 1 | 2 |";
        assert!(table_specs(&file_decorations(mismatched, false, None)).is_empty());
    }

    #[test]
    fn nested_tables_and_rules_inside_containers_do_not_collapse() {
        let quoted = "> | A | B |\n> | --- | --- |\n> | 1 | 2 |";
        assert!(table_specs(&file_decorations(quoted, false, None)).is_empty());

        let listed = "- | A | B |\n  | --- | --- |\n  | 1 | 2 |";
        assert!(table_specs(&file_decorations(listed, false, None)).is_empty());

        let footnote_table_inline = "[^1]: | A | B |\n    | --- | --- |\n    | 1 | 2 |";
        assert!(table_specs(&file_decorations(footnote_table_inline, false, None)).is_empty());

        let footnote_table_indented = "[^1]:\n    | A | B |\n    | --- | --- |\n    | 1 | 2 |";
        assert!(table_specs(&file_decorations(footnote_table_indented, false, None)).is_empty());

        let footnote_rule_inline = "[^1]: ---";
        assert!(
            file_decorations(footnote_rule_inline, false, None)
                .iter()
                .all(|d| !d.spec.contains_key("rule"))
        );

        let footnote_rule_indented = "[^1]:\n    ---";
        assert!(
            file_decorations(footnote_rule_indented, false, None)
                .iter()
                .all(|d| !d.spec.contains_key("rule"))
        );
    }

    #[test]
    fn gfm_table_crlf_unicode_and_undo_redo_roundtrip_lossless() {
        let source = "标题 🚀\r\n\r\n| 名称 | 状态 |\r\n| :--- | :---: |\r\n| 核心 \\| 模块 | ✅ 完成 |\r\n\r\n尾行";
        let state = file_state(source, true);
        assert_eq!(model::source(state.doc()), source);

        let p_table_0 = paragraph_start(&state, 2);
        let p_table_1 = paragraph_start(&state, 3);
        let p_table_2 = paragraph_start(&state, 4);
        let decos = file_decorations(source, false, None);
        let tables = table_specs(&decos);
        assert_eq!(tables.len(), 1);
        assert_eq!(tables[0].0, p_table_0);
        assert_eq!(hidden_nodes(&decos), vec![p_table_1, p_table_2]);

        let mut tr = state.tr();
        let insert_at = p_table_2 + 3;
        tr.insert_text("新", Some(insert_at), Some(insert_at));
        let edited = state.apply(tr).expect("apply edit");
        let expected_edited = "标题 🚀\r\n\r\n| 名称 | 状态 |\r\n| :--- | :---: |\r\n| 新核心 \\| 模块 | ✅ 完成 |\r\n\r\n尾行";
        assert_eq!(model::source(edited.doc()), expected_edited);

        // A heading immediately following a table interrupts it cleanly without hiding the heading.
        let interrupted = "| A | B |\n| --- | --- |\n| 1 | 2 |\n# Next Heading";
        let inter_state = file_state(interrupted, false);
        let inter_decos = file_decorations(interrupted, false, None);
        assert_eq!(
            hidden_nodes(&inter_decos),
            vec![
                paragraph_start(&inter_state, 1),
                paragraph_start(&inter_state, 2)
            ]
        );

        let mut undo_tr = None;
        assert!(undo(&edited, Some(&mut |t| undo_tr = Some(t))));
        let undone = edited
            .apply(undo_tr.expect("undo transaction"))
            .expect("apply undo");
        assert_eq!(model::source(undone.doc()), source);

        let mut redo_tr = None;
        assert!(redo(&undone, Some(&mut |t| redo_tr = Some(t))));
        let redone = undone
            .apply(redo_tr.expect("redo transaction"))
            .expect("apply redo");
        assert_eq!(model::source(redone.doc()), expected_edited);
    }

    #[test]
    fn gfm_task_lists_render_checkboxes_and_reveal_on_marker_cursor() {
        let source = concat!(
            "- [ ] Unchecked item\n",
            "- [x] Checked lower\n",
            "* [X] Checked upper\n",
            "1. [ ] Ordered task\n",
            "- Plain bullet"
        );
        let state = file_state(source, true);
        let decos = file_decorations(source, false, None);
        let replacements: Vec<(usize, char)> = decos
            .iter()
            .filter_map(|d| match d.kind {
                DecorationKind::Replacement(Some(ch)) => Some((d.from, ch)),
                _ => None,
            })
            .collect();
        assert_eq!(
            replacements.iter().map(|(_, c)| *c).collect::<Vec<_>>(),
            vec!['☐', '☑', '☑', '☐', '•']
        );

        let on_text = file_decorations(source, true, Some(paragraph_start(&state, 0) + 10));
        assert!(
            on_text
                .iter()
                .any(|d| d.kind == DecorationKind::Replacement(Some('☐')))
        );

        let on_marker = file_decorations(source, true, Some(paragraph_start(&state, 0) + 3));
        let marker_replacements: Vec<char> = on_marker
            .iter()
            .filter_map(|d| match d.kind {
                DecorationKind::Replacement(Some(ch)) => Some(ch),
                _ => None,
            })
            .collect();
        assert_eq!(marker_replacements, vec!['☑', '☑', '☐', '•']);
    }

    #[test]
    fn gfm_strikethrough_and_horizontal_rules() {
        let source = concat!(
            "~~deleted~~ and ~approx~\n",
            "\n",
            "---\n",
            "\n",
            "Setext Title\n",
            "---\n",
            "\n",
            "> ---"
        );
        let state = file_state(source, true);
        let p_rule = paragraph_start(&state, 2);

        let decos = file_decorations(source, false, None);
        let rules: Vec<usize> = decos
            .iter()
            .filter_map(|d| (d.spec.get("rule") == Some(&Value::Bool(true))).then_some(d.from))
            .collect();
        assert_eq!(rules, vec![p_rule]);

        let strike_count = decos
            .iter()
            .filter(|d| {
                matches!(
                    &d.kind,
                    DecorationKind::Inline { attrs, .. }
                        if attrs.get("class").and_then(Value::as_str) == Some("line-through")
                )
            })
            .count();
        assert_eq!(strike_count, 1);

        let editing_rule = file_decorations(source, true, Some(p_rule + 2));
        assert!(
            editing_rule
                .iter()
                .all(|d| d.spec.get("rule") != Some(&Value::Bool(true)))
        );
    }

    #[test]
    fn composer_mode_does_not_emit_file_block_previews() {
        with_runtime(|| {
            let source = "| A | B |\n| --- | --- |\n| 1 | 2 |\n\n---";
            let plugin = Arc::new(Formatting::new(false.into(), Color(0x2563ebff).into()));
            let schema = model::schema();
            let doc = model::document(&schema, source);
            let state = EditorState::create(
                EditorStateConfig::new(schema)
                    .doc(doc)
                    .plugins(vec![plugin.clone()]),
            )
            .expect("composer state");
            let decos: Vec<Decoration> = plugin
                .decorations(&state)
                .map(|set| set.find(None, None).into_iter().cloned().collect())
                .unwrap_or_default();
            assert!(table_specs(&decos).is_empty());
            assert!(hidden_nodes(&decos).is_empty());
            assert!(decos.iter().all(|d| !d.spec.contains_key("rule")));
        });
    }
}
