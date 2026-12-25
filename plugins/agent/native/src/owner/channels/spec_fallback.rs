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

use serde_json::{Map, Value};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
};

const MAX_SPEC_LINES: usize = 4_096;
const MAX_SPEC_ELEMENTS: usize = 1_024;
const MAX_POINTER_DEPTH: usize = 32;
const MAX_EXPR_DEPTH: usize = 16;
const MAX_RENDER_DEPTH: usize = 32;
const MAX_VISITED_NODES: usize = 2_048;
const MAX_REPEAT_ITEMS: usize = 200;
const MAX_CHART_ROWS: usize = 20;
const MAX_ARRAY_INDEX: usize = 4_096;
const MAX_PATCH_BUDGET_NODES: usize = 4_096;
const MAX_PATCH_BUDGET_BYTES: usize = 64 * 1024;

const FALLBACK_NOTICE: &str = "[Interactive view — open in Maka to view]";

pub(super) fn format_channel_text(markdown: &str) -> Cow<'_, str> {
    if !might_contain_spec_fence(markdown) {
        return Cow::Borrowed(markdown);
    }

    let mut out: Option<String> = None;
    let mut copy_from = 0usize;

    enum ScanState {
        Normal,
        OtherFence {
            ch: u8,
            len: usize,
        },
        SpecFence {
            ch: u8,
            len: usize,
            indent: usize,
            block_start: usize,
            body_start: usize,
        },
    }

    let mut state = ScanState::Normal;
    let mut pos = 0usize;
    let bytes = markdown.as_bytes();

    while pos < bytes.len() {
        let rel_nl = markdown[pos..].find('\n');
        let has_nl = rel_nl.is_some();
        let line_end = match rel_nl {
            Some(i) => pos + i,
            None => bytes.len(),
        };
        let raw_line = &markdown[pos..line_end];
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let next_pos = if has_nl { line_end + 1 } else { bytes.len() };

        match state {
            ScanState::Normal => {
                if has_nl && let Some(open) = parse_fence_open(line) {
                    if open.lang.eq_ignore_ascii_case("spec") {
                        state = ScanState::SpecFence {
                            ch: open.ch,
                            len: open.len,
                            indent: open.indent,
                            block_start: pos,
                            body_start: next_pos,
                        };
                    } else {
                        state = ScanState::OtherFence {
                            ch: open.ch,
                            len: open.len,
                        };
                    }
                }
            }
            ScanState::OtherFence { ch, len } => {
                if is_fence_close(line, ch, len) {
                    state = ScanState::Normal;
                }
            }
            ScanState::SpecFence {
                ch,
                len,
                indent,
                block_start,
                body_start,
            } => {
                if is_fence_close(line, ch, len) {
                    let raw_body = &markdown[body_start..pos];
                    let raw_body = raw_body
                        .strip_suffix("\r\n")
                        .or_else(|| raw_body.strip_suffix('\n'))
                        .unwrap_or(raw_body);
                    let body = strip_fence_indent(raw_body, indent);
                    let rendered = render_spec_block(&body);
                    let buf = out.get_or_insert_with(|| String::with_capacity(markdown.len()));
                    buf.push_str(&markdown[copy_from..block_start]);
                    buf.push_str(&rendered);
                    if has_nl {
                        let line_ending = if raw_line.ends_with('\r') {
                            "\r\n"
                        } else {
                            "\n"
                        };
                        buf.push_str(line_ending);
                    }
                    copy_from = next_pos;
                    state = ScanState::Normal;
                }
            }
        }

        pos = next_pos;
    }

    if let ScanState::SpecFence {
        indent,
        block_start,
        body_start,
        ..
    } = state
    {
        let raw_body = &markdown[body_start..];
        let body = strip_fence_indent(raw_body, indent);
        let rendered = render_spec_block(&body);
        let buf = out.get_or_insert_with(|| String::with_capacity(markdown.len()));
        buf.push_str(&markdown[copy_from..block_start]);
        buf.push_str(&rendered);
        copy_from = bytes.len();
    }

    let Some(mut out) = out else {
        return Cow::Borrowed(markdown);
    };

    out.push_str(&markdown[copy_from..]);
    Cow::Owned(out)
}

fn might_contain_spec_fence(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i + 3 < bytes.len() {
        let ch = bytes[i];
        if (ch == b'`' || ch == b'~') && bytes[i + 1] == ch && bytes[i + 2] == ch {
            let mut j = i + 3;
            while j < bytes.len() && bytes[j] == ch {
                j += 1;
            }
            while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'\t') {
                j += 1;
            }
            if j + 4 <= bytes.len()
                && bytes[j..j + 4].eq_ignore_ascii_case(b"spec")
                && (j + 4 == bytes.len() || matches!(bytes[j + 4], b' ' | b'\t' | b'\r' | b'\n'))
            {
                return true;
            }
            i = j;
            continue;
        }
        i += 1;
    }
    false
}

struct FenceOpen<'a> {
    indent: usize,
    ch: u8,
    len: usize,
    lang: &'a str,
}

fn parse_fence_open(line: &str) -> Option<FenceOpen<'_>> {
    let bytes = line.as_bytes();
    let mut indent = 0usize;
    while indent < bytes.len() && indent < 3 && bytes[indent] == b' ' {
        indent += 1;
    }
    if indent >= bytes.len() {
        return None;
    }
    let ch = bytes[indent];
    if ch != b'`' && ch != b'~' {
        return None;
    }
    let mut fence_end = indent;
    while fence_end < bytes.len() && bytes[fence_end] == ch {
        fence_end += 1;
    }
    let len = fence_end - indent;
    if len < 3 {
        return None;
    }
    let info = &line[fence_end..];
    if ch == b'`' && info.contains('`') {
        return None;
    }
    let lang = info
        .trim_start_matches([' ', '\t'])
        .split([' ', '\t'])
        .next()
        .unwrap_or("");
    Some(FenceOpen {
        indent,
        ch,
        len,
        lang,
    })
}

fn is_fence_close(line: &str, ch: u8, min_len: usize) -> bool {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && i < 3 && bytes[i] == b' ' {
        i += 1;
    }
    let start = i;
    while i < bytes.len() && bytes[i] == ch {
        i += 1;
    }
    if i - start < min_len {
        return false;
    }
    bytes[i..].iter().all(|&b| b == b' ' || b == b'\t')
}

fn strip_fence_indent(body: &str, indent: usize) -> Cow<'_, str> {
    if indent == 0 || body.is_empty() {
        return Cow::Borrowed(body);
    }
    let mut out = String::with_capacity(body.len());
    for (idx, line) in body.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        let strip = line.bytes().take(indent).take_while(|&b| b == b' ').count();
        out.push_str(&line[strip..]);
    }
    Cow::Owned(out)
}

struct SpecDocument {
    root: String,
    elements: Map<String, Value>,
    state: Value,
}

fn render_spec_block(source: &str) -> String {
    let Some(doc) = parse_spec_document(source) else {
        return FALLBACK_NOTICE.to_owned();
    };
    let mut renderer = Renderer::new(&doc);
    let rendered = renderer.render_root();
    let trimmed = rendered.trim();
    if trimmed.is_empty() {
        FALLBACK_NOTICE.to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn parse_spec_document(source: &str) -> Option<SpecDocument> {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return None;
    }

    let mut doc = Value::Object(Map::new());
    let mut applied_patches = 0usize;
    let mut budget = PatchBudget::new();

    for line in trimmed.lines().take(MAX_SPEC_LINES) {
        let line = line.trim();
        if line.is_empty() || line.starts_with("//") {
            continue;
        }
        let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(op) = obj.get("op").and_then(Value::as_str) else {
            continue;
        };
        let Some(path) = obj.get("path").and_then(Value::as_str) else {
            continue;
        };
        if apply_patch(
            &mut doc,
            op,
            path,
            obj.get("value"),
            obj.get("from").and_then(Value::as_str),
            &mut budget,
        ) {
            applied_patches += 1;
        }
    }

    if applied_patches == 0
        && let Ok(whole) = serde_json::from_str::<Value>(trimmed)
        && whole.is_object()
        && budget.charge(&whole)
    {
        doc = whole;
    }

    let Value::Object(mut map) = doc else {
        return None;
    };
    let root = map.remove("root")?.as_str()?.trim().to_owned();
    if root.is_empty() {
        return None;
    }
    let Value::Object(elements) = map.remove("elements")? else {
        return None;
    };
    if elements.len() > MAX_SPEC_ELEMENTS {
        return None;
    }
    if !elements.contains_key(&root) {
        return None;
    }
    let state = match map.remove("state") {
        Some(v @ Value::Object(_)) => v,
        _ => Value::Object(Map::new()),
    };

    Some(SpecDocument {
        root,
        elements,
        state,
    })
}

fn decode_pointer_tokens(pointer: &str) -> Option<Vec<String>> {
    if pointer.is_empty() {
        return Some(Vec::new());
    }
    if !pointer.starts_with('/') {
        return None;
    }
    let mut tokens = Vec::new();
    for raw in pointer[1..].split('/') {
        if tokens.len() >= MAX_POINTER_DEPTH {
            return None;
        }
        tokens.push(unescape_pointer_token(raw));
    }
    Some(tokens)
}

fn unescape_pointer_token(token: &str) -> String {
    if !token.contains('~') {
        return token.to_owned();
    }
    let mut out = String::with_capacity(token.len());
    let bytes = token.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'~' && i + 1 < bytes.len() {
            match bytes[i + 1] {
                b'1' => {
                    out.push('/');
                    i += 2;
                    continue;
                }
                b'0' => {
                    out.push('~');
                    i += 2;
                    continue;
                }
                _ => {}
            }
        }
        let ch = token[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

struct PatchBudget {
    remaining_nodes: usize,
    remaining_bytes: usize,
}

impl PatchBudget {
    fn new() -> Self {
        Self {
            remaining_nodes: MAX_PATCH_BUDGET_NODES,
            remaining_bytes: MAX_PATCH_BUDGET_BYTES,
        }
    }

    fn charge(&mut self, value: &Value) -> bool {
        let mut nodes = 0usize;
        let mut bytes = 0usize;
        let mut stack = vec![value];
        while let Some(cur) = stack.pop() {
            nodes += 1;
            if nodes > self.remaining_nodes {
                return false;
            }
            bytes = bytes.saturating_add(match cur {
                Value::Null | Value::Bool(_) => 4,
                Value::Number(_) => 8,
                Value::String(s) => s.len().saturating_add(2),
                Value::Array(arr) => {
                    stack.extend(arr.iter());
                    2
                }
                Value::Object(map) => {
                    let mut key_bytes = 2usize;
                    for (k, v) in map {
                        key_bytes = key_bytes.saturating_add(k.len()).saturating_add(4);
                        stack.push(v);
                    }
                    key_bytes
                }
            });
            if bytes > self.remaining_bytes {
                return false;
            }
        }
        self.remaining_nodes -= nodes;
        self.remaining_bytes -= bytes;
        true
    }
}

fn exceeds_elements_limit(doc: &Value, tokens: &[String], incoming: Option<&Value>) -> bool {
    if tokens.first().map(String::as_str) == Some("elements") {
        if tokens.len() == 2 {
            if let Some(elements) = doc.get("elements").and_then(Value::as_object)
                && !elements.contains_key(&tokens[1])
                && elements.len() >= MAX_SPEC_ELEMENTS
            {
                return true;
            }
        } else if tokens.len() == 1
            && let Some(Value::Object(map)) = incoming
            && map.len() > MAX_SPEC_ELEMENTS
        {
            return true;
        }
    } else if tokens.is_empty()
        && let Some(Value::Object(root_map)) = incoming
        && let Some(Value::Object(map)) = root_map.get("elements")
        && map.len() > MAX_SPEC_ELEMENTS
    {
        return true;
    }
    false
}

fn apply_patch(
    doc: &mut Value,
    op: &str,
    path: &str,
    value: Option<&Value>,
    from: Option<&str>,
    budget: &mut PatchBudget,
) -> bool {
    let Some(tokens) = decode_pointer_tokens(path) else {
        return false;
    };

    match op {
        "add" => {
            let Some(val) = value else {
                return false;
            };
            if exceeds_elements_limit(doc, &tokens, Some(val)) || !budget.charge(val) {
                return false;
            }
            patch_add(doc, &tokens, val.clone())
        }
        "replace" => {
            let Some(val) = value else {
                return false;
            };
            if exceeds_elements_limit(doc, &tokens, Some(val)) || !budget.charge(val) {
                return false;
            }
            patch_replace(doc, &tokens, val.clone())
        }
        "remove" => patch_remove(doc, &tokens).is_some(),
        "copy" => {
            let Some(from_tokens) = from.and_then(decode_pointer_tokens) else {
                return false;
            };
            if tokens.starts_with(&from_tokens) {
                return false;
            }
            let Some(source_val) = get_by_tokens(doc, &from_tokens) else {
                return false;
            };
            if exceeds_elements_limit(doc, &tokens, Some(source_val)) || !budget.charge(source_val)
            {
                return false;
            }
            let copied = source_val.clone();
            patch_add(doc, &tokens, copied)
        }
        "move" => {
            let Some(from_tokens) = from.and_then(decode_pointer_tokens) else {
                return false;
            };
            if tokens.starts_with(&from_tokens) && tokens.len() > from_tokens.len() {
                return false;
            }
            let Some(source_val) = get_by_tokens(doc, &from_tokens) else {
                return false;
            };
            let moving_within_elements = from_tokens.first().map(String::as_str)
                == Some("elements")
                && from_tokens.len() == 2
                && tokens.first().map(String::as_str) == Some("elements")
                && tokens.len() == 2;
            if !moving_within_elements && exceeds_elements_limit(doc, &tokens, Some(source_val)) {
                return false;
            }
            let Some(moved) = patch_remove(doc, &from_tokens) else {
                return false;
            };
            patch_add(doc, &tokens, moved)
        }
        "test" => {
            let Some(val) = value else {
                return false;
            };
            get_by_tokens(doc, &tokens) == Some(val)
        }
        _ => false,
    }
}

fn get_by_tokens<'a>(root: &'a Value, tokens: &[String]) -> Option<&'a Value> {
    let mut cur = root;
    for token in tokens {
        match cur {
            Value::Object(map) => cur = map.get(token)?,
            Value::Array(arr) => {
                let idx: usize = token.parse().ok()?;
                cur = arr.get(idx)?;
            }
            _ => return None,
        }
    }
    Some(cur)
}

fn navigate_parent_mut<'a>(
    root: &'a mut Value,
    parent_tokens: &[String],
    create_objects: bool,
) -> Option<&'a mut Value> {
    let mut cur = root;
    for token in parent_tokens {
        match cur {
            Value::Object(map) => {
                if !map.contains_key(token) {
                    if !create_objects {
                        return None;
                    }
                    map.insert(token.clone(), Value::Object(Map::new()));
                }
                cur = map.get_mut(token)?;
            }
            Value::Array(arr) => {
                let idx: usize = token.parse().ok()?;
                cur = arr.get_mut(idx)?;
            }
            _ => return None,
        }
    }
    Some(cur)
}

fn patch_add(doc: &mut Value, tokens: &[String], value: Value) -> bool {
    let Some((last, parents)) = tokens.split_last() else {
        *doc = value;
        return true;
    };
    let Some(parent) = navigate_parent_mut(doc, parents, true) else {
        return false;
    };
    match parent {
        Value::Object(map) => {
            map.insert(last.clone(), value);
            true
        }
        Value::Array(arr) => {
            if last == "-" {
                if arr.len() >= MAX_ARRAY_INDEX {
                    return false;
                }
                arr.push(value);
                true
            } else if let Ok(idx) = last.parse::<usize>()
                && idx <= arr.len()
                && arr.len() < MAX_ARRAY_INDEX
            {
                arr.insert(idx, value);
                true
            } else {
                false
            }
        }
        _ => false,
    }
}

fn patch_replace(doc: &mut Value, tokens: &[String], value: Value) -> bool {
    let Some((last, parents)) = tokens.split_last() else {
        *doc = value;
        return true;
    };
    let Some(parent) = navigate_parent_mut(doc, parents, false) else {
        return false;
    };
    match parent {
        Value::Object(map) => {
            if map.contains_key(last) {
                map.insert(last.clone(), value);
                true
            } else {
                false
            }
        }
        Value::Array(arr) => {
            if let Ok(idx) = last.parse::<usize>()
                && let Some(slot) = arr.get_mut(idx)
            {
                *slot = value;
                true
            } else {
                false
            }
        }
        _ => false,
    }
}

fn patch_remove(doc: &mut Value, tokens: &[String]) -> Option<Value> {
    let (last, parents) = tokens.split_last()?;
    let parent = navigate_parent_mut(doc, parents, false)?;
    match parent {
        Value::Object(map) => map.remove(last),
        Value::Array(arr) => {
            let idx: usize = last.parse().ok()?;
            if idx < arr.len() {
                Some(arr.remove(idx))
            } else {
                None
            }
        }
        _ => None,
    }
}

#[derive(Clone, Copy)]
struct EvalContext<'s, 'r> {
    state: &'s Value,
    repeat_item: Option<&'r Value>,
    repeat_index: Option<usize>,
}

impl<'s, 'r> EvalContext<'s, 'r> {
    fn resolve_state(&self, path: &str) -> Option<&'s Value> {
        if path.is_empty() || path == "/" {
            return Some(self.state);
        }
        let normalized = if path.starts_with('/') {
            Cow::Borrowed(path)
        } else {
            Cow::Owned(format!("/{path}"))
        };
        let tokens = decode_pointer_tokens(&normalized)?;
        get_by_tokens(self.state, &tokens)
    }

    fn resolve_item(&self, path: &str) -> Option<&'r Value> {
        let item = self.repeat_item?;
        let trimmed = path.trim();
        if trimmed.is_empty() || trimmed == "/" {
            return Some(item);
        }
        if let Some(stripped) = trimmed.strip_prefix('/') {
            let tokens = decode_pointer_tokens(&format!("/{stripped}"))?;
            return get_by_tokens(item, &tokens);
        }
        if let Value::Object(map) = item
            && let Some(direct) = map.get(trimmed)
        {
            return Some(direct);
        }
        let mut cur = item;
        for segment in trimmed.split(['/', '.']) {
            if segment.is_empty() {
                continue;
            }
            let seg = unescape_pointer_token(segment);
            match cur {
                Value::Object(map) => cur = map.get(&seg)?,
                Value::Array(arr) => {
                    let idx: usize = seg.parse().ok()?;
                    cur = arr.get(idx)?;
                }
                _ => return None,
            }
        }
        Some(cur)
    }

    fn resolve_value(&self, value: &Value, depth: usize) -> Value {
        if depth >= MAX_EXPR_DEPTH {
            return Value::Null;
        }
        match value {
            Value::Object(map) => {
                if let Some(expr) = self.try_eval_expression(map, depth) {
                    return expr;
                }
                let mut out = Map::with_capacity(map.len());
                for (k, v) in map {
                    out.insert(k.clone(), self.resolve_value(v, depth + 1));
                }
                Value::Object(out)
            }
            Value::Array(arr) => Value::Array(
                arr.iter()
                    .map(|v| self.resolve_value(v, depth + 1))
                    .collect(),
            ),
            _ => value.clone(),
        }
    }

    fn try_eval_expression(&self, map: &Map<String, Value>, depth: usize) -> Option<Value> {
        if map.len() == 1 {
            if let Some(path) = map.get("$state").and_then(Value::as_str) {
                return Some(self.resolve_state(path).cloned().unwrap_or(Value::Null));
            }
            if let Some(path) = map.get("$bindState").and_then(Value::as_str) {
                return Some(self.resolve_state(path).cloned().unwrap_or(Value::Null));
            }
            if let Some(path) = map.get("$item").and_then(Value::as_str) {
                return Some(self.resolve_item(path).cloned().unwrap_or(Value::Null));
            }
            if let Some(path) = map.get("$bindItem").and_then(Value::as_str) {
                return Some(self.resolve_item(path).cloned().unwrap_or(Value::Null));
            }
            if map.get("$index").and_then(Value::as_bool) == Some(true) {
                return Some(match self.repeat_index {
                    Some(idx) => Value::from(idx as u64),
                    None => Value::Null,
                });
            }
            if let Some(template) = map.get("$template").and_then(Value::as_str) {
                return Some(Value::String(self.eval_template(template)));
            }
        }

        if let Some(cond) = map.get("$cond") {
            let passed = self.eval_condition(cond, depth + 1);
            let branch = if passed {
                map.get("$then")
            } else {
                map.get("$else")
            };
            return Some(match branch {
                Some(v) => self.resolve_value(v, depth + 1),
                None => Value::Null,
            });
        }

        if let Some(func) = map.get("$computed").and_then(Value::as_str) {
            let args = map
                .get("args")
                .map(|a| self.resolve_value(a, depth + 1))
                .unwrap_or_else(|| Value::Object(Map::new()));
            return Some(eval_computed(func, &args));
        }

        None
    }

    fn eval_template(&self, template: &str) -> String {
        let mut out = String::with_capacity(template.len());
        let mut rest = template;
        while let Some(start) = rest.find("${") {
            out.push_str(&rest[..start]);
            let after_open = &rest[start + 2..];
            let Some(end) = after_open.find('}') else {
                out.push_str(&rest[start..]);
                return out;
            };
            let expr = after_open[..end].trim();
            let resolved = if expr == "$index" || expr == "index" {
                self.repeat_index.map(|i| i.to_string())
            } else if expr == "$item" || expr == "item" {
                self.repeat_item.map(value_to_inline_string)
            } else if let Some(sub) = expr
                .strip_prefix("$item/")
                .or_else(|| expr.strip_prefix("$item."))
                .or_else(|| expr.strip_prefix("item."))
                .or_else(|| expr.strip_prefix("item/"))
            {
                self.resolve_item(sub).map(value_to_inline_string)
            } else if expr.starts_with('/') {
                self.resolve_state(expr).map(value_to_inline_string)
            } else {
                self.resolve_item(expr)
                    .or_else(|| self.resolve_state(expr))
                    .map(value_to_inline_string)
            };
            if let Some(text) = resolved {
                out.push_str(&text);
            }
            rest = &after_open[end + 1..];
        }
        out.push_str(rest);
        out
    }

    fn eval_condition(&self, cond: &Value, depth: usize) -> bool {
        if depth >= MAX_EXPR_DEPTH {
            return true;
        }
        match cond {
            Value::Bool(b) => *b,
            Value::Null => false,
            Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
            Value::String(s) => !s.is_empty(),
            Value::Array(arr) => arr.iter().all(|c| self.eval_condition(c, depth + 1)),
            Value::Object(map) => {
                if let Some(Value::Array(items)) = map.get("$and") {
                    return items.iter().all(|c| self.eval_condition(c, depth + 1));
                }
                if let Some(Value::Array(items)) = map.get("$or") {
                    return items.iter().any(|c| self.eval_condition(c, depth + 1));
                }
                if let Some(inner) = map.get("$not") {
                    return !self.eval_condition(inner, depth + 1);
                }

                let lhs = if let Some(path) = map.get("$state").and_then(Value::as_str) {
                    self.resolve_state(path).cloned().unwrap_or(Value::Null)
                } else if let Some(path) = map.get("$item").and_then(Value::as_str) {
                    self.resolve_item(path).cloned().unwrap_or(Value::Null)
                } else if map.get("$index").and_then(Value::as_bool) == Some(true) {
                    self.repeat_index
                        .map(|i| Value::from(i as u64))
                        .unwrap_or(Value::Null)
                } else {
                    return true;
                };

                let mut matched = if let Some(expected) = map.get("eq") {
                    let rhs = self.resolve_value(expected, depth + 1);
                    json_eq(&lhs, &rhs)
                } else if let Some(expected) = map.get("neq") {
                    let rhs = self.resolve_value(expected, depth + 1);
                    !json_eq(&lhs, &rhs)
                } else if let Some(expected) = map.get("gt") {
                    compare_numbers(&lhs, &self.resolve_value(expected, depth + 1))
                        .is_some_and(|ord| ord.is_gt())
                } else if let Some(expected) = map.get("gte") {
                    compare_numbers(&lhs, &self.resolve_value(expected, depth + 1))
                        .is_some_and(|ord| ord.is_ge())
                } else if let Some(expected) = map.get("lt") {
                    compare_numbers(&lhs, &self.resolve_value(expected, depth + 1))
                        .is_some_and(|ord| ord.is_lt())
                } else if let Some(expected) = map.get("lte") {
                    compare_numbers(&lhs, &self.resolve_value(expected, depth + 1))
                        .is_some_and(|ord| ord.is_le())
                } else {
                    is_truthy(&lhs)
                };

                if map.get("not").and_then(Value::as_bool) == Some(true) {
                    matched = !matched;
                }
                matched
            }
        }
    }
}

fn eval_computed(func: &str, args: &Value) -> Value {
    let Some(map) = args.as_object() else {
        return Value::Null;
    };
    let values = map.get("values");
    match func {
        "count" => values
            .and_then(Value::as_array)
            .map(|a| Value::from(a.len() as u64))
            .unwrap_or_else(|| Value::from(0u64)),
        "sum" => {
            let nums = extract_numbers(values, map.get("field").and_then(Value::as_str));
            let total: f64 = nums.into_iter().sum();
            number_value(total)
        }
        "avg" => {
            let nums = extract_numbers(values, map.get("field").and_then(Value::as_str));
            if nums.is_empty() {
                Value::from(0u64)
            } else {
                let len = nums.len() as f64;
                number_value(nums.into_iter().sum::<f64>() / len)
            }
        }
        "min" => {
            let nums = extract_numbers(values, map.get("field").and_then(Value::as_str));
            nums.into_iter()
                .reduce(f64::min)
                .map(number_value)
                .unwrap_or_else(|| Value::from(0u64))
        }
        "max" => {
            let nums = extract_numbers(values, map.get("field").and_then(Value::as_str));
            nums.into_iter()
                .reduce(f64::max)
                .map(number_value)
                .unwrap_or_else(|| Value::from(0u64))
        }
        "join" => {
            let sep = map.get("separator").and_then(Value::as_str).unwrap_or(", ");
            let joined = values
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .map(value_to_inline_string)
                        .collect::<Vec<_>>()
                        .join(sep)
                })
                .unwrap_or_default();
            Value::String(joined)
        }
        "round" => {
            let n = map.get("value").and_then(value_as_f64).unwrap_or(0.0);
            let digits = map
                .get("digits")
                .and_then(Value::as_u64)
                .unwrap_or(0)
                .min(6) as i32;
            let factor = 10_f64.powi(digits);
            number_value((n * factor).round() / factor)
        }
        _ => Value::Null,
    }
}

fn extract_numbers(values: Option<&Value>, field: Option<&str>) -> Vec<f64> {
    let Some(Value::Array(arr)) = values else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| match field {
            Some(f) => item.as_object()?.get(f).and_then(value_as_f64),
            None => value_as_f64(item),
        })
        .filter(|n| n.is_finite())
        .collect()
}

fn number_value(n: f64) -> Value {
    if !n.is_finite() {
        return Value::from(0u64);
    }
    if n.fract() == 0.0 && n >= i64::MIN as f64 && n <= i64::MAX as f64 {
        Value::from(n as i64)
    } else {
        serde_json::Number::from_f64(n)
            .map(Value::Number)
            .unwrap_or_else(|| Value::from(0u64))
    }
}

fn value_as_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn json_eq(a: &Value, b: &Value) -> bool {
    if a == b {
        return true;
    }
    if let (Some(fa), Some(fb)) = (value_as_f64(a), value_as_f64(b)) {
        return (fa - fb).abs() <= f64::EPSILON;
    }
    false
}

fn compare_numbers(a: &Value, b: &Value) -> Option<std::cmp::Ordering> {
    let fa = value_as_f64(a)?;
    let fb = value_as_f64(b)?;
    fa.partial_cmp(&fb)
}

fn is_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

fn value_to_inline_string(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        Value::Array(arr) => arr
            .iter()
            .map(value_to_inline_string)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", "),
        Value::Object(map) => {
            for key in ["label", "title", "name", "text", "value"] {
                if let Some(v) = map.get(key) {
                    match v {
                        Value::String(s) if !s.is_empty() => return s.clone(),
                        Value::Number(n) => return n.to_string(),
                        Value::Bool(b) => return b.to_string(),
                        _ => {}
                    }
                }
            }
            String::new()
        }
    }
}

#[derive(Clone, Copy)]
enum RenderedKind {
    Inline,
    Block,
}

struct RenderedChunk {
    text: String,
    kind: RenderedKind,
}

struct Renderer<'a> {
    doc: &'a SpecDocument,
    ancestors: HashSet<&'a str>,
    visited: usize,
}

impl<'a> Renderer<'a> {
    fn new(doc: &'a SpecDocument) -> Self {
        Self {
            doc,
            ancestors: HashSet::new(),
            visited: 0,
        }
    }

    fn render_root(&mut self) -> String {
        let ctx = EvalContext {
            state: &self.doc.state,
            repeat_item: None,
            repeat_index: None,
        };
        let Some(root_key) = self
            .doc
            .elements
            .get_key_value(&self.doc.root)
            .map(|(k, _)| k.as_str())
        else {
            return String::new();
        };
        self.render_key(root_key, ctx, 0)
            .map(|chunk| chunk.text)
            .unwrap_or_default()
    }

    fn render_key(
        &mut self,
        key: &'a str,
        ctx: EvalContext<'a, '_>,
        depth: usize,
    ) -> Option<RenderedChunk> {
        if depth >= MAX_RENDER_DEPTH || self.visited >= MAX_VISITED_NODES {
            return None;
        }
        if !self.ancestors.insert(key) {
            return None;
        }
        self.visited += 1;

        let result = self
            .doc
            .elements
            .get(key)
            .and_then(Value::as_object)
            .and_then(|el| self.render_element(el, ctx, depth));

        self.ancestors.remove(key);
        result
    }

    fn render_element(
        &mut self,
        el: &'a Map<String, Value>,
        ctx: EvalContext<'a, '_>,
        depth: usize,
    ) -> Option<RenderedChunk> {
        let repeat_cfg = el.get("repeat").filter(|v| !v.is_null());
        if repeat_cfg.is_none()
            && let Some(visible) = el.get("visible")
            && !ctx.eval_condition(visible, 0)
        {
            return None;
        }

        let elem_type = el.get("type").and_then(Value::as_str).unwrap_or("");
        let children_keys = extract_string_list(el.get("children"));

        if let Some(repeat_val) = repeat_cfg {
            let items = resolve_repeat_items(repeat_val, ctx);
            if items.is_empty() {
                return None;
            }
            let ordered = if elem_type == "List" {
                el.get("props")
                    .and_then(|p| p.get("ordered"))
                    .map(|v| ctx.resolve_value(v, 0))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
            } else {
                false
            };
            let mut parts = Vec::new();
            let mut list_idx = 0usize;
            for (idx, item) in items.iter().enumerate() {
                let item_ctx = EvalContext {
                    state: ctx.state,
                    repeat_item: Some(item),
                    repeat_index: Some(idx),
                };
                if let Some(visible) = el.get("visible")
                    && !item_ctx.eval_condition(visible, 0)
                {
                    continue;
                }
                if children_keys.is_empty() {
                    if let Some(chunk) = self.render_component(elem_type, el, &[], item_ctx, depth)
                    {
                        parts.push(chunk);
                    }
                } else if elem_type == "List" {
                    for child_key in &children_keys {
                        if let Some(chunk) = self.render_key(child_key, item_ctx, depth + 1) {
                            parts.push(format_list_entry(&chunk.text, ordered, list_idx));
                            list_idx += 1;
                        }
                    }
                } else {
                    for child_key in &children_keys {
                        if let Some(chunk) = self.render_key(child_key, item_ctx, depth + 1) {
                            parts.push(chunk);
                        }
                    }
                }
            }
            if elem_type == "Card" && !children_keys.is_empty() {
                let props_val = el
                    .get("props")
                    .map(|p| ctx.resolve_value(p, 0))
                    .unwrap_or_else(|| Value::Object(Map::new()));
                return self.wrap_card_sections(el, props_val.as_object(), parts, ctx, depth);
            }
            return join_chunks(parts, false);
        }

        self.render_component(elem_type, el, &children_keys, ctx, depth)
    }

    fn render_component(
        &mut self,
        elem_type: &str,
        el: &'a Map<String, Value>,
        children_keys: &[&'a str],
        ctx: EvalContext<'a, '_>,
        depth: usize,
    ) -> Option<RenderedChunk> {
        let props_val = el
            .get("props")
            .map(|p| ctx.resolve_value(p, 0))
            .unwrap_or_else(|| Value::Object(Map::new()));
        let props = props_val.as_object();

        match elem_type {
            "Card" => self.render_card(el, props, children_keys, ctx, depth),
            "Stack" => {
                let horizontal = prop_str(props, "direction") == Some("horizontal");
                let chunks = self.render_children(children_keys, ctx, depth + 1);
                join_chunks(chunks, horizontal)
            }
            "Grid" | "Box" => {
                let horizontal = prop_str(props, "direction") == Some("row");
                let chunks = self.render_children(children_keys, ctx, depth + 1);
                join_chunks(chunks, horizontal)
            }
            "Spacer" | "Newline" | "Skeleton" => None,
            "Separator" => {
                if prop_str(props, "orientation") == Some("vertical") {
                    None
                } else {
                    Some(RenderedChunk {
                        text: "---".to_owned(),
                        kind: RenderedKind::Inline,
                    })
                }
            }
            "Divider" => {
                let text = match prop_non_empty(props, "title") {
                    Some(title) => format!("--- {title} ---"),
                    None => "---".to_owned(),
                };
                Some(RenderedChunk {
                    text,
                    kind: RenderedKind::Inline,
                })
            }
            "Heading" => {
                let text = prop_non_empty(props, "text")?;
                let hashes = match prop_str(props, "level") {
                    Some("h1") => "#",
                    Some("h3") => "###",
                    Some("h4") => "####",
                    _ => "##",
                };
                Some(RenderedChunk {
                    text: format!("{hashes} {text}"),
                    kind: RenderedKind::Block,
                })
            }
            "Text" => {
                let text = prop_non_empty(props, "text")?;
                let formatted = if prop_str(props, "variant") == Some("code")
                    && !text.contains('\n')
                    && !text.contains('`')
                {
                    format!("`{text}`")
                } else {
                    text.to_owned()
                };
                Some(RenderedChunk {
                    text: formatted,
                    kind: RenderedKind::Inline,
                })
            }
            "Markdown" => {
                let content = prop_non_empty(props, "content")?;
                Some(RenderedChunk {
                    text: content.to_owned(),
                    kind: RenderedKind::Block,
                })
            }
            "CodeBlock" => {
                let code = prop_str(props, "code").unwrap_or("");
                if code.trim().is_empty() {
                    return None;
                }
                let lang = prop_non_empty(props, "language").unwrap_or("");
                let fence = if code.contains("```") { "~~~~" } else { "```" };
                Some(RenderedChunk {
                    text: format!("{fence}{lang}\n{code}\n{fence}"),
                    kind: RenderedKind::Block,
                })
            }
            "Badge" => {
                let text = prop_non_empty(props, "text")?;
                Some(RenderedChunk {
                    text: format!("[{text}]"),
                    kind: RenderedKind::Inline,
                })
            }
            "StatusLine" => render_status_line(props),
            "Alert" => render_alert(props),
            "Callout" => render_callout(props),
            "Metric" => render_metric(props),
            "KeyValue" => render_key_value(props),
            "Table" => render_table(props),
            "List" => self.render_list(props, children_keys, ctx, depth),
            "ListItem" => render_list_item(props),
            "Timeline" => render_timeline(props),
            "Progress" => render_progress(props),
            "ProgressBar" => render_progress_bar(props),
            "Tabs" => self.render_tabs(el, props, children_keys, ctx, depth),
            "TabContent" => self.render_tab_content(props, children_keys, ctx, depth),
            "Accordion" => render_accordion(props),
            "Collapsible" => self.render_collapsible(props, children_keys, ctx, depth),
            "Dialog" | "Drawer" => self.render_overlay(props, children_keys, ctx, depth),
            "Carousel" => self.render_carousel(props, children_keys, ctx, depth),
            "Popover" | "Tooltip" => {
                self.render_popover_or_tooltip(props, children_keys, ctx, depth)
            }
            "LineChart" | "AreaChart" => render_xy_chart(props),
            "BarChart" => render_bar_chart(props),
            "PieChart" => render_pie_chart(props),
            "ScatterChart" => render_scatter_chart(props),
            "Heatmap" => render_heatmap(props),
            "Sparkline" => render_sparkline(props),
            "Image" => prop_non_empty(props, "alt").map(|alt| RenderedChunk {
                text: format!("[Image: {alt}]"),
                kind: RenderedKind::Inline,
            }),
            "Avatar" => prop_non_empty(props, "name").map(|name| RenderedChunk {
                text: name.to_owned(),
                kind: RenderedKind::Inline,
            }),
            "Spinner" => prop_non_empty(props, "label").map(|label| RenderedChunk {
                text: label.to_owned(),
                kind: RenderedKind::Inline,
            }),
            "EmptyState" => self.render_empty_state(props, children_keys, ctx, depth),
            "Link" => render_link(props),
            "Input" | "TextInput" | "Textarea" | "NumberInput" | "Select" | "MultiSelect"
            | "Checkbox" | "Radio" | "Switch" | "Slider" => render_form_field(props),
            "Button" | "ButtonGroup" | "Toggle" | "ToggleGroup" | "DropdownMenu" | "Pagination"
            | "ConfirmInput" => None,
            _ => self.render_unknown(props, children_keys, ctx, depth),
        }
    }

    fn render_children(
        &mut self,
        children_keys: &[&'a str],
        ctx: EvalContext<'a, '_>,
        depth: usize,
    ) -> Vec<RenderedChunk> {
        let mut out = Vec::new();
        for key in children_keys {
            if let Some(chunk) = self.render_key(key, ctx, depth) {
                out.push(chunk);
            }
        }
        out
    }

    fn render_slot(
        &mut self,
        el: &'a Map<String, Value>,
        slot_name: &str,
        ctx: EvalContext<'a, '_>,
        depth: usize,
    ) -> Vec<RenderedChunk> {
        let keys = el
            .get("slots")
            .and_then(Value::as_object)
            .and_then(|slots| slots.get(slot_name))
            .map(|v| extract_string_list(Some(v)))
            .unwrap_or_default();
        self.render_children(&keys, ctx, depth)
    }

    fn render_card(
        &mut self,
        el: &'a Map<String, Value>,
        props: Option<&Map<String, Value>>,
        children_keys: &[&'a str],
        ctx: EvalContext<'a, '_>,
        depth: usize,
    ) -> Option<RenderedChunk> {
        let body = self.render_children(children_keys, ctx, depth + 1);
        self.wrap_card_sections(el, props, body, ctx, depth)
    }

    fn wrap_card_sections(
        &mut self,
        el: &'a Map<String, Value>,
        props: Option<&Map<String, Value>>,
        body: Vec<RenderedChunk>,
        ctx: EvalContext<'a, '_>,
        depth: usize,
    ) -> Option<RenderedChunk> {
        let mut sections = Vec::new();
        let mut header_lines = Vec::new();
        if let Some(title) = prop_non_empty(props, "title") {
            header_lines.push(format!("[{title}]"));
        }
        if let Some(desc) =
            prop_non_empty(props, "description").or_else(|| prop_non_empty(props, "subtitle"))
        {
            header_lines.push(desc.to_owned());
        }
        if !header_lines.is_empty() {
            sections.push(RenderedChunk {
                text: header_lines.join("\n"),
                kind: RenderedKind::Inline,
            });
        }

        sections.extend(self.render_slot(el, "header", ctx, depth + 1));
        sections.extend(body);
        sections.extend(self.render_slot(el, "footer", ctx, depth + 1));

        join_chunks(sections, false).map(|mut chunk| {
            chunk.kind = RenderedKind::Block;
            chunk
        })
    }

    fn render_list(
        &mut self,
        props: Option<&Map<String, Value>>,
        children_keys: &[&'a str],
        ctx: EvalContext<'a, '_>,
        depth: usize,
    ) -> Option<RenderedChunk> {
        let ordered = prop_bool(props, "ordered").unwrap_or(false);
        let mut lines = Vec::new();
        let mut idx = 0usize;

        if let Some(Value::Array(items)) = props.and_then(|p| p.get("items")) {
            for item in items {
                let text = value_to_inline_string(item);
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    continue;
                }
                lines.push(format_list_entry(trimmed, ordered, idx).text);
                idx += 1;
            }
        }

        for child_key in children_keys {
            if let Some(chunk) = self.render_key(child_key, ctx, depth + 1) {
                lines.push(format_list_entry(&chunk.text, ordered, idx).text);
                idx += 1;
            }
        }

        if lines.is_empty() {
            None
        } else {
            Some(RenderedChunk {
                text: lines.join("\n"),
                kind: RenderedKind::Block,
            })
        }
    }

    fn render_tabs(
        &mut self,
        el: &'a Map<String, Value>,
        props: Option<&Map<String, Value>>,
        children_keys: &[&'a str],
        ctx: EvalContext<'a, '_>,
        depth: usize,
    ) -> Option<RenderedChunk> {
        let mut tab_contents: HashMap<String, Vec<&'a str>> = HashMap::new();
        let mut other_children: Vec<&'a str> = Vec::new();

        for &child_key in children_keys {
            if let Some(child_el) = self.doc.elements.get(child_key).and_then(Value::as_object)
                && child_el.get("type").and_then(Value::as_str) == Some("TabContent")
            {
                let child_props = child_el.get("props").map(|p| ctx.resolve_value(p, 0));
                let val = child_props
                    .as_ref()
                    .and_then(Value::as_object)
                    .and_then(|p| p.get("value"))
                    .map(value_to_inline_string)
                    .unwrap_or_default();
                tab_contents.entry(val).or_default().push(child_key);
            } else {
                other_children.push(child_key);
            }
        }

        let mut sections = Vec::new();
        let mut seen_values = HashSet::new();

        if let Some(Value::Array(tabs)) = props.and_then(|p| p.get("tabs")) {
            for tab in tabs {
                let Some(tab_obj) = tab.as_object() else {
                    continue;
                };
                let value = tab_obj
                    .get("value")
                    .map(value_to_inline_string)
                    .unwrap_or_default();
                let label = tab_obj
                    .get("label")
                    .map(value_to_inline_string)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| value.clone());
                if label.trim().is_empty() && value.is_empty() {
                    continue;
                }
                seen_values.insert(value.clone());

                let mut tab_parts = Vec::new();
                if let Some(inline_content) = tab_obj
                    .get("content")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    tab_parts.push(RenderedChunk {
                        text: inline_content.to_owned(),
                        kind: RenderedKind::Inline,
                    });
                }

                if let Some(panel_keys) = tab_contents.get(&value) {
                    for &panel_key in panel_keys {
                        if let Some(panel_el) =
                            self.doc.elements.get(panel_key).and_then(Value::as_object)
                        {
                            tab_parts.extend(self.render_tab_panel_body(
                                panel_key,
                                panel_el,
                                ctx,
                                depth + 1,
                            ));
                        }
                    }
                }

                if !value.is_empty() {
                    tab_parts.extend(self.render_slot(el, &value, ctx, depth + 1));
                }

                let mut block = format!("### {}", label.trim());
                if let Some(body) = join_chunks(tab_parts, false) {
                    block.push('\n');
                    block.push_str(&body.text);
                }
                sections.push(RenderedChunk {
                    text: block,
                    kind: RenderedKind::Block,
                });
            }
        }

        for &child_key in children_keys {
            if let Some(child_el) = self.doc.elements.get(child_key).and_then(Value::as_object)
                && child_el.get("type").and_then(Value::as_str) == Some("TabContent")
            {
                let child_props = child_el.get("props").map(|p| ctx.resolve_value(p, 0));
                let val = child_props
                    .as_ref()
                    .and_then(Value::as_object)
                    .and_then(|p| p.get("value"))
                    .map(value_to_inline_string)
                    .unwrap_or_default();
                if !seen_values.contains(&val)
                    && let Some(chunk) = self.render_key(child_key, ctx, depth + 1)
                {
                    sections.push(chunk);
                }
            }
        }

        sections.extend(self.render_children(&other_children, ctx, depth + 1));

        join_chunks(sections, false).map(|mut chunk| {
            chunk.kind = RenderedKind::Block;
            chunk
        })
    }

    fn render_tab_panel_body(
        &mut self,
        panel_key: &'a str,
        panel_el: &'a Map<String, Value>,
        ctx: EvalContext<'a, '_>,
        depth: usize,
    ) -> Vec<RenderedChunk> {
        if depth >= MAX_RENDER_DEPTH || self.visited >= MAX_VISITED_NODES {
            return Vec::new();
        }
        let repeat_cfg = panel_el.get("repeat").filter(|v| !v.is_null());
        if repeat_cfg.is_none()
            && let Some(vis) = panel_el.get("visible")
            && !ctx.eval_condition(vis, 0)
        {
            return Vec::new();
        }
        if !self.ancestors.insert(panel_key) {
            return Vec::new();
        }
        self.visited += 1;

        let panel_children = extract_string_list(panel_el.get("children"));
        let mut parts = Vec::new();
        if let Some(repeat_val) = repeat_cfg {
            let items = resolve_repeat_items(repeat_val, ctx);
            for (idx, item) in items.iter().enumerate() {
                let item_ctx = EvalContext {
                    state: ctx.state,
                    repeat_item: Some(item),
                    repeat_index: Some(idx),
                };
                if let Some(vis) = panel_el.get("visible")
                    && !item_ctx.eval_condition(vis, 0)
                {
                    continue;
                }
                parts.extend(self.render_children(&panel_children, item_ctx, depth + 1));
            }
        } else {
            parts.extend(self.render_children(&panel_children, ctx, depth + 1));
        }

        self.ancestors.remove(panel_key);
        parts
    }

    fn render_tab_content(
        &mut self,
        props: Option<&Map<String, Value>>,
        children_keys: &[&'a str],
        ctx: EvalContext<'a, '_>,
        depth: usize,
    ) -> Option<RenderedChunk> {
        let body = join_chunks(self.render_children(children_keys, ctx, depth + 1), false);
        let title = prop_non_empty(props, "value");
        match (title, body) {
            (Some(t), Some(b)) => Some(RenderedChunk {
                text: format!("### {t}\n{}", b.text),
                kind: RenderedKind::Block,
            }),
            (None, Some(b)) => Some(b),
            (Some(t), None) => Some(RenderedChunk {
                text: format!("### {t}"),
                kind: RenderedKind::Block,
            }),
            (None, None) => None,
        }
    }

    fn render_collapsible(
        &mut self,
        props: Option<&Map<String, Value>>,
        children_keys: &[&'a str],
        ctx: EvalContext<'a, '_>,
        depth: usize,
    ) -> Option<RenderedChunk> {
        let title = prop_non_empty(props, "title");
        let body = join_chunks(self.render_children(children_keys, ctx, depth + 1), false);
        match (title, body) {
            (Some(t), Some(b)) => Some(RenderedChunk {
                text: format!("### {t}\n{}", b.text),
                kind: RenderedKind::Block,
            }),
            (Some(t), None) => Some(RenderedChunk {
                text: format!("### {t}"),
                kind: RenderedKind::Block,
            }),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }

    fn render_overlay(
        &mut self,
        props: Option<&Map<String, Value>>,
        children_keys: &[&'a str],
        ctx: EvalContext<'a, '_>,
        depth: usize,
    ) -> Option<RenderedChunk> {
        let open_path = prop_non_empty(props, "openPath")?;
        if !ctx.resolve_state(open_path).is_some_and(is_truthy) {
            return None;
        }
        let mut parts = Vec::new();
        if let Some(title) = prop_non_empty(props, "title") {
            parts.push(RenderedChunk {
                text: format!("[{title}]"),
                kind: RenderedKind::Inline,
            });
        }
        if let Some(desc) = prop_non_empty(props, "description") {
            parts.push(RenderedChunk {
                text: desc.to_owned(),
                kind: RenderedKind::Inline,
            });
        }
        parts.extend(self.render_children(children_keys, ctx, depth + 1));
        join_chunks(parts, false).map(|mut chunk| {
            chunk.kind = RenderedKind::Block;
            chunk
        })
    }

    fn render_carousel(
        &mut self,
        props: Option<&Map<String, Value>>,
        children_keys: &[&'a str],
        ctx: EvalContext<'a, '_>,
        depth: usize,
    ) -> Option<RenderedChunk> {
        let mut parts = Vec::new();
        if let Some(Value::Array(items)) = props.and_then(|p| p.get("items")) {
            for item in items {
                let Some(obj) = item.as_object() else {
                    continue;
                };
                let title = obj
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let desc = obj
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let line = match (title, desc) {
                    (Some(t), Some(d)) => format!("- {t}: {d}"),
                    (Some(t), None) => format!("- {t}"),
                    (None, Some(d)) => format!("- {d}"),
                    (None, None) => continue,
                };
                parts.push(RenderedChunk {
                    text: line,
                    kind: RenderedKind::Inline,
                });
            }
        }
        parts.extend(self.render_children(children_keys, ctx, depth + 1));
        join_chunks(parts, false)
    }

    fn render_popover_or_tooltip(
        &mut self,
        props: Option<&Map<String, Value>>,
        children_keys: &[&'a str],
        ctx: EvalContext<'a, '_>,
        depth: usize,
    ) -> Option<RenderedChunk> {
        let mut parts = Vec::new();
        let label = prop_non_empty(props, "trigger").or_else(|| prop_non_empty(props, "text"));
        let content = prop_non_empty(props, "content");
        match (label, content) {
            (Some(l), Some(c)) => parts.push(RenderedChunk {
                text: format!("{l} ({c})"),
                kind: RenderedKind::Inline,
            }),
            (Some(l), None) => parts.push(RenderedChunk {
                text: l.to_owned(),
                kind: RenderedKind::Inline,
            }),
            (None, Some(c)) => parts.push(RenderedChunk {
                text: c.to_owned(),
                kind: RenderedKind::Inline,
            }),
            (None, None) => {}
        }
        parts.extend(self.render_children(children_keys, ctx, depth + 1));
        join_chunks(parts, false)
    }

    fn render_empty_state(
        &mut self,
        props: Option<&Map<String, Value>>,
        children_keys: &[&'a str],
        ctx: EvalContext<'a, '_>,
        depth: usize,
    ) -> Option<RenderedChunk> {
        let mut parts = Vec::new();
        if let Some(title) = prop_non_empty(props, "title") {
            parts.push(RenderedChunk {
                text: title.to_owned(),
                kind: RenderedKind::Inline,
            });
        }
        if let Some(desc) = prop_non_empty(props, "description") {
            parts.push(RenderedChunk {
                text: desc.to_owned(),
                kind: RenderedKind::Inline,
            });
        }
        parts.extend(self.render_children(children_keys, ctx, depth + 1));
        join_chunks(parts, false)
    }

    fn render_unknown(
        &mut self,
        props: Option<&Map<String, Value>>,
        children_keys: &[&'a str],
        ctx: EvalContext<'a, '_>,
        depth: usize,
    ) -> Option<RenderedChunk> {
        let mut parts = Vec::new();
        for key in ["title", "label", "text", "content", "description"] {
            if let Some(s) = prop_non_empty(props, key) {
                parts.push(RenderedChunk {
                    text: s.to_owned(),
                    kind: RenderedKind::Inline,
                });
                break;
            }
        }
        parts.extend(self.render_children(children_keys, ctx, depth + 1));
        join_chunks(parts, false)
    }
}

fn format_list_entry(text: &str, ordered: bool, idx: usize) -> RenderedChunk {
    let trimmed = text.trim();
    let stripped = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("• "))
        .unwrap_or(trimmed);
    let prefix = if ordered {
        format!("{}. ", idx + 1)
    } else {
        "- ".to_owned()
    };
    RenderedChunk {
        text: format!("{prefix}{stripped}"),
        kind: RenderedKind::Inline,
    }
}

fn join_chunks(chunks: Vec<RenderedChunk>, prefer_horizontal: bool) -> Option<RenderedChunk> {
    let chunks: Vec<RenderedChunk> = chunks
        .into_iter()
        .filter(|c| !c.text.trim().is_empty())
        .collect();
    if chunks.is_empty() {
        return None;
    }
    if chunks.len() == 1 {
        return chunks.into_iter().next();
    }

    if prefer_horizontal
        && chunks.iter().all(|c| {
            matches!(c.kind, RenderedKind::Inline)
                && !c.text.contains('\n')
                && c.text.chars().count() <= 40
        })
    {
        let joined = chunks
            .iter()
            .map(|c| c.text.trim())
            .collect::<Vec<_>>()
            .join(" · ");
        return Some(RenderedChunk {
            text: joined,
            kind: RenderedKind::Inline,
        });
    }

    let mut out = String::new();
    let mut prev_block = false;
    for (idx, chunk) in chunks.iter().enumerate() {
        let is_block = matches!(chunk.kind, RenderedKind::Block) || chunk.text.contains('\n');
        if idx > 0 {
            if prev_block || is_block {
                out.push_str("\n\n");
            } else {
                out.push('\n');
            }
        }
        out.push_str(chunk.text.trim());
        prev_block = is_block;
    }

    let kind = if chunks.iter().any(|c| matches!(c.kind, RenderedKind::Block)) {
        RenderedKind::Block
    } else {
        RenderedKind::Inline
    };
    Some(RenderedChunk { text: out, kind })
}

fn render_status_line(props: Option<&Map<String, Value>>) -> Option<RenderedChunk> {
    let label = prop_non_empty(props, "label")?;
    let glyph = match prop_str(props, "status") {
        Some("success") => "✓",
        Some("warning") => "⚠",
        Some("error") => "✗",
        Some("pending") => "○",
        _ => "ℹ",
    };
    let text = match prop_non_empty(props, "detail") {
        Some(detail) => format!("{glyph} {label}: {detail}"),
        None => format!("{glyph} {label}"),
    };
    Some(RenderedChunk {
        text,
        kind: RenderedKind::Inline,
    })
}

fn render_alert(props: Option<&Map<String, Value>>) -> Option<RenderedChunk> {
    let title = prop_non_empty(props, "title");
    let desc = prop_non_empty(props, "description");
    let tag = match prop_str(props, "type") {
        Some("error" | "destructive") => "Error",
        Some("warning") => "Warning",
        Some("success") => "Success",
        _ => "Info",
    };
    let show_title = title.filter(|t| !t.eq_ignore_ascii_case(tag));
    let text = match (show_title, desc) {
        (Some(t), Some(d)) if !d.contains('\n') => format!("[{tag}] {t}: {d}"),
        (Some(t), Some(d)) => format!("[{tag}] {t}\n{d}"),
        (Some(t), None) => format!("[{tag}] {t}"),
        (None, Some(d)) => format!("[{tag}] {d}"),
        (None, None) => return None,
    };
    Some(RenderedChunk {
        text,
        kind: RenderedKind::Block,
    })
}

fn render_callout(props: Option<&Map<String, Value>>) -> Option<RenderedChunk> {
    let title = prop_non_empty(props, "title");
    let content = prop_non_empty(props, "content");
    let tag = match prop_str(props, "type") {
        Some("tip") => "Tip",
        Some("warning") => "Warning",
        Some("important") => "Important",
        Some("caution") => "Caution",
        _ => "Info",
    };
    let show_title = title.filter(|t| !t.eq_ignore_ascii_case(tag));
    let text = match (show_title, content) {
        (Some(t), Some(c)) if !c.contains('\n') => format!("[{tag}] {t}: {c}"),
        (Some(t), Some(c)) => format!("[{tag}] {t}\n{c}"),
        (None, Some(c)) => format!("[{tag}] {c}"),
        (Some(t), None) => format!("[{tag}] {t}"),
        (None, None) => return None,
    };
    Some(RenderedChunk {
        text,
        kind: RenderedKind::Block,
    })
}

fn render_metric(props: Option<&Map<String, Value>>) -> Option<RenderedChunk> {
    let label = prop_non_empty(props, "label");
    let value = prop_scalar(props, "value");
    let mut line = match (label, value) {
        (Some(l), Some(v)) => format!("- {l}: {v}"),
        (Some(l), None) => format!("- {l}"),
        (None, Some(v)) => format!("- {v}"),
        (None, None) => return None,
    };
    let change = prop_non_empty(props, "change");
    let arrow = match prop_str(props, "trend") {
        Some("up") => Some("↑"),
        Some("down") => Some("↓"),
        Some("neutral") => Some("→"),
        _ => None,
    };
    match (change, arrow) {
        (Some(c), Some(a)) => line.push_str(&format!(" ({c} {a})")),
        (Some(c), None) => line.push_str(&format!(" ({c})")),
        (None, Some(a)) => line.push_str(&format!(" ({a})")),
        (None, None) => {}
    }
    if let Some(caption) = prop_non_empty(props, "caption") {
        line.push_str(&format!(" — {caption}"));
    }
    Some(RenderedChunk {
        text: line,
        kind: RenderedKind::Inline,
    })
}

fn render_key_value(props: Option<&Map<String, Value>>) -> Option<RenderedChunk> {
    let mut lines = Vec::new();
    if let Some(Value::Array(items)) = props.and_then(|p| p.get("items")) {
        for item in items {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let key = obj
                .get("key")
                .or_else(|| obj.get("label"))
                .map(value_to_inline_string)
                .unwrap_or_default();
            let val = obj
                .get("value")
                .map(value_to_inline_string)
                .unwrap_or_default();
            let key = key.trim();
            let val = val.trim();
            if key.is_empty() && val.is_empty() {
                continue;
            }
            if val.is_empty() {
                lines.push(format!("- {key}"));
            } else if key.is_empty() {
                lines.push(format!("- {val}"));
            } else {
                lines.push(format!("- {key}: {val}"));
            }
        }
    }

    if lines.is_empty() {
        let label = prop_non_empty(props, "label").or_else(|| prop_non_empty(props, "key"));
        let value = prop_scalar(props, "value");
        match (label, value) {
            (Some(l), Some(v)) => lines.push(format!("- {l}: {v}")),
            (Some(l), None) => lines.push(format!("- {l}")),
            (None, Some(v)) => lines.push(format!("- {v}")),
            (None, None) => return None,
        }
    }

    Some(RenderedChunk {
        text: lines.join("\n"),
        kind: if lines.len() > 1 {
            RenderedKind::Block
        } else {
            RenderedKind::Inline
        },
    })
}

fn render_table(props: Option<&Map<String, Value>>) -> Option<RenderedChunk> {
    struct ColSpec {
        key: Option<String>,
        header: String,
    }

    let mut cols: Vec<ColSpec> = Vec::new();
    if let Some(Value::Array(raw_cols)) = props.and_then(|p| p.get("columns")) {
        for col in raw_cols {
            match col {
                Value::String(s) => cols.push(ColSpec {
                    key: Some(s.clone()),
                    header: s.clone(),
                }),
                Value::Object(obj) => {
                    let key = obj.get("key").and_then(Value::as_str).map(str::to_owned);
                    let header = obj
                        .get("header")
                        .or_else(|| obj.get("label"))
                        .or_else(|| obj.get("key"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    cols.push(ColSpec { key, header });
                }
                _ => {}
            }
        }
    }

    let raw_rows = props
        .and_then(|p| p.get("rows"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    if cols.is_empty()
        && let Some(Value::Object(first)) = raw_rows.first()
    {
        for k in first.keys() {
            cols.push(ColSpec {
                key: Some(k.clone()),
                header: k.clone(),
            });
        }
    }

    if cols.is_empty() && raw_rows.is_empty() {
        return None;
    }

    let mut table_rows: Vec<Vec<String>> = Vec::with_capacity(raw_rows.len());
    for row in raw_rows {
        match row {
            Value::Array(cells) => {
                let width = cols.len().max(cells.len());
                let mut formatted = Vec::with_capacity(width);
                for idx in 0..width {
                    let cell = cells
                        .get(idx)
                        .map(value_to_inline_string)
                        .unwrap_or_default();
                    formatted.push(escape_table_cell(&cell));
                }
                table_rows.push(formatted);
            }
            Value::Object(map) => {
                let mut formatted = Vec::with_capacity(cols.len());
                for col in &cols {
                    let cell = col
                        .key
                        .as_deref()
                        .and_then(|k| map.get(k))
                        .or_else(|| map.get(&col.header))
                        .map(value_to_inline_string)
                        .unwrap_or_default();
                    formatted.push(escape_table_cell(&cell));
                }
                table_rows.push(formatted);
            }
            _ => {}
        }
    }

    let col_count = cols
        .len()
        .max(table_rows.iter().map(Vec::len).max().unwrap_or(0));
    if col_count == 0 {
        return None;
    }

    let mut headers: Vec<String> = (0..col_count)
        .map(|i| {
            cols.get(i)
                .map(|c| escape_table_cell(&c.header))
                .unwrap_or_default()
        })
        .collect();
    if headers.iter().all(|h| h.is_empty()) {
        headers = (0..col_count).map(|i| format!("Col {}", i + 1)).collect();
    }

    let mut lines = Vec::with_capacity(table_rows.len() + 3);
    if let Some(caption) = prop_non_empty(props, "caption") {
        lines.push(caption.to_owned());
    }
    lines.push(format!("| {} |", headers.join(" | ")));
    lines.push(format!("| {} |", vec!["---"; col_count].join(" | ")));
    for mut row in table_rows {
        row.resize(col_count, String::new());
        lines.push(format!("| {} |", row.join(" | ")));
    }

    Some(RenderedChunk {
        text: lines.join("\n"),
        kind: RenderedKind::Block,
    })
}

fn escape_table_cell(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_space = false;
    for ch in raw.trim().chars() {
        match ch {
            '|' => {
                out.push_str("\\|");
                prev_space = false;
            }
            '\n' | '\r' | '\t' | ' ' => {
                if !prev_space {
                    out.push(' ');
                    prev_space = true;
                }
            }
            _ => {
                out.push(ch);
                prev_space = false;
            }
        }
    }
    out
}

fn render_list_item(props: Option<&Map<String, Value>>) -> Option<RenderedChunk> {
    let title = prop_non_empty(props, "title")?;
    let mut out = String::new();
    if let Some(leading) = prop_non_empty(props, "leading") {
        out.push_str(leading);
        out.push(' ');
    }
    out.push_str(title);
    if let Some(trailing) = prop_non_empty(props, "trailing") {
        out.push_str(" — ");
        out.push_str(trailing);
    }
    if let Some(subtitle) = prop_non_empty(props, "subtitle") {
        out.push_str(" (");
        out.push_str(subtitle);
        out.push(')');
    }
    Some(RenderedChunk {
        text: format!("- {out}"),
        kind: RenderedKind::Inline,
    })
}

fn render_timeline(props: Option<&Map<String, Value>>) -> Option<RenderedChunk> {
    let items = props?.get("items")?.as_array()?;
    let mut lines = Vec::new();
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(title) = obj
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let glyph = match obj.get("status").and_then(Value::as_str) {
            Some("completed") => "✓",
            Some("active") => "●",
            Some("error") => "✗",
            _ => "○",
        };
        let mut line = format!("{glyph} ");
        if let Some(time) = obj
            .get("time")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            line.push_str(&format!("[{time}] "));
        }
        line.push_str(title);
        if let Some(desc) = obj
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            line.push_str(" — ");
            line.push_str(desc);
        }
        lines.push(line);
    }
    if lines.is_empty() {
        None
    } else {
        Some(RenderedChunk {
            text: lines.join("\n"),
            kind: RenderedKind::Block,
        })
    }
}

fn render_progress(props: Option<&Map<String, Value>>) -> Option<RenderedChunk> {
    let value = props?.get("value").and_then(value_as_f64)?;
    let max = props
        .and_then(|p| p.get("max"))
        .and_then(value_as_f64)
        .filter(|&m| m.is_finite() && m > 0.0)
        .unwrap_or(100.0);
    format_progress_line(
        prop_non_empty(props, "label"),
        value,
        max,
        (max - 100.0).abs() > f64::EPSILON,
    )
}

fn render_progress_bar(props: Option<&Map<String, Value>>) -> Option<RenderedChunk> {
    let progress = props?.get("progress").and_then(value_as_f64)?;
    let total_opt = props
        .and_then(|p| p.get("total"))
        .and_then(value_as_f64)
        .filter(|&t| t.is_finite() && t > 0.0);
    let (max, show_ratio) = match total_opt {
        Some(total) => (total, (total - 100.0).abs() > f64::EPSILON),
        None if (0.0..=1.0).contains(&progress) => (1.0, false),
        None => (100.0, false),
    };
    format_progress_line(prop_non_empty(props, "label"), progress, max, show_ratio)
}

fn format_progress_line(
    label: Option<&str>,
    value: f64,
    max: f64,
    show_ratio: bool,
) -> Option<RenderedChunk> {
    if !value.is_finite() || !max.is_finite() || max <= 0.0 {
        return None;
    }
    let ratio = (value / max).clamp(0.0, 1.0);
    let pct = (ratio * 100.0).round() as u32;
    let filled = (ratio * 10.0).round() as usize;
    let bar = format!("{}{}", "█".repeat(filled), "░".repeat(10 - filled));
    let mut suffix = format!("[{bar}] {pct}%");
    if show_ratio {
        suffix.push_str(&format!(
            " ({}/{})",
            format_compact_num(value),
            format_compact_num(max)
        ));
    }
    let text = match label {
        Some(l) => format!("{l}: {suffix}"),
        None => suffix,
    };
    Some(RenderedChunk {
        text,
        kind: RenderedKind::Inline,
    })
}

fn format_compact_num(n: f64) -> String {
    if n.fract() == 0.0 {
        format!("{}", n as i64)
    } else {
        format!("{n:.1}")
    }
}

fn render_accordion(props: Option<&Map<String, Value>>) -> Option<RenderedChunk> {
    let items = props?.get("items")?.as_array()?;
    let mut blocks = Vec::new();
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let title = obj
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let content = obj
            .get("content")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        match (title, content) {
            (Some(t), Some(c)) => blocks.push(format!("### {t}\n{c}")),
            (Some(t), None) => blocks.push(format!("### {t}")),
            (None, Some(c)) => blocks.push(c.to_owned()),
            (None, None) => {}
        }
    }
    if blocks.is_empty() {
        None
    } else {
        Some(RenderedChunk {
            text: blocks.join("\n\n"),
            kind: RenderedKind::Block,
        })
    }
}

fn render_xy_chart(props: Option<&Map<String, Value>>) -> Option<RenderedChunk> {
    let data = props?.get("data")?.as_array()?;
    let x_key = prop_non_empty(props, "xKey")?;
    let series = props?.get("series")?.as_array()?;
    if data.is_empty() || series.is_empty() {
        return prop_non_empty(props, "title").map(|t| RenderedChunk {
            text: format!("[{t}]"),
            kind: RenderedKind::Inline,
        });
    }
    let mut columns = vec![Value::Object({
        let mut m = Map::new();
        m.insert("key".into(), Value::String(x_key.to_owned()));
        m.insert("header".into(), Value::String(x_key.to_owned()));
        m
    })];
    for s in series {
        if let Some(obj) = s.as_object()
            && let Some(key) = obj.get("key").and_then(Value::as_str)
        {
            let header = obj
                .get("label")
                .and_then(Value::as_str)
                .unwrap_or(key)
                .to_owned();
            let mut m = Map::new();
            m.insert("key".into(), Value::String(key.to_owned()));
            m.insert("header".into(), Value::String(header));
            columns.push(Value::Object(m));
        }
    }
    let truncated = data.len().saturating_sub(MAX_CHART_ROWS);
    let mut table_props = Map::new();
    table_props.insert("columns".into(), Value::Array(columns));
    table_props.insert(
        "rows".into(),
        Value::Array(data.iter().take(MAX_CHART_ROWS).cloned().collect()),
    );
    if let Some(title) = prop_non_empty(props, "title") {
        table_props.insert("caption".into(), Value::String(format!("[{title}]")));
    }
    let mut chunk = render_table(Some(&table_props))?;
    if truncated > 0 {
        chunk.text.push_str(&format!("\n... (+{truncated} more)"));
    }
    Some(chunk)
}

fn render_bar_chart(props: Option<&Map<String, Value>>) -> Option<RenderedChunk> {
    if props.and_then(|p| p.get("xKey")).is_some() && props.and_then(|p| p.get("series")).is_some()
    {
        return render_xy_chart(props);
    }
    let data = props?.get("data")?.as_array()?;
    let mut lines = Vec::new();
    if let Some(title) = prop_non_empty(props, "title") {
        lines.push(format!("[{title}]"));
    }
    for row in data.iter().take(MAX_CHART_ROWS) {
        if let Some(obj) = row.as_object() {
            let label = obj
                .get("label")
                .map(value_to_inline_string)
                .unwrap_or_default();
            let val = obj
                .get("value")
                .map(value_to_inline_string)
                .unwrap_or_default();
            if !label.is_empty() || !val.is_empty() {
                lines.push(format!("- {label}: {val}"));
            }
        }
    }
    if data.len() > MAX_CHART_ROWS {
        lines.push(format!("... (+{} more)", data.len() - MAX_CHART_ROWS));
    }
    if lines.is_empty() {
        None
    } else {
        Some(RenderedChunk {
            text: lines.join("\n"),
            kind: RenderedKind::Block,
        })
    }
}

fn render_pie_chart(props: Option<&Map<String, Value>>) -> Option<RenderedChunk> {
    let data = props?.get("data")?.as_array()?;
    let total: f64 = data
        .iter()
        .filter_map(|row| row.as_object()?.get("value").and_then(value_as_f64))
        .filter(|&v| v.is_finite() && v > 0.0)
        .sum();
    let mut lines = Vec::new();
    if let Some(title) = prop_non_empty(props, "title") {
        lines.push(format!("[{title}]"));
    }
    for row in data.iter().take(MAX_CHART_ROWS) {
        if let Some(obj) = row.as_object() {
            let label = obj
                .get("label")
                .map(value_to_inline_string)
                .unwrap_or_default();
            let raw_val = obj
                .get("value")
                .map(value_to_inline_string)
                .unwrap_or_default();
            if total > 0.0
                && let Some(num) = obj.get("value").and_then(value_as_f64)
                && num.is_finite()
            {
                let pct = (num / total * 100.0).round() as i64;
                lines.push(format!("- {label}: {raw_val} ({pct}%)"));
            } else if !label.is_empty() || !raw_val.is_empty() {
                lines.push(format!("- {label}: {raw_val}"));
            }
        }
    }
    if lines.is_empty() {
        None
    } else {
        Some(RenderedChunk {
            text: lines.join("\n"),
            kind: RenderedKind::Block,
        })
    }
}

fn render_scatter_chart(props: Option<&Map<String, Value>>) -> Option<RenderedChunk> {
    let data = props?.get("data")?.as_array()?;
    let x_key = prop_non_empty(props, "xKey")?;
    let y_key = prop_non_empty(props, "yKey")?;
    let mut columns = Vec::new();
    if let Some(label_key) = prop_non_empty(props, "labelKey") {
        columns.push(Value::String(label_key.to_owned()));
    }
    columns.push(Value::String(x_key.to_owned()));
    columns.push(Value::String(y_key.to_owned()));
    let mut table_props = Map::new();
    table_props.insert("columns".into(), Value::Array(columns));
    table_props.insert(
        "rows".into(),
        Value::Array(data.iter().take(MAX_CHART_ROWS).cloned().collect()),
    );
    if let Some(title) = prop_non_empty(props, "title") {
        table_props.insert("caption".into(), Value::String(format!("[{title}]")));
    }
    render_table(Some(&table_props))
}

fn render_heatmap(props: Option<&Map<String, Value>>) -> Option<RenderedChunk> {
    let x_labels = props?.get("xLabels")?.as_array()?;
    let y_labels = props?.get("yLabels")?.as_array()?;
    let values = props?.get("values")?.as_array()?;
    let mut columns = vec![Value::String(String::new())];
    columns.extend(x_labels.iter().cloned());
    let mut rows = Vec::new();
    for (idx, row_vals) in values.iter().take(MAX_CHART_ROWS).enumerate() {
        let mut cells = vec![y_labels.get(idx).cloned().unwrap_or(Value::Null)];
        if let Some(arr) = row_vals.as_array() {
            cells.extend(arr.iter().cloned());
        }
        rows.push(Value::Array(cells));
    }
    let mut table_props = Map::new();
    table_props.insert("columns".into(), Value::Array(columns));
    table_props.insert("rows".into(), Value::Array(rows));
    if let Some(title) = prop_non_empty(props, "title") {
        table_props.insert("caption".into(), Value::String(format!("[{title}]")));
    }
    render_table(Some(&table_props))
}

fn render_sparkline(props: Option<&Map<String, Value>>) -> Option<RenderedChunk> {
    let data = props?.get("data")?.as_array()?;
    let nums: Vec<f64> = data
        .iter()
        .filter_map(value_as_f64)
        .filter(|n| n.is_finite())
        .collect();
    if nums.is_empty() {
        return None;
    }
    let summary = if nums.len() <= 8 {
        nums.iter()
            .map(|&n| format_compact_num(n))
            .collect::<Vec<_>>()
            .join(", ")
    } else {
        let min = nums.iter().copied().reduce(f64::min).unwrap_or(0.0);
        let max = nums.iter().copied().reduce(f64::max).unwrap_or(0.0);
        let last = nums.last().copied().unwrap_or(0.0);
        format!(
            "{}–{} (latest: {})",
            format_compact_num(min),
            format_compact_num(max),
            format_compact_num(last)
        )
    };
    let text = match prop_non_empty(props, "label") {
        Some(label) => format!("- {label}: {summary}"),
        None => summary,
    };
    Some(RenderedChunk {
        text,
        kind: RenderedKind::Inline,
    })
}

fn render_link(props: Option<&Map<String, Value>>) -> Option<RenderedChunk> {
    let label = prop_non_empty(props, "label");
    let href = prop_non_empty(props, "href");
    let text = match (label, href) {
        (Some(l), Some(h)) if l == h => l.to_owned(),
        (Some(l), Some(h)) => format!("{l} ({h})"),
        (Some(l), None) => l.to_owned(),
        (None, Some(h)) => h.to_owned(),
        (None, None) => return None,
    };
    Some(RenderedChunk {
        text,
        kind: RenderedKind::Inline,
    })
}

fn render_form_field(props: Option<&Map<String, Value>>) -> Option<RenderedChunk> {
    let label = prop_non_empty(props, "label")?;
    let val = props
        .and_then(|p| p.get("value").or_else(|| p.get("checked")))
        .map(value_to_inline_string)
        .filter(|s| !s.trim().is_empty());
    let v = val?;
    let text = format!("- {label}: {v}");
    Some(RenderedChunk {
        text,
        kind: RenderedKind::Inline,
    })
}

fn resolve_repeat_items(repeat: &Value, ctx: EvalContext<'_, '_>) -> Vec<Value> {
    let target = match repeat {
        Value::Object(map) => map.get("statePath").unwrap_or(repeat),
        other => other,
    };
    match target {
        Value::String(path) => resolve_repeat_path_str(path, ctx),
        Value::Array(arr) => arr.iter().take(MAX_REPEAT_ITEMS).cloned().collect(),
        Value::Object(_) => match ctx.resolve_value(target, 0) {
            Value::Array(arr) => arr.into_iter().take(MAX_REPEAT_ITEMS).collect(),
            Value::String(path) => resolve_repeat_path_str(&path, ctx),
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

fn resolve_repeat_path_str(path: &str, ctx: EvalContext<'_, '_>) -> Vec<Value> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        if let Some(Value::Array(arr)) = ctx.repeat_item {
            return arr.iter().take(MAX_REPEAT_ITEMS).cloned().collect();
        }
        if let Value::Array(arr) = ctx.state {
            return arr.iter().take(MAX_REPEAT_ITEMS).cloned().collect();
        }
        return Vec::new();
    }
    let looked_up = if trimmed.starts_with('/') {
        ctx.resolve_state(trimmed)
    } else {
        ctx.resolve_item(trimmed)
            .or_else(|| ctx.resolve_state(trimmed))
    };
    looked_up
        .and_then(Value::as_array)
        .map(|arr| arr.iter().take(MAX_REPEAT_ITEMS).cloned().collect())
        .unwrap_or_default()
}

fn extract_string_list(value: Option<&Value>) -> Vec<&str> {
    match value {
        Some(Value::Array(arr)) => arr.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    }
}

fn prop_str<'a>(props: Option<&'a Map<String, Value>>, key: &str) -> Option<&'a str> {
    props?.get(key)?.as_str()
}

fn prop_non_empty<'a>(props: Option<&'a Map<String, Value>>, key: &str) -> Option<&'a str> {
    prop_str(props, key)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn prop_bool(props: Option<&Map<String, Value>>, key: &str) -> Option<bool> {
    props?.get(key)?.as_bool()
}

fn prop_scalar(props: Option<&Map<String, Value>>, key: &str) -> Option<String> {
    let val = props?.get(key)?;
    let s = value_to_inline_string(val);
    let trimmed = s.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_spec_markdown_and_other_fences_are_preserved_verbatim() {
        let input = concat!(
            "Plain intro with `spec` inline code.\n\n",
            "```json\n",
            "{\"op\":\"add\",\"path\":\"/root\",\"value\":\"main\"}\n",
            "```\n\n",
            "```ts\n",
            "const spec = 'hello';\n",
            "```\n\n",
            "````markdown\n",
            "```spec\n",
            "{\"op\":\"add\",\"path\":\"/root\",\"value\":\"nested\"}\n",
            "```\n",
            "````\n"
        );
        let out = format_channel_text(input);
        assert_eq!(out, input);
        assert!(matches!(out, Cow::Borrowed(_)));
    }

    #[test]
    fn composite_dashboard_grid_card_statusline_metric_table_renders_cleanly() {
        let input = r#"早安，这是今天的集群巡检面板：

```spec
{"op":"add","path":"/root","value":"dash"}
{"op":"add","path":"/elements/dash","value":{"type":"Stack","props":{"direction":"vertical","gap":"md"},"children":["header","kpi-grid","status-card","svc-table-card"]}}
{"op":"add","path":"/elements/header","value":{"type":"Heading","props":{"text":"MakaBaka 集群状态总览","level":"h2"},"children":[]}}
{"op":"add","path":"/elements/kpi-grid","value":{"type":"Grid","props":{"columns":3},"children":["m1","m2","m3"]}}
{"op":"add","path":"/elements/m1","value":{"type":"Metric","props":{"label":"活跃会话","value":128,"change":"+12%","trend":"up"},"children":[]}}
{"op":"add","path":"/elements/m2","value":{"type":"Metric","props":{"label":"P95 延迟","value":"42 ms","change":"-8%","trend":"down","caption":"过去 1 小时"},"children":[]}}
{"op":"add","path":"/elements/m3","value":{"type":"Metric","props":{"label":"错误率","value":"0.04%","trend":"neutral"},"children":[]}}
{"op":"add","path":"/elements/status-card","value":{"type":"Card","props":{"title":"核心服务健康度","description":"最近一次探测 09:30"},"children":["s1","s2","s3"]}}
{"op":"add","path":"/elements/s1","value":{"type":"StatusLine","props":{"label":"API Gateway","status":"success","detail":"正常 (18 ms)"},"children":[]}}
{"op":"add","path":"/elements/s2","value":{"type":"StatusLine","props":{"label":"Worker Pool","status":"warning","detail":"队列偏高 (42 pending)"},"children":[]}}
{"op":"add","path":"/elements/s3","value":{"type":"StatusLine","props":{"label":"Webhook Relay","status":"error","detail":"连接超时"},"children":[]}}
{"op":"add","path":"/elements/svc-table-card","value":{"type":"Card","props":{"title":"节点明细"},"children":["svc-table"]}}
{"op":"add","path":"/elements/svc-table","value":{"type":"Table","props":{"columns":[{"key":"service","header":"服务"},{"key":"status","header":"状态"},{"key":"latency","header":"延迟"}],"rows":[{"service":"api-gateway","status":"Healthy","latency":"18 ms"},{"service":"worker-pool","status":"Degraded","latency":"84 ms"}]},"children":[]}}
```

需要我自动重启 Webhook Relay 吗？"#;

        let out = format_channel_text(input);
        assert!(
            out.starts_with("早安，这是今天的集群巡检面板：\n\n"),
            "{out}"
        );
        assert!(
            out.ends_with("\n\n需要我自动重启 Webhook Relay 吗？"),
            "{out}"
        );
        assert!(!out.contains("\"op\""), "must not leak raw JSONL: {out}");
        assert!(!out.contains("```spec"), "{out}");
        assert!(out.contains("## MakaBaka 集群状态总览"), "{out}");
        assert!(out.contains("- 活跃会话: 128 (+12% ↑)"), "{out}");
        assert!(
            out.contains("- P95 延迟: 42 ms (-8% ↓) — 过去 1 小时"),
            "{out}"
        );
        assert!(out.contains("- 错误率: 0.04% (→)"), "{out}");
        assert!(
            out.contains("[核心服务健康度]\n最近一次探测 09:30"),
            "{out}"
        );
        assert!(out.contains("✓ API Gateway: 正常 (18 ms)"), "{out}");
        assert!(
            out.contains("⚠ Worker Pool: 队列偏高 (42 pending)"),
            "{out}"
        );
        assert!(out.contains("✗ Webhook Relay: 连接超时"), "{out}");
        assert!(out.contains("[节点明细]"), "{out}");
        assert!(
            out.contains("| 服务 | 状态 | 延迟 |\n| --- | --- | --- |\n| api-gateway | Healthy | 18 ms |\n| worker-pool | Degraded | 84 ms |"),
            "{out}"
        );
    }

    #[test]
    fn covers_all_core_components_and_tabs_expansion() {
        let input = r#"```spec
{"op":"add","path":"/root","value":"root"}
{"op":"add","path":"/elements/root","value":{"type":"Stack","children":["h1","txt","code_txt","md","badges","kv","single_kv","list_ord","list_items","callout","alert","prog1","prog2","prog3","tabs","div"]}}
{"op":"add","path":"/elements/h1","value":{"type":"Heading","props":{"text":"Release Report","level":"h1"}}}
{"op":"add","path":"/elements/txt","value":{"type":"Text","props":{"text":"All checks completed."}}}
{"op":"add","path":"/elements/code_txt","value":{"type":"Text","props":{"text":"v2.4.0","variant":"code"}}}
{"op":"add","path":"/elements/md","value":{"type":"Markdown","props":{"content":"**Summary**: ready for canary."}}}
{"op":"add","path":"/elements/badges","value":{"type":"Stack","props":{"direction":"horizontal"},"children":["b1","b2"]}}
{"op":"add","path":"/elements/b1","value":{"type":"Badge","props":{"text":"Healthy","variant":"success"}}}
{"op":"add","path":"/elements/b2","value":{"type":"Badge","props":{"text":"US-East","variant":"info"}}}
{"op":"add","path":"/elements/kv","value":{"type":"KeyValue","props":{"items":[{"key":"Region","value":"ap-northeast-1"},{"key":"Replicas","value":3}]}}}
{"op":"add","path":"/elements/single_kv","value":{"type":"KeyValue","props":{"label":"Owner","value":"platform"}}}
{"op":"add","path":"/elements/list_ord","value":{"type":"List","props":{"ordered":true,"items":["Verify schema","Run tests"]}}}
{"op":"add","path":"/elements/list_items","value":{"type":"List","children":["li1","li2"]}}
{"op":"add","path":"/elements/li1","value":{"type":"ListItem","props":{"leading":"*","title":"api-gateway","subtitle":"3 instances","trailing":"99.98%"}}}
{"op":"add","path":"/elements/li2","value":{"type":"ListItem","props":{"title":"worker-pool","trailing":"99.40%"}}}
{"op":"add","path":"/elements/callout","value":{"type":"Callout","props":{"type":"tip","title":"Hint","content":"Monitor p99 after rollout."}}}
{"op":"add","path":"/elements/alert","value":{"type":"Alert","props":{"type":"warning","title":"Quota warning","description":"85% of monthly budget used."}}}
{"op":"add","path":"/elements/prog1","value":{"type":"Progress","props":{"label":"Migration","value":72,"max":100}}}
{"op":"add","path":"/elements/prog2","value":{"type":"ProgressBar","props":{"label":"Indexing","progress":0.5}}}
{"op":"add","path":"/elements/prog3","value":{"type":"ProgressBar","props":{"label":"Shards","progress":3,"total":4}}}
{"op":"add","path":"/elements/tabs","value":{"type":"Tabs","props":{"value":{"$bindState":"/tab"},"tabs":[{"label":"Overview","value":"overview","content":"Inline overview note."},{"label":"Metrics","value":"metrics"},{"label":"Slot Tab","value":"slotted"}]},"children":["tc_metrics","tc_extra"],"slots":{"slotted":["slot_text"]}}}
{"op":"add","path":"/elements/tc_metrics","value":{"type":"TabContent","props":{"value":"metrics"},"children":["m_tab"]}}
{"op":"add","path":"/elements/m_tab","value":{"type":"Text","props":{"text":"Latency 18ms"}}}
{"op":"add","path":"/elements/slot_text","value":{"type":"Text","props":{"text":"Slotted panel body"}}}
{"op":"add","path":"/elements/tc_extra","value":{"type":"TabContent","props":{"value":"extra"},"children":["extra_text"]}}
{"op":"add","path":"/elements/extra_text","value":{"type":"Text","props":{"text":"Extra panel body"}}}
{"op":"add","path":"/elements/div","value":{"type":"Divider","props":{"title":"End"}}}
{"op":"add","path":"/state/tab","value":"overview"}
```"#;

        let out = format_channel_text(input);
        assert!(out.contains("# Release Report"), "{out}");
        assert!(out.contains("All checks completed."), "{out}");
        assert!(out.contains("`v2.4.0`"), "{out}");
        assert!(out.contains("**Summary**: ready for canary."), "{out}");
        assert!(out.contains("[Healthy] · [US-East]"), "{out}");
        assert!(
            out.contains("- Region: ap-northeast-1\n- Replicas: 3"),
            "{out}"
        );
        assert!(out.contains("- Owner: platform"), "{out}");
        assert!(out.contains("1. Verify schema\n2. Run tests"), "{out}");
        assert!(
            out.contains("- * api-gateway — 99.98% (3 instances)\n- worker-pool — 99.40%"),
            "{out}"
        );
        assert!(
            out.contains("[Tip] Hint: Monitor p99 after rollout."),
            "{out}"
        );
        assert!(
            out.contains("[Warning] Quota warning: 85% of monthly budget used."),
            "{out}"
        );
        assert!(out.contains("Migration: [███████░░░] 72%"), "{out}");
        assert!(out.contains("Indexing: [█████░░░░░] 50%"), "{out}");
        assert!(out.contains("Shards: [████████░░] 75% (3/4)"), "{out}");
        let idx_overview = out.find("### Overview\nInline overview note.").expect(&out);
        let idx_metrics = out.find("### Metrics\nLatency 18ms").expect(&out);
        let idx_slotted = out.find("### Slot Tab\nSlotted panel body").expect(&out);
        let idx_extra = out.find("### extra\nExtra panel body").expect(&out);
        assert!(idx_overview < idx_metrics && idx_metrics < idx_slotted && idx_slotted < idx_extra);
        assert!(out.contains("--- End ---"), "{out}");
    }

    #[test]
    fn evaluates_state_repeat_item_index_template_and_cond() {
        let input = r##"~~~spec
{"op":"add","path":"/root","value":"card"}
{"op":"add","path":"/elements/card","value":{"type":"Card","props":{"title":{"$template":"Sprint ${/sprint} (${/env})"}},"children":["summary","tasks"]}}
{"op":"add","path":"/elements/summary","value":{"type":"Text","props":{"text":{"$cond":{"$state":"/healthy","eq":true},"$then":"All green","$else":"Needs attention"}}}}
{"op":"add","path":"/elements/tasks","value":{"type":"List","props":{"ordered":true},"repeat":{"statePath":"/tasks","key":"id"},"children":["task-row"]}}
{"op":"add","path":"/elements/task-row","value":{"type":"ListItem","props":{"title":{"$item":"title"},"trailing":{"$template":"#${$index} · ${$item/owner}"}}}}
{"op":"add","path":"/state/sprint","value":42}
{"op":"add","path":"/state/env","value":"prod"}
{"op":"add","path":"/state/healthy","value":true}
{"op":"add","path":"/state/tasks","value":[{"id":"a","title":"Ship fallback","owner":"alice"},{"id":"b","title":"Run CI","owner":"bob"}]}
~~~"##;

        let out = format_channel_text(input);
        assert!(out.contains("[Sprint 42 (prod)]"), "{out}");
        assert!(out.contains("All green"), "{out}");
        assert!(out.contains("1. Ship fallback — #0 · alice"), "{out}");
        assert!(out.contains("2. Run CI — #1 · bob"), "{out}");
    }

    #[test]
    fn handles_rfc6902_ops_and_whole_json_spec() {
        let patch_spec = r#"```spec
{"op":"add","path":"/root","value":"card"}
{"op":"add","path":"/elements/card","value":{"type":"Card","props":{"title":"Draft"},"children":["t1","t2"]}}
{"op":"add","path":"/elements/t1","value":{"type":"Text","props":{"text":"First"}}}
{"op":"add","path":"/elements/t2","value":{"type":"Text","props":{"text":"Temp"}}}
{"op":"replace","path":"/elements/card/props/title","value":"Final Title"}
{"op":"remove","path":"/elements/card/children/1"}
{"op":"add","path":"/elements/t3","value":{"type":"Text","props":{"text":"Appended"}}}
{"op":"add","path":"/elements/card/children/-","value":"t3"}
{"op":"add","path":"/state/a~1b","value":"escaped-slash"}
{"op":"add","path":"/elements/t4","value":{"type":"Text","props":{"text":{"$state":"/a~1b"}}}}
{"op":"add","path":"/elements/card/children/0","value":"t4"}
```"#;
        let out = format_channel_text(patch_spec);
        assert!(out.contains("[Final Title]"), "{out}");
        assert!(!out.contains("Draft"), "{out}");
        assert!(!out.contains("Temp"), "{out}");
        let i_t4 = out.find("escaped-slash").expect(&out);
        let i_t1 = out.find("First").expect(&out);
        let i_t3 = out.find("Appended").expect(&out);
        assert!(i_t4 < i_t1 && i_t1 < i_t3, "{out}");

        let whole_json = r#"```spec
{
  "root": "m",
  "elements": {
    "m": { "type": "Metric", "props": { "label": "RPS", "value": 900 } }
  }
}
```"#;
        assert_eq!(format_channel_text(whole_json), "- RPS: 900");
    }

    #[test]
    fn malformed_truncated_and_cyclic_specs_never_panic_or_leak_jsonl() {
        let partial = concat!(
            "Status:\n```spec\n",
            "{\"op\":\"add\",\"path\":\"/root\",\"value\":\"s\"}\n",
            "not valid json at all\n",
            "{\"op\":\"add\",\"path\":\"/elements/s\",\"value\":{\"type\":\"StatusLine\",\"props\":{\"label\":\"Build\",\"status\":\"success\",\"detail\":\"OK\"}}}\n",
            "{\"op\":\"add\",\"path\":\"/elements/broken\",\"val"
        );
        let partial_out = format_channel_text(partial);
        assert!(partial_out.contains("✓ Build: OK"), "{partial_out}");
        assert!(!partial_out.contains("\"op\""), "{partial_out}");

        let broken = concat!(
            "```spec\n",
            "{\"op\":\"add\",\"path\":\"/elements/orphan\",\"value\":{\"type\":\"Text\",\"props\":{\"text\":\"x\"}}}\n",
            "{broken json\n",
            "```"
        );
        let broken_out = format_channel_text(broken);
        assert_eq!(broken_out, FALLBACK_NOTICE);
        assert!(!broken_out.contains("\"op\""), "{broken_out}");

        let cyclic = r#"```spec
{"op":"add","path":"/root","value":"a"}
{"op":"add","path":"/elements/a","value":{"type":"Card","props":{"title":"Loop Root"},"children":["b","a"]}}
{"op":"add","path":"/elements/b","value":{"type":"Stack","children":["a","leaf"]}}
{"op":"add","path":"/elements/leaf","value":{"type":"Text","props":{"text":"Still reachable"}}}
```"#;
        let cyclic_out = format_channel_text(cyclic);
        assert!(cyclic_out.contains("[Loop Root]"), "{cyclic_out}");
        assert!(cyclic_out.contains("Still reachable"), "{cyclic_out}");

        let mut dag =
            String::from("```spec\n{\"op\":\"add\",\"path\":\"/root\",\"value\":\"n0\"}\n");
        for i in 0..25 {
            dag.push_str(&format!(
                "{{\"op\":\"add\",\"path\":\"/elements/n{i}\",\"value\":{{\"type\":\"Stack\",\"children\":[\"n{next}\",\"n{next}\"]}}}}\n",
                next = i + 1
            ));
        }
        dag.push_str(
            "{\"op\":\"add\",\"path\":\"/elements/n25\",\"value\":{\"type\":\"Text\",\"props\":{\"text\":\"leaf\"}}}\n```",
        );
        let dag_out = format_channel_text(&dag);
        assert!(!dag_out.is_empty());
        assert!(dag_out.len() < 50_000, "output must stay bounded");
    }

    #[test]
    fn table_supports_2d_array_rows_and_escapes_pipes_and_newlines() {
        let input = r#"```spec
{"op":"add","path":"/root","value":"t"}
{"op":"add","path":"/elements/t","value":{"type":"Table","props":{"caption":"Endpoints","columns":["Route","Note"],"rows":[["/v1|v2","line1\nline2"]]}}}
```"#;
        let out = format_channel_text(input);
        assert_eq!(
            out,
            "Endpoints\n| Route | Note |\n| --- | --- |\n| /v1\\|v2 | line1 line2 |"
        );
    }

    #[test]
    fn multiple_spec_blocks_isolate_state_and_support_crlf_and_indent() {
        let input = concat!(
            "First:\r\n  ```spec\r\n",
            "  {\"op\":\"add\",\"path\":\"/root\",\"value\":\"t\"}\r\n",
            "  {\"op\":\"add\",\"path\":\"/elements/t\",\"value\":{\"type\":\"Text\",\"props\":{\"text\":{\"$state\":\"/label\"}}}}\r\n",
            "  {\"op\":\"add\",\"path\":\"/state/label\",\"value\":\"Block One\"}\r\n",
            "  ```\r\n\r\n",
            "Second:\r\n```spec\r\n",
            "{\"op\":\"add\",\"path\":\"/root\",\"value\":\"t\"}\r\n",
            "{\"op\":\"add\",\"path\":\"/elements/t\",\"value\":{\"type\":\"Text\",\"props\":{\"text\":{\"$template\":\"Val=${/label}\"}}}}\r\n",
            "```"
        );
        let out = format_channel_text(input);
        assert!(
            out.contains("First:\r\nBlock One\r\n\r\nSecond:\r\nVal="),
            "{out:?}"
        );
        assert!(
            !out.contains("Val=Block One"),
            "state must not leak across blocks: {out}"
        );
    }

    #[test]
    fn repeat_on_card_preserves_title_and_visible_filtering_renumbers_ordered_list() {
        let input = r#"```spec
{"op":"add","path":"/root","value":"stack"}
{"op":"add","path":"/elements/stack","value":{"type":"Stack","children":["card","list"]}}
{"op":"add","path":"/elements/card","value":{"type":"Card","props":{"title":"Active Alerts"},"repeat":{"statePath":"/alerts"},"children":["alert_row"]}}
{"op":"add","path":"/elements/alert_row","value":{"type":"StatusLine","props":{"label":{"$item":"name"},"status":"warning"}}}
{"op":"add","path":"/elements/list","value":{"type":"List","props":{"ordered":true},"repeat":{"statePath":"/tasks"},"visible":{"$item":"open","eq":true},"children":["task_txt"]}}
{"op":"add","path":"/elements/task_txt","value":{"type":"Text","props":{"text":{"$item":"title"}}}}
{"op":"add","path":"/state/alerts","value":[{"name":"CPU"},{"name":"Disk"}]}
{"op":"add","path":"/state/tasks","value":[{"title":"Closed","open":false},{"title":"Open A","open":true},{"title":"Open B","open":true}]}
```"#;
        let out = format_channel_text(input);
        assert!(out.contains("[Active Alerts]\n⚠ CPU\n⚠ Disk"), "{out}");
        assert!(out.contains("1. Open A\n2. Open B"), "{out}");
        assert!(!out.contains("Closed"), "{out}");
    }

    #[test]
    fn charts_timeline_accordion_collapsible_dialog_and_computed_render_cleanly() {
        let input = r#"```spec
{"op":"add","path":"/root","value":"root"}
{"op":"add","path":"/elements/root","value":{"type":"Stack","children":["pie","line","spark","tl","acc","col","closed_dlg","open_dlg","total_metric"]}}
{"op":"add","path":"/elements/pie","value":{"type":"PieChart","props":{"title":"Traffic Mix","data":[{"label":"Desktop","value":65},{"label":"Mobile","value":35}]}}}
{"op":"add","path":"/elements/line","value":{"type":"LineChart","props":{"title":"RPS","xKey":"t","series":[{"key":"v","label":"Req/s"}],"data":[{"t":"T1","v":120},{"t":"T2","v":240}]}}}
{"op":"add","path":"/elements/spark","value":{"type":"Sparkline","props":{"label":"Trend","data":[10,20,30]}}}
{"op":"add","path":"/elements/tl","value":{"type":"Timeline","props":{"items":[{"title":"Built","time":"10:01","status":"completed"},{"title":"Rolling out","time":"10:05","status":"active","description":"25%"}]}}}
{"op":"add","path":"/elements/acc","value":{"type":"Accordion","props":{"items":[{"title":"Cause","content":"Pool full"}]}}}
{"op":"add","path":"/elements/col","value":{"type":"Collapsible","props":{"title":"Details"},"children":["col_txt"]}}
{"op":"add","path":"/elements/col_txt","value":{"type":"Text","props":{"text":"Expanded detail"}}}
{"op":"add","path":"/elements/closed_dlg","value":{"type":"Dialog","props":{"title":"Hidden Modal","openPath":"/closed"},"children":["dlg_hidden"]}}
{"op":"add","path":"/elements/dlg_hidden","value":{"type":"Text","props":{"text":"Should not render"}}}
{"op":"add","path":"/elements/open_dlg","value":{"type":"Dialog","props":{"title":"Open Modal","openPath":"/open"},"children":["dlg_shown"]}}
{"op":"add","path":"/elements/dlg_shown","value":{"type":"Text","props":{"text":"Visible modal body"}}}
{"op":"add","path":"/elements/total_metric","value":{"type":"Metric","props":{"label":"Total","value":{"$computed":"sum","args":{"values":{"$state":"/nums"}}}}}}
{"op":"add","path":"/state/closed","value":false}
{"op":"add","path":"/state/open","value":true}
{"op":"add","path":"/state/nums","value":[10,20,30]}
```"#;
        let out = format_channel_text(input);
        assert!(
            out.contains("[Traffic Mix]\n- Desktop: 65 (65%)\n- Mobile: 35 (35%)"),
            "{out}"
        );
        assert!(
            out.contains("[RPS]\n| t | Req/s |\n| --- | --- |\n| T1 | 120 |\n| T2 | 240 |"),
            "{out}"
        );
        assert!(out.contains("- Trend: 10, 20, 30"), "{out}");
        assert!(
            out.contains("✓ [10:01] Built\n● [10:05] Rolling out — 25%"),
            "{out}"
        );
        assert!(out.contains("### Cause\nPool full"), "{out}");
        assert!(out.contains("### Details\nExpanded detail"), "{out}");
        assert!(!out.contains("Hidden Modal"), "{out}");
        assert!(!out.contains("Should not render"), "{out}");
        assert!(out.contains("[Open Modal]\nVisible modal body"), "{out}");
        assert!(out.contains("- Total: 60"), "{out}");
    }

    #[test]
    fn callout_and_alert_with_same_tag_title_and_empty_body_never_panic_or_duplicate() {
        let input = r#"```spec
{"op":"add","path":"/root","value":"root"}
{"op":"add","path":"/elements/root","value":{"type":"Stack","children":["c1","a1","a2","t1"]}}
{"op":"add","path":"/elements/c1","value":{"type":"Callout","props":{"type":"tip","title":"Tip","content":""}}}
{"op":"add","path":"/elements/a1","value":{"type":"Alert","props":{"type":"warning","title":"Warning","description":""}}}
{"op":"add","path":"/elements/a2","value":{"type":"Alert","props":{"type":"warning","title":"Warning","description":"Disk 92% full"}}}
{"op":"add","path":"/elements/t1","value":{"type":"Text","props":{"text":"Still rendered"}}}
```"#;
        let out = format_channel_text(input);
        assert!(out.contains("[Warning] Disk 92% full"), "{out}");
        assert!(!out.contains("[Warning] Warning:"), "{out}");
        assert!(out.contains("Still rendered"), "{out}");

        // Callout alone with matching tag title and empty content falls back cleanly without panicking.
        let solo_callout = r#"```spec
{"op":"add","path":"/root","value":"c"}
{"op":"add","path":"/elements/c","value":{"type":"Callout","props":{"type":"tip","title":"Tip"}}}
```"#;
        assert_eq!(format_channel_text(solo_callout), FALLBACK_NOTICE);
    }

    #[test]
    fn copy_patch_blocks_ancestor_self_copy_exponential_oom_and_elements_cap_bypass() {
        // 1. Ancestor-into-descendant copy and exponential doubling chain are rejected cleanly.
        let mut bomb = String::from("```spec\n");
        bomb.push_str(r#"{"op":"add","path":"/root","value":"t"}"#);
        bomb.push('\n');
        bomb.push_str(
            r#"{"op":"add","path":"/elements/t","value":{"type":"Text","props":{"text":"safe"}}}"#,
        );
        bomb.push('\n');
        bomb.push_str(
            r#"{"op":"add","path":"/state/a","value":{"x":"0123456789abcdef0123456789abcdef"}}"#,
        );
        bomb.push('\n');
        bomb.push_str(r#"{"op":"copy","from":"/state/a","path":"/state/a/child"}"#);
        bomb.push('\n');
        for i in 0..30 {
            bomb.push_str(&format!(
                r#"{{"op":"copy","from":"/state/a","path":"/state/b{i}"}}"#
            ));
            bomb.push('\n');
            bomb.push_str(&format!(
                r#"{{"op":"add","path":"/state/a","value":{{"l":{{"$state":"/b{i}"}},"r":{{"$state":"/b{i}"}}}}}}"#
            ));
            bomb.push('\n');
            bomb.push_str(&format!(
                r#"{{"op":"copy","from":"/state/b{i}","path":"/state/a/l"}}"#
            ));
            bomb.push('\n');
            bomb.push_str(&format!(
                r#"{{"op":"copy","from":"/state/b{i}","path":"/state/a/r"}}"#
            ));
            bomb.push('\n');
        }
        bomb.push_str("```");
        assert_eq!(format_channel_text(&bomb), "safe");

        // 2. copy and move into /elements/<new> enforce MAX_SPEC_ELEMENTS.
        let mut doc = Value::Object(Map::new());
        let mut budget = PatchBudget {
            remaining_nodes: 100_000,
            remaining_bytes: 10 * 1024 * 1024,
        };
        let stub = serde_json::json!({"type": "Text", "props": {"text": "x"}});
        for i in 0..MAX_SPEC_ELEMENTS {
            assert!(apply_patch(
                &mut doc,
                "add",
                &format!("/elements/e{i}"),
                Some(&stub),
                None,
                &mut budget,
            ));
        }
        assert!(!apply_patch(
            &mut doc,
            "copy",
            "/elements/overflow_copy",
            None,
            Some("/elements/e0"),
            &mut budget,
        ));
        assert!(apply_patch(
            &mut doc,
            "add",
            "/state/extra",
            Some(&stub),
            None,
            &mut budget,
        ));
        assert!(!apply_patch(
            &mut doc,
            "move",
            "/elements/overflow_move",
            None,
            Some("/state/extra"),
            &mut budget,
        ));
        assert_eq!(
            doc.get("elements").and_then(Value::as_object).map(Map::len),
            Some(MAX_SPEC_ELEMENTS)
        );
    }

    #[test]
    fn nested_repeat_dynamic_state_path_dynamic_list_ordered_tab_repeat_and_object_scalars() {
        let input = r#"```spec
{"op":"add","path":"/root","value":"root"}
{"op":"add","path":"/elements/root","value":{"type":"Stack","children":["groups","matrix","tabs","tbl"]}}
{"op":"add","path":"/elements/groups","value":{"type":"Stack","repeat":{"statePath":"/groups"},"children":["group_card"]}}
{"op":"add","path":"/elements/group_card","value":{"type":"Card","props":{"title":{"$item":"name"}},"children":["sub_list"]}}
{"op":"add","path":"/elements/sub_list","value":{"type":"List","props":{"ordered":{"$state":"/useOrdered"}},"repeat":{"statePath":{"$item":"subItems"}},"children":["sub_item"]}}
{"op":"add","path":"/elements/sub_item","value":{"type":"Text","props":{"text":{"$item":"label"}}}}
{"op":"add","path":"/elements/matrix","value":{"type":"Stack","repeat":{"statePath":"/matrix"},"children":["row_stack"]}}
{"op":"add","path":"/elements/row_stack","value":{"type":"Stack","repeat":{"statePath":""},"children":["cell_txt"]}}
{"op":"add","path":"/elements/cell_txt","value":{"type":"Text","props":{"text":{"$item":""}}}}
{"op":"add","path":"/elements/tabs","value":{"type":"Tabs","props":{"tabs":[{"label":"Alerts","value":"alerts"}]},"children":["tab_alerts"]}}
{"op":"add","path":"/elements/tab_alerts","value":{"type":"TabContent","props":{"value":"alerts"},"repeat":{"statePath":"/alerts"},"children":["alert_line"]}}
{"op":"add","path":"/elements/alert_line","value":{"type":"StatusLine","props":{"label":{"$item":"msg"},"status":"warning"}}}
{"op":"add","path":"/elements/tbl","value":{"type":"Table","props":{"columns":["Metric","Score","Ok"],"rows":[[{"label":"CPU"},{"value":95},{"value":true}]]}}}
{"op":"add","path":"/state/useOrdered","value":true}
{"op":"add","path":"/state/groups","value":[{"name":"Backend","subItems":[{"label":"API"},{"label":"DB"}]},{"name":"Frontend","subItems":[{"label":"Web"}]}]}
{"op":"add","path":"/state/matrix","value":[["M1","M2"]]}
{"op":"add","path":"/state/alerts","value":[{"msg":"High latency"},{"msg":"Retry spike"}]}
```"#;
        let out = format_channel_text(input);
        assert!(out.contains("[Backend]\n\n1. API\n2. DB"), "{out}");
        assert!(out.contains("[Frontend]\n1. Web"), "{out}");
        assert!(out.contains("M1\nM2"), "{out}");
        assert!(
            out.contains("### Alerts\n⚠ High latency\n⚠ Retry spike"),
            "{out}"
        );
        assert!(out.contains("| CPU | 95 | true |"), "{out}");
    }
}
