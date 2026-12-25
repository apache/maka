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

const MAX_SPEC_INPUT_BYTES: usize = 256 * 1024;
const MAX_SPEC_LINES: usize = 4_096;
const MAX_SPEC_ELEMENTS: usize = 1_024;
const MAX_POINTER_DEPTH: usize = 32;
const MAX_EXPR_DEPTH: usize = 16;
const MAX_RENDER_DEPTH: usize = 32;
const MAX_VISITED_NODES: usize = 2_048;
const MAX_REPEAT_ITEMS: usize = 200;
const MAX_ARRAY_INDEX: usize = 4_096;
const MAX_RENDERED_OUTPUT_BYTES: usize = 8 * 1024;

const FALLBACK_NOTICE: &str = "[Interactive view — open in Maka to view]";
const TRUNCATED_NOTICE: &str = "[Truncated — open in Maka to view full content]";
const DYNAMIC_PLACEHOLDER: &str = "[dynamic — open in Maka]";

pub(super) fn format_channel_text(markdown: &str) -> Cow<'_, str> {
    if !might_contain_spec_fence(markdown) {
        return Cow::Borrowed(markdown);
    }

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

    let mut out: Option<String> = None;
    let mut copy_from = 0usize;
    let mut state = ScanState::Normal;
    let mut pos = 0usize;

    while pos < markdown.len() {
        let nl = markdown[pos..].find('\n');
        let line_end = nl.map_or(markdown.len(), |i| pos + i);
        let raw_line = &markdown[pos..line_end];
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let next_pos = if nl.is_some() {
            line_end + 1
        } else {
            markdown.len()
        };

        match state {
            ScanState::Normal => {
                if nl.is_some()
                    && let Some((indent, ch, len, lang)) = parse_fence_open(line)
                {
                    state = if lang.eq_ignore_ascii_case("spec") {
                        ScanState::SpecFence {
                            ch,
                            len,
                            indent,
                            block_start: pos,
                            body_start: next_pos,
                        }
                    } else {
                        ScanState::OtherFence { ch, len }
                    };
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
                    let raw_body = markdown[body_start..pos]
                        .strip_suffix("\r\n")
                        .or_else(|| markdown[body_start..pos].strip_suffix('\n'))
                        .unwrap_or(&markdown[body_start..pos]);
                    let rendered = render_spec_block(&strip_fence_indent(raw_body, indent));
                    let buf = out.get_or_insert_with(|| String::with_capacity(markdown.len()));
                    buf.push_str(&markdown[copy_from..block_start]);
                    buf.push_str(&rendered);
                    if nl.is_some() {
                        buf.push_str(if raw_line.ends_with('\r') {
                            "\r\n"
                        } else {
                            "\n"
                        });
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
        let rendered = render_spec_block(&strip_fence_indent(&markdown[body_start..], indent));
        let buf = out.get_or_insert_with(|| String::with_capacity(markdown.len()));
        buf.push_str(&markdown[copy_from..block_start]);
        buf.push_str(&rendered);
        copy_from = markdown.len();
    }

    match out {
        Some(mut buf) => {
            buf.push_str(&markdown[copy_from..]);
            Cow::Owned(buf)
        }
        None => Cow::Borrowed(markdown),
    }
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
            while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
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

fn parse_fence_open(line: &str) -> Option<(usize, u8, usize, &str)> {
    let bytes = line.as_bytes();
    let indent = bytes.iter().take(3).take_while(|&&b| b == b' ').count();
    let &ch = bytes.get(indent)?;
    if ch != b'`' && ch != b'~' {
        return None;
    }
    let len = bytes[indent..].iter().take_while(|&&b| b == ch).count();
    if len < 3 {
        return None;
    }
    let info = &line[indent + len..];
    if ch == b'`' && info.contains('`') {
        return None;
    }
    let lang = info
        .trim_start_matches([' ', '\t'])
        .split([' ', '\t'])
        .next()
        .unwrap_or("");
    Some((indent, ch, len, lang))
}

fn is_fence_close(line: &str, ch: u8, min_len: usize) -> bool {
    let bytes = line.as_bytes();
    let indent = bytes.iter().take(3).take_while(|&&b| b == b' ').count();
    let len = bytes[indent..].iter().take_while(|&&b| b == ch).count();
    len >= min_len
        && bytes[indent + len..]
            .iter()
            .all(|&b| matches!(b, b' ' | b'\t'))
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
        return FALLBACK_NOTICE.to_owned();
    }
    if trimmed.len() <= MAX_RENDERED_OUTPUT_BYTES && !renderer.truncated {
        return trimmed.to_owned();
    }
    truncate_with_notice(trimmed)
}

fn truncate_with_notice(text: &str) -> String {
    let max_body = MAX_RENDERED_OUTPUT_BYTES.saturating_sub(TRUNCATED_NOTICE.len() + 2);
    if text.len() <= max_body {
        return format!("{text}\n\n{TRUNCATED_NOTICE}");
    }
    let mut cut = max_body;
    while cut > 0 && !text.is_char_boundary(cut) {
        cut -= 1;
    }
    let clean_cut = text[..cut]
        .rfind('\n')
        .filter(|&nl| nl > cut / 2)
        .unwrap_or(cut);
    let prefix = text[..clean_cut].trim_end();
    if prefix.is_empty() {
        FALLBACK_NOTICE.to_owned()
    } else {
        format!("{prefix}\n\n{TRUNCATED_NOTICE}")
    }
}

enum PatchResult {
    Applied,
    Ignored,
    LimitExceeded,
}

fn parse_spec_document(source: &str) -> Option<SpecDocument> {
    if source.len() > MAX_SPEC_INPUT_BYTES {
        return None;
    }
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return None;
    }

    let mut doc = Value::Object(Map::new());
    let mut applied = 0usize;
    for (idx, raw_line) in trimmed.lines().enumerate() {
        if idx >= MAX_SPEC_LINES {
            return None;
        }
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with("//") {
            continue;
        }
        let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let (Some(op), Some(path)) = (
            obj.get("op").and_then(Value::as_str),
            obj.get("path").and_then(Value::as_str),
        ) else {
            continue;
        };
        match apply_patch(&mut doc, op, path, obj.get("value")) {
            PatchResult::Applied => applied += 1,
            PatchResult::Ignored => {}
            PatchResult::LimitExceeded => return None,
        }
    }

    if applied == 0
        && let Ok(whole) = serde_json::from_str::<Value>(trimmed)
        && whole.is_object()
    {
        doc = whole;
    }

    let Value::Object(mut map) = doc else {
        return None;
    };
    let root = map.remove("root")?.as_str()?.trim().to_owned();
    let Value::Object(elements) = map.remove("elements")? else {
        return None;
    };
    if root.is_empty() || elements.len() > MAX_SPEC_ELEMENTS || !elements.contains_key(&root) {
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

fn decode_pointer(pointer: &str) -> Option<Vec<String>> {
    if pointer.is_empty() {
        return Some(Vec::new());
    }
    let rest = pointer.strip_prefix('/')?;
    let mut tokens = Vec::new();
    for raw in rest.split('/') {
        if tokens.len() >= MAX_POINTER_DEPTH {
            return None;
        }
        tokens.push(unescape_token(raw));
    }
    Some(tokens)
}

fn unescape_token(token: &str) -> String {
    if token.contains('~') {
        token.replace("~1", "/").replace("~0", "~")
    } else {
        token.to_owned()
    }
}

fn exceeds_elements_limit(doc: &Value, tokens: &[String], incoming: &Value) -> bool {
    match tokens {
        [first, key] if first == "elements" => doc
            .get("elements")
            .and_then(Value::as_object)
            .is_some_and(|els| !els.contains_key(key) && els.len() >= MAX_SPEC_ELEMENTS),
        [first] if first == "elements" => incoming
            .as_object()
            .is_some_and(|m| m.len() > MAX_SPEC_ELEMENTS),
        [] => incoming
            .get("elements")
            .and_then(Value::as_object)
            .is_some_and(|m| m.len() > MAX_SPEC_ELEMENTS),
        _ => false,
    }
}

fn apply_patch(doc: &mut Value, op: &str, path: &str, value: Option<&Value>) -> PatchResult {
    let Some(tokens) = decode_pointer(path) else {
        return PatchResult::Ignored;
    };
    match op {
        "add" | "replace" => {
            let Some(val) = value else {
                return PatchResult::Ignored;
            };
            if exceeds_elements_limit(doc, &tokens, val) {
                return PatchResult::LimitExceeded;
            }
            if patch_set(doc, &tokens, val.clone(), op == "add") {
                PatchResult::Applied
            } else {
                PatchResult::Ignored
            }
        }
        "remove" => {
            if patch_remove(doc, &tokens) {
                PatchResult::Applied
            } else {
                PatchResult::Ignored
            }
        }
        _ => PatchResult::Ignored,
    }
}

fn get_by_tokens<'a>(root: &'a Value, tokens: &[String]) -> Option<&'a Value> {
    let mut cur = root;
    for token in tokens {
        cur = match cur {
            Value::Object(map) => map.get(token)?,
            Value::Array(arr) => arr.get(token.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(cur)
}

fn parent_mut<'a>(root: &'a mut Value, parents: &[String], create: bool) -> Option<&'a mut Value> {
    let mut cur = root;
    for token in parents {
        cur = match cur {
            Value::Object(map) => {
                if !map.contains_key(token) {
                    if !create {
                        return None;
                    }
                    map.insert(token.clone(), Value::Object(Map::new()));
                }
                map.get_mut(token)?
            }
            Value::Array(arr) => arr.get_mut(token.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(cur)
}

fn patch_set(doc: &mut Value, tokens: &[String], value: Value, is_add: bool) -> bool {
    let Some((last, parents)) = tokens.split_last() else {
        *doc = value;
        return true;
    };
    let Some(parent) = parent_mut(doc, parents, is_add) else {
        return false;
    };
    match parent {
        Value::Object(map) if is_add || map.contains_key(last) => {
            map.insert(last.clone(), value);
            true
        }
        Value::Array(arr) if is_add && last == "-" && arr.len() < MAX_ARRAY_INDEX => {
            arr.push(value);
            true
        }
        Value::Array(arr) => match last.parse::<usize>() {
            Ok(idx) if is_add && idx <= arr.len() && arr.len() < MAX_ARRAY_INDEX => {
                arr.insert(idx, value);
                true
            }
            Ok(idx) if !is_add && idx < arr.len() => {
                arr[idx] = value;
                true
            }
            _ => false,
        },
        _ => false,
    }
}

fn patch_remove(doc: &mut Value, tokens: &[String]) -> bool {
    let Some((last, parents)) = tokens.split_last() else {
        return false;
    };
    let Some(parent) = parent_mut(doc, parents, false) else {
        return false;
    };
    match parent {
        Value::Object(map) => map.remove(last).is_some(),
        Value::Array(arr) => match last.parse::<usize>() {
            Ok(idx) if idx < arr.len() => {
                arr.remove(idx);
                true
            }
            _ => false,
        },
        _ => false,
    }
}

enum Resolved {
    Value(Value),
    Dynamic,
}

impl Resolved {
    fn into_value(self) -> Option<Value> {
        match self {
            Self::Value(v) => Some(v),
            Self::Dynamic => None,
        }
    }

    fn into_display_value(self) -> Value {
        match self {
            Self::Value(v) => v,
            Self::Dynamic => Value::String(DYNAMIC_PLACEHOLDER.to_owned()),
        }
    }

    fn as_value(&self) -> Option<&Value> {
        match self {
            Self::Value(v) => Some(v),
            Self::Dynamic => None,
        }
    }

    fn is_dynamic(&self) -> bool {
        matches!(self, Self::Dynamic)
    }
}

#[derive(Default)]
struct ResolvedProps(HashMap<String, Resolved>);

impl ResolvedProps {
    fn get(&self, key: &str) -> Option<&Resolved> {
        self.0.get(key)
    }

    fn is_dynamic(&self, key: &str) -> bool {
        self.0.get(key).is_some_and(Resolved::is_dynamic)
    }

    fn str_val(&self, key: &str) -> Option<&str> {
        self.0.get(key)?.as_value()?.as_str()
    }

    fn non_empty_str(&self, key: &str) -> Option<&str> {
        self.str_val(key).map(str::trim).filter(|s| !s.is_empty())
    }

    fn display_text(&self, key: &str) -> Option<&str> {
        match self.0.get(key)? {
            Resolved::Value(Value::String(s)) => {
                let trimmed = s.trim();
                (!trimmed.is_empty()).then_some(trimmed)
            }
            Resolved::Dynamic => Some(DYNAMIC_PLACEHOLDER),
            _ => None,
        }
    }

    fn scalar(&self, key: &str) -> Option<String> {
        match self.0.get(key)? {
            Resolved::Value(v) => {
                let text = value_to_inline_string(v);
                let trimmed = text.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            }
            Resolved::Dynamic => Some(DYNAMIC_PLACEHOLDER.to_owned()),
        }
    }

    fn bool_val(&self, key: &str) -> Option<bool> {
        self.0.get(key)?.as_value()?.as_bool()
    }

    fn f64_val(&self, key: &str) -> Option<f64> {
        self.0.get(key)?.as_value()?.as_f64()
    }

    fn array_val(&self, key: &str) -> Option<&[Value]> {
        self.0.get(key)?.as_value()?.as_array().map(Vec::as_slice)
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
        get_by_tokens(self.state, &decode_pointer(&normalized)?)
    }

    fn resolve_item(&self, path: &str) -> Option<&'r Value> {
        let item = self.repeat_item?;
        let trimmed = path.trim();
        if trimmed.is_empty() || trimmed == "/" {
            return Some(item);
        }
        if let Some(stripped) = trimmed.strip_prefix('/') {
            return get_by_tokens(item, &decode_pointer(&format!("/{stripped}"))?);
        }
        if let Some(direct) = item.as_object().and_then(|m| m.get(trimmed)) {
            return Some(direct);
        }
        let mut cur = item;
        for seg in trimmed.split(['/', '.']).filter(|s| !s.is_empty()) {
            let key = unescape_token(seg);
            cur = match cur {
                Value::Object(map) => map.get(&key)?,
                Value::Array(arr) => arr.get(key.parse::<usize>().ok()?)?,
                _ => return None,
            };
        }
        Some(cur)
    }

    fn resolve_value(&self, value: &Value, depth: usize) -> Resolved {
        if depth >= MAX_EXPR_DEPTH {
            return Resolved::Value(Value::Null);
        }
        match value {
            Value::Object(map) => self.eval_expr(map, depth).unwrap_or_else(|| {
                Resolved::Value(Value::Object(
                    map.iter()
                        .map(|(k, v)| {
                            (
                                k.clone(),
                                self.resolve_value(v, depth + 1).into_display_value(),
                            )
                        })
                        .collect(),
                ))
            }),
            Value::Array(arr) => Resolved::Value(Value::Array(
                arr.iter()
                    .map(|v| self.resolve_value(v, depth + 1).into_display_value())
                    .collect(),
            )),
            _ => Resolved::Value(value.clone()),
        }
    }

    fn resolve_props(&self, raw: Option<&Value>) -> ResolvedProps {
        let Some(val) = raw else {
            return ResolvedProps::default();
        };
        let Value::Object(map) = val else {
            return ResolvedProps::default();
        };
        if map.keys().any(|k| k.starts_with('$')) {
            return match self.resolve_value(val, 0) {
                Resolved::Value(Value::Object(resolved)) => ResolvedProps(
                    resolved
                        .into_iter()
                        .map(|(k, v)| (k, Resolved::Value(v)))
                        .collect(),
                ),
                _ => ResolvedProps::default(),
            };
        }
        ResolvedProps(
            map.iter()
                .map(|(k, v)| (k.clone(), self.resolve_value(v, 0)))
                .collect(),
        )
    }

    fn eval_expr(&self, map: &Map<String, Value>, depth: usize) -> Option<Resolved> {
        if map.len() == 1 {
            if let Some(p) = map
                .get("$state")
                .or_else(|| map.get("$bindState"))
                .and_then(Value::as_str)
            {
                return Some(Resolved::Value(
                    self.resolve_state(p).cloned().unwrap_or(Value::Null),
                ));
            }
            if let Some(p) = map
                .get("$item")
                .or_else(|| map.get("$bindItem"))
                .and_then(Value::as_str)
            {
                return Some(Resolved::Value(
                    self.resolve_item(p).cloned().unwrap_or(Value::Null),
                ));
            }
            if map.get("$index").and_then(Value::as_bool) == Some(true) {
                return Some(Resolved::Value(
                    self.repeat_index
                        .map_or(Value::Null, |i| Value::from(i as u64)),
                ));
            }
            if let Some(tpl) = map.get("$template").and_then(Value::as_str) {
                return Some(Resolved::Value(Value::String(self.eval_template(tpl))));
            }
        }
        if let Some(cond) = map.get("$cond") {
            return Some(match self.eval_condition(cond, depth + 1) {
                Some(passed) => map
                    .get(if passed { "$then" } else { "$else" })
                    .map_or(Resolved::Value(Value::Null), |v| {
                        self.resolve_value(v, depth + 1)
                    }),
                None => Resolved::Dynamic,
            });
        }
        if map.keys().any(|k| k.starts_with('$')) {
            return Some(Resolved::Dynamic);
        }
        None
    }

    fn eval_template(&self, template: &str) -> String {
        let mut out = String::with_capacity(template.len());
        let mut rest = template;
        while let Some(start) = rest.find("${") {
            out.push_str(&rest[..start]);
            let after = &rest[start + 2..];
            let Some(end) = after.find('}') else {
                out.push_str(&rest[start..]);
                return out;
            };
            let expr = after[..end].trim();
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
            rest = &after[end + 1..];
        }
        out.push_str(rest);
        out
    }

    fn eval_condition(&self, cond: &Value, depth: usize) -> Option<bool> {
        if depth >= MAX_EXPR_DEPTH {
            return None;
        }
        match cond {
            Value::Bool(b) => Some(*b),
            Value::Null => Some(false),
            Value::Number(n) => Some(n.as_f64().is_some_and(|f| f != 0.0)),
            Value::String(s) => Some(!s.is_empty()),
            Value::Array(arr) => self.eval_all(arr, depth + 1),
            Value::Object(map) => {
                if let Some(Value::Array(items)) = map.get("$and") {
                    return self.eval_all(items, depth + 1);
                }
                if let Some(Value::Array(items)) = map.get("$or") {
                    let mut saw_unknown = false;
                    for c in items {
                        match self.eval_condition(c, depth + 1) {
                            Some(true) => return Some(true),
                            Some(false) => {}
                            None => saw_unknown = true,
                        }
                    }
                    return (!saw_unknown).then_some(false);
                }
                if let Some(inner) = map.get("$not") {
                    return self.eval_condition(inner, depth + 1).map(|b| !b);
                }
                if map.contains_key("$cond") {
                    return self
                        .eval_expr(map, depth)?
                        .into_value()
                        .map(|v| is_truthy(&v));
                }
                if map.keys().any(|k| {
                    k.starts_with('$') && !matches!(k.as_str(), "$state" | "$item" | "$index")
                }) {
                    return None;
                }

                let lhs = if let Some(p) = map.get("$state").and_then(Value::as_str) {
                    self.resolve_state(p).cloned().unwrap_or(Value::Null)
                } else if let Some(p) = map.get("$item").and_then(Value::as_str) {
                    self.resolve_item(p).cloned().unwrap_or(Value::Null)
                } else if map.get("$index").and_then(Value::as_bool) == Some(true) {
                    self.repeat_index
                        .map_or(Value::Null, |i| Value::from(i as u64))
                } else {
                    return None;
                };

                let mut matched = if let Some(v) = map.get("eq") {
                    let rhs = self.resolve_value(v, depth + 1).into_value()?;
                    strict_json_eq(&lhs, &rhs)
                } else if let Some(v) = map.get("neq") {
                    let rhs = self.resolve_value(v, depth + 1).into_value()?;
                    !strict_json_eq(&lhs, &rhs)
                } else if let Some(v) = map.get("gt") {
                    let rhs = self.resolve_value(v, depth + 1).into_value()?;
                    cmp_strict_nums(&lhs, &rhs).is_some_and(|o| o.is_gt())
                } else if let Some(v) = map.get("gte") {
                    let rhs = self.resolve_value(v, depth + 1).into_value()?;
                    cmp_strict_nums(&lhs, &rhs).is_some_and(|o| o.is_ge())
                } else if let Some(v) = map.get("lt") {
                    let rhs = self.resolve_value(v, depth + 1).into_value()?;
                    cmp_strict_nums(&lhs, &rhs).is_some_and(|o| o.is_lt())
                } else if let Some(v) = map.get("lte") {
                    let rhs = self.resolve_value(v, depth + 1).into_value()?;
                    cmp_strict_nums(&lhs, &rhs).is_some_and(|o| o.is_le())
                } else {
                    is_truthy(&lhs)
                };
                if map.get("not").and_then(Value::as_bool) == Some(true) {
                    matched = !matched;
                }
                Some(matched)
            }
        }
    }

    fn eval_all(&self, items: &[Value], depth: usize) -> Option<bool> {
        let mut saw_unknown = false;
        for c in items {
            match self.eval_condition(c, depth) {
                Some(false) => return Some(false),
                Some(true) => {}
                None => saw_unknown = true,
            }
        }
        (!saw_unknown).then_some(true)
    }
}

fn strict_json_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(na), Value::Number(nb)) => {
            na == nb || matches!((na.as_f64(), nb.as_f64()), (Some(fa), Some(fb)) if fa == fb)
        }
        _ => a == b,
    }
}

fn cmp_strict_nums(a: &Value, b: &Value) -> Option<std::cmp::Ordering> {
    a.as_f64()?.partial_cmp(&b.as_f64()?)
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
        Value::Object(map) => ["label", "title", "name", "text", "value"]
            .into_iter()
            .find_map(|k| match map.get(k)? {
                Value::String(s) if !s.is_empty() => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                Value::Bool(b) => Some(b.to_string()),
                _ => None,
            })
            .unwrap_or_default(),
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
    emitted_bytes: usize,
    truncated: bool,
}

impl<'a> Renderer<'a> {
    fn new(doc: &'a SpecDocument) -> Self {
        Self {
            doc,
            ancestors: HashSet::new(),
            visited: 0,
            emitted_bytes: 0,
            truncated: false,
        }
    }

    fn render_root(&mut self) -> String {
        let ctx = EvalContext {
            state: &self.doc.state,
            repeat_item: None,
            repeat_index: None,
        };
        let Some((root_key, _)) = self.doc.elements.get_key_value(&self.doc.root) else {
            return String::new();
        };
        self.render_key(root_key.as_str(), ctx, 0)
            .map_or_default(|c| c.text)
    }

    fn budget_exhausted(&self) -> bool {
        self.visited >= MAX_VISITED_NODES || self.emitted_bytes > MAX_RENDERED_OUTPUT_BYTES
    }

    fn account(&mut self, chunk: RenderedChunk) -> RenderedChunk {
        self.emitted_bytes = self.emitted_bytes.saturating_add(chunk.text.len());
        if self.emitted_bytes > MAX_RENDERED_OUTPUT_BYTES {
            self.truncated = true;
        }
        chunk
    }

    fn render_key(
        &mut self,
        key: &'a str,
        ctx: EvalContext<'a, '_>,
        depth: usize,
    ) -> Option<RenderedChunk> {
        if depth >= MAX_RENDER_DEPTH || self.budget_exhausted() {
            self.truncated = true;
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
            && let Some(vis) = el.get("visible")
            && ctx.eval_condition(vis, 0) != Some(true)
        {
            return None;
        }
        let elem_type = el.get("type").and_then(Value::as_str).unwrap_or("");
        let children_keys = extract_string_list(el.get("children"));

        let Some(repeat_val) = repeat_cfg else {
            return self.render_component(elem_type, el, &children_keys, ctx, depth);
        };

        let (items, cut) = resolve_repeat_items(repeat_val, ctx);
        self.truncated |= cut;
        if items.is_empty() {
            return None;
        }
        let ordered = elem_type == "List"
            && el
                .get("props")
                .and_then(|p| p.get("ordered"))
                .and_then(|v| ctx.resolve_value(v, 0).into_value())
                .and_then(|v| v.as_bool())
                .unwrap_or(false);

        let mut parts = Vec::new();
        let mut list_idx = 0usize;
        for (idx, item) in items.iter().enumerate() {
            if self.budget_exhausted() {
                self.truncated = true;
                break;
            }
            let item_ctx = EvalContext {
                state: ctx.state,
                repeat_item: Some(item),
                repeat_index: Some(idx),
            };
            if let Some(vis) = el.get("visible")
                && item_ctx.eval_condition(vis, 0) != Some(true)
            {
                continue;
            }
            if children_keys.is_empty() {
                if let Some(c) = self.render_component(elem_type, el, &[], item_ctx, depth) {
                    parts.push(c);
                }
            } else {
                for &child_key in &children_keys {
                    if let Some(chunk) = self.render_key(child_key, item_ctx, depth + 1) {
                        if elem_type == "List" {
                            parts.push(format_list_entry(&chunk.text, ordered, list_idx));
                            list_idx += 1;
                        } else {
                            parts.push(chunk);
                        }
                    }
                }
            }
        }
        if parts.is_empty() {
            return None;
        }
        if elem_type == "Card" && !children_keys.is_empty() {
            let props = ctx.resolve_props(el.get("props"));
            return self.wrap_card_sections(el, &props, parts, ctx, depth);
        }
        join_chunks(parts, false)
    }

    fn render_component(
        &mut self,
        elem_type: &str,
        el: &'a Map<String, Value>,
        children_keys: &[&'a str],
        ctx: EvalContext<'a, '_>,
        depth: usize,
    ) -> Option<RenderedChunk> {
        let props = ctx.resolve_props(el.get("props"));

        match elem_type {
            "Card" => {
                let body = self.render_children(children_keys, ctx, depth + 1);
                self.wrap_card_sections(el, &props, body, ctx, depth)
            }
            "Stack" | "Grid" | "Box" => {
                let horizontal = matches!(
                    (elem_type, props.str_val("direction")),
                    ("Stack", Some("horizontal")) | ("Grid" | "Box", Some("row"))
                );
                join_chunks(
                    self.render_children(children_keys, ctx, depth + 1),
                    horizontal,
                )
            }
            "Spacer" | "Newline" | "Skeleton" => None,
            "Separator" => (props.str_val("orientation") != Some("vertical")).then(|| {
                self.account(RenderedChunk {
                    text: "---".to_owned(),
                    kind: RenderedKind::Inline,
                })
            }),
            "Divider" => Some(
                self.account(RenderedChunk {
                    text: props
                        .display_text("title")
                        .map_or_else(|| "---".to_owned(), |t| format!("--- {t} ---")),
                    kind: RenderedKind::Inline,
                }),
            ),
            "Heading" => {
                let text = props.scalar("text")?;
                let hashes = match props.str_val("level") {
                    Some("h1") => "#",
                    Some("h3") => "###",
                    Some("h4") => "####",
                    _ => "##",
                };
                Some(self.account(RenderedChunk {
                    text: format!("{hashes} {text}"),
                    kind: RenderedKind::Block,
                }))
            }
            "Text" => {
                let text = props.scalar("text")?;
                let formatted = if props.str_val("variant") == Some("code")
                    && !text.contains('\n')
                    && !text.contains('`')
                {
                    format!("`{text}`")
                } else {
                    text
                };
                Some(self.account(RenderedChunk {
                    text: formatted,
                    kind: RenderedKind::Inline,
                }))
            }
            "Markdown" => Some(self.account(RenderedChunk {
                text: props.display_text("content")?.to_owned(),
                kind: RenderedKind::Block,
            })),
            "CodeBlock" => {
                if props.is_dynamic("code") {
                    return Some(self.account(RenderedChunk {
                        text: DYNAMIC_PLACEHOLDER.to_owned(),
                        kind: RenderedKind::Inline,
                    }));
                }
                let code = props.str_val("code").filter(|c| !c.trim().is_empty())?;
                let lang = props.non_empty_str("language").unwrap_or("");
                let fence = if code.contains("```") { "~~~~" } else { "```" };
                Some(self.account(RenderedChunk {
                    text: format!("{fence}{lang}\n{code}\n{fence}"),
                    kind: RenderedKind::Block,
                }))
            }
            "Badge" => Some(self.account(RenderedChunk {
                text: format!("[{}]", props.scalar("text")?),
                kind: RenderedKind::Inline,
            })),
            "StatusLine" => render_status_line(&props).map(|c| self.account(c)),
            "Alert" => render_alert(&props).map(|c| self.account(c)),
            "Callout" => render_callout(&props).map(|c| self.account(c)),
            "Metric" => render_metric(&props).map(|c| self.account(c)),
            "KeyValue" => render_key_value(&props).map(|c| self.account(c)),
            "Table" => self.render_table(&props),
            "List" => self.render_list(&props, children_keys, ctx, depth),
            "ListItem" => render_list_item(&props).map(|c| self.account(c)),
            "Progress" => render_progress(&props).map(|c| self.account(c)),
            "ProgressBar" => render_progress_bar(&props).map(|c| self.account(c)),
            "Tabs" => self.render_tabs(el, &props, children_keys, ctx, depth),
            "TabContent" => self.render_tab_content(&props, children_keys, ctx, depth),
            "Dialog" | "Drawer" => {
                let open_path = props.non_empty_str("openPath")?;
                ctx.resolve_state(open_path)
                    .is_some_and(is_truthy)
                    .then(|| self.render_generic(&props, children_keys, ctx, depth))?
            }
            "Button" | "ButtonGroup" | "Toggle" | "ToggleGroup" | "DropdownMenu" | "Pagination"
            | "ConfirmInput" | "Input" | "TextInput" | "Textarea" | "NumberInput" | "Select"
            | "MultiSelect" | "Checkbox" | "Radio" | "Switch" | "Slider" => None,
            _ => self.render_generic(&props, children_keys, ctx, depth),
        }
    }

    fn render_children(
        &mut self,
        children_keys: &[&'a str],
        ctx: EvalContext<'a, '_>,
        depth: usize,
    ) -> Vec<RenderedChunk> {
        let mut out = Vec::new();
        for &key in children_keys {
            if self.budget_exhausted() {
                self.truncated = true;
                break;
            }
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
            .and_then(|s| s.get(slot_name))
            .map(|v| extract_string_list(Some(v)))
            .unwrap_or_default();
        self.render_children(&keys, ctx, depth)
    }

    fn wrap_card_sections(
        &mut self,
        el: &'a Map<String, Value>,
        props: &ResolvedProps,
        body: Vec<RenderedChunk>,
        ctx: EvalContext<'a, '_>,
        depth: usize,
    ) -> Option<RenderedChunk> {
        let mut sections = Vec::new();
        let mut header_lines = Vec::new();
        if let Some(title) = props.display_text("title") {
            header_lines.push(format!("[{title}]"));
        }
        if let Some(desc) = props
            .display_text("description")
            .or_else(|| props.display_text("subtitle"))
        {
            header_lines.push(desc.to_owned());
        }
        if !header_lines.is_empty() {
            sections.push(self.account(RenderedChunk {
                text: header_lines.join("\n"),
                kind: RenderedKind::Inline,
            }));
        }
        sections.extend(self.render_slot(el, "header", ctx, depth + 1));
        sections.extend(body);
        sections.extend(self.render_slot(el, "footer", ctx, depth + 1));
        join_chunks(sections, false).map(|mut c| {
            c.kind = RenderedKind::Block;
            c
        })
    }

    fn render_list(
        &mut self,
        props: &ResolvedProps,
        children_keys: &[&'a str],
        ctx: EvalContext<'a, '_>,
        depth: usize,
    ) -> Option<RenderedChunk> {
        let ordered = props.bool_val("ordered").unwrap_or(false);
        let mut lines = Vec::new();
        if let Some(items) = props.array_val("items") {
            for item in items {
                let s = value_to_inline_string(item);
                if !s.trim().is_empty() {
                    lines.push(format_list_entry(&s, ordered, lines.len()).text);
                }
            }
        }
        for chunk in self.render_children(children_keys, ctx, depth + 1) {
            lines.push(format_list_entry(&chunk.text, ordered, lines.len()).text);
        }
        (!lines.is_empty()).then(|| {
            self.account(RenderedChunk {
                text: lines.join("\n"),
                kind: RenderedKind::Block,
            })
        })
    }

    fn render_tabs(
        &mut self,
        el: &'a Map<String, Value>,
        props: &ResolvedProps,
        children_keys: &[&'a str],
        ctx: EvalContext<'a, '_>,
        depth: usize,
    ) -> Option<RenderedChunk> {
        let mut panels: HashMap<String, Vec<&'a str>> = HashMap::new();
        let mut panel_order: Vec<(String, &'a str)> = Vec::new();
        let mut other_children: Vec<&'a str> = Vec::new();

        for &child_key in children_keys {
            if let Some(child_el) = self.doc.elements.get(child_key).and_then(Value::as_object)
                && child_el.get("type").and_then(Value::as_str) == Some("TabContent")
            {
                let child_props = ctx.resolve_props(child_el.get("props"));
                let val = child_props
                    .get("value")
                    .and_then(Resolved::as_value)
                    .map(value_to_inline_string)
                    .unwrap_or_default();
                panels.entry(val.clone()).or_default().push(child_key);
                panel_order.push((val, child_key));
            } else {
                other_children.push(child_key);
            }
        }

        let mut sections = Vec::new();
        let mut seen = HashSet::new();
        if let Some(tabs) = props.array_val("tabs") {
            for tab in tabs.iter().filter_map(Value::as_object) {
                if self.budget_exhausted() {
                    self.truncated = true;
                    break;
                }
                let value = tab
                    .get("value")
                    .map(value_to_inline_string)
                    .unwrap_or_default();
                let label = tab
                    .get("label")
                    .map(value_to_inline_string)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| value.clone());
                if label.trim().is_empty() && value.is_empty() {
                    continue;
                }
                seen.insert(value.clone());

                let mut tab_parts = Vec::new();
                if let Some(inline) = tab
                    .get("content")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    tab_parts.push(self.account(RenderedChunk {
                        text: inline.to_owned(),
                        kind: RenderedKind::Inline,
                    }));
                }
                if let Some(keys) = panels.get(&value) {
                    for &k in keys {
                        if let Some(panel_el) = self.doc.elements.get(k).and_then(Value::as_object)
                        {
                            tab_parts.extend(self.render_tab_panel(k, panel_el, ctx, depth + 1));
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

        for (val, key) in panel_order {
            if !seen.contains(&val)
                && let Some(chunk) = self.render_key(key, ctx, depth + 1)
            {
                sections.push(chunk);
            }
        }
        sections.extend(self.render_children(&other_children, ctx, depth + 1));
        join_chunks(sections, false).map(|mut c| {
            c.kind = RenderedKind::Block;
            c
        })
    }

    fn render_tab_panel(
        &mut self,
        panel_key: &'a str,
        panel_el: &'a Map<String, Value>,
        ctx: EvalContext<'a, '_>,
        depth: usize,
    ) -> Vec<RenderedChunk> {
        if depth >= MAX_RENDER_DEPTH || self.budget_exhausted() {
            self.truncated = true;
            return Vec::new();
        }
        let repeat_cfg = panel_el.get("repeat").filter(|v| !v.is_null());
        if repeat_cfg.is_none()
            && let Some(vis) = panel_el.get("visible")
            && ctx.eval_condition(vis, 0) != Some(true)
        {
            return Vec::new();
        }
        if !self.ancestors.insert(panel_key) {
            return Vec::new();
        }
        self.visited += 1;

        let children = extract_string_list(panel_el.get("children"));
        let mut parts = Vec::new();
        if let Some(repeat_val) = repeat_cfg {
            let (items, cut) = resolve_repeat_items(repeat_val, ctx);
            self.truncated |= cut;
            for (idx, item) in items.iter().enumerate() {
                if self.budget_exhausted() {
                    self.truncated = true;
                    break;
                }
                let item_ctx = EvalContext {
                    state: ctx.state,
                    repeat_item: Some(item),
                    repeat_index: Some(idx),
                };
                if let Some(vis) = panel_el.get("visible")
                    && item_ctx.eval_condition(vis, 0) != Some(true)
                {
                    continue;
                }
                parts.extend(self.render_children(&children, item_ctx, depth + 1));
            }
        } else {
            parts.extend(self.render_children(&children, ctx, depth + 1));
        }
        self.ancestors.remove(panel_key);
        parts
    }

    fn render_tab_content(
        &mut self,
        props: &ResolvedProps,
        children_keys: &[&'a str],
        ctx: EvalContext<'a, '_>,
        depth: usize,
    ) -> Option<RenderedChunk> {
        let body = join_chunks(self.render_children(children_keys, ctx, depth + 1), false);
        match (props.display_text("value"), body) {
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

    fn render_table(&mut self, props: &ResolvedProps) -> Option<RenderedChunk> {
        if self.budget_exhausted() {
            self.truncated = true;
            return None;
        }
        let mut cols: Vec<(Option<String>, String)> = props
            .array_val("columns")
            .map(|arr| {
                arr.iter()
                    .filter_map(|col| match col {
                        Value::String(s) => Some((Some(s.clone()), s.clone())),
                        Value::Object(o) => {
                            let key = o.get("key").and_then(Value::as_str).map(str::to_owned);
                            let hdr = o
                                .get("header")
                                .or_else(|| o.get("label"))
                                .or_else(|| o.get("key"))
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_owned();
                            Some((key, hdr))
                        }
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();

        let raw_rows = props.array_val("rows").unwrap_or(&[]);
        if cols.is_empty()
            && let Some(Value::Object(first)) = raw_rows.first()
        {
            cols = first.keys().map(|k| (Some(k.clone()), k.clone())).collect();
        }

        let caption = props.display_text("caption");
        let base_cols = cols.len().max(match raw_rows.first() {
            Some(Value::Array(cells)) => cells.len(),
            _ => 0,
        });
        let mut used_bytes = caption.map_or(0, |c| c.len() + 1)
            + cols
                .iter()
                .map(|(_, h)| h.len() + 3)
                .sum::<usize>()
                .max(base_cols * 7)
            + base_cols * 6
            + 8;

        let mut rows: Vec<Vec<String>> = Vec::new();
        for row in raw_rows {
            if !rows.is_empty()
                && self.emitted_bytes.saturating_add(used_bytes) > MAX_RENDERED_OUTPUT_BYTES
            {
                self.truncated = true;
                break;
            }
            let formatted = match row {
                Value::Array(cells) => {
                    let width = cols.len().max(cells.len());
                    (0..width)
                        .map(|i| {
                            escape_table_cell(
                                &cells.get(i).map(value_to_inline_string).unwrap_or_default(),
                            )
                        })
                        .collect::<Vec<_>>()
                }
                Value::Object(map) => cols
                    .iter()
                    .map(|(k, h)| {
                        let v = k.as_deref().and_then(|k| map.get(k)).or_else(|| map.get(h));
                        escape_table_cell(&v.map(value_to_inline_string).unwrap_or_default())
                    })
                    .collect::<Vec<_>>(),
                _ => continue,
            };
            let row_bytes: usize = 5
                + formatted.iter().map(String::len).sum::<usize>()
                + formatted.len().saturating_sub(1) * 3;
            used_bytes = used_bytes.saturating_add(row_bytes);
            rows.push(formatted);
            if self.emitted_bytes.saturating_add(used_bytes) > MAX_RENDERED_OUTPUT_BYTES {
                self.truncated = true;
                break;
            }
        }

        let col_count = cols.len().max(rows.iter().map(Vec::len).max().unwrap_or(0));
        if col_count == 0 {
            return None;
        }
        let mut headers: Vec<String> = (0..col_count)
            .map(|i| {
                cols.get(i)
                    .map_or_else(String::new, |(_, h)| escape_table_cell(h))
            })
            .collect();
        if headers.iter().all(String::is_empty) {
            headers = (0..col_count).map(|i| format!("Col {}", i + 1)).collect();
        }

        let mut lines = Vec::with_capacity(rows.len() + 3);
        if let Some(c) = caption {
            lines.push(c.to_owned());
        }
        lines.push(format!("| {} |", headers.join(" | ")));
        lines.push(format!("| {} |", vec!["---"; col_count].join(" | ")));
        for mut row in rows {
            row.resize(col_count, String::new());
            lines.push(format!("| {} |", row.join(" | ")));
        }
        Some(self.account(RenderedChunk {
            text: lines.join("\n"),
            kind: RenderedKind::Block,
        }))
    }

    fn render_generic(
        &mut self,
        props: &ResolvedProps,
        children_keys: &[&'a str],
        ctx: EvalContext<'a, '_>,
        depth: usize,
    ) -> Option<RenderedChunk> {
        let mut parts = Vec::new();
        let title = props
            .display_text("title")
            .or_else(|| props.display_text("label"))
            .or_else(|| props.display_text("alt"));
        let body_text = props
            .display_text("content")
            .or_else(|| props.display_text("description"))
            .or_else(|| props.display_text("text"));
        if let Some(t) = title {
            let line = match props.display_text("href") {
                Some(h) if h != t => format!("{t} ({h})"),
                _ => t.to_owned(),
            };
            parts.push(self.account(RenderedChunk {
                text: line,
                kind: RenderedKind::Inline,
            }));
        }
        if let Some(b) = body_text
            && Some(b) != title
        {
            parts.push(self.account(RenderedChunk {
                text: b.to_owned(),
                kind: RenderedKind::Inline,
            }));
        }
        if let Some(items) = props.array_val("items") {
            let item_lines: Vec<String> = items
                .iter()
                .take(MAX_REPEAT_ITEMS)
                .map(value_to_inline_string)
                .filter(|s| !s.trim().is_empty())
                .map(|s| format!("- {}", s.trim()))
                .collect();
            if !item_lines.is_empty() {
                parts.push(self.account(RenderedChunk {
                    text: item_lines.join("\n"),
                    kind: RenderedKind::Block,
                }));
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
    if chunks.len() <= 1 {
        return chunks.into_iter().next();
    }
    if prefer_horizontal
        && chunks.iter().all(|c| {
            matches!(c.kind, RenderedKind::Inline)
                && !c.text.contains('\n')
                && c.text.chars().count() <= 40
        })
    {
        return Some(RenderedChunk {
            text: chunks
                .iter()
                .map(|c| c.text.trim())
                .collect::<Vec<_>>()
                .join(" · "),
            kind: RenderedKind::Inline,
        });
    }
    let mut out = String::new();
    let mut prev_block = false;
    for (idx, chunk) in chunks.iter().enumerate() {
        let is_block = matches!(chunk.kind, RenderedKind::Block) || chunk.text.contains('\n');
        if idx > 0 {
            out.push_str(if prev_block || is_block { "\n\n" } else { "\n" });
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

fn render_status_line(props: &ResolvedProps) -> Option<RenderedChunk> {
    let label = props.scalar("label")?;
    let glyph = match props.str_val("status") {
        Some("success") => "✓",
        Some("warning") => "⚠",
        Some("error") => "✗",
        Some("pending") => "○",
        _ => "ℹ",
    };
    let text = match props.scalar("detail") {
        Some(detail) => format!("{glyph} {label}: {detail}"),
        None => format!("{glyph} {label}"),
    };
    Some(RenderedChunk {
        text,
        kind: RenderedKind::Inline,
    })
}

fn render_banner(tag: &str, title: Option<&str>, body: Option<&str>) -> Option<RenderedChunk> {
    let show_title = title.filter(|t| !t.eq_ignore_ascii_case(tag));
    let text = match (show_title, body) {
        (Some(t), Some(b)) if !b.contains('\n') => format!("[{tag}] {t}: {b}"),
        (Some(t), Some(b)) => format!("[{tag}] {t}\n{b}"),
        (Some(t), None) => format!("[{tag}] {t}"),
        (None, Some(b)) => format!("[{tag}] {b}"),
        (None, None) => return None,
    };
    Some(RenderedChunk {
        text,
        kind: RenderedKind::Block,
    })
}

fn render_alert(props: &ResolvedProps) -> Option<RenderedChunk> {
    let tag = match props.str_val("type") {
        Some("error" | "destructive") => "Error",
        Some("warning") => "Warning",
        Some("success") => "Success",
        _ => "Info",
    };
    render_banner(
        tag,
        props.display_text("title"),
        props.display_text("description"),
    )
}

fn render_callout(props: &ResolvedProps) -> Option<RenderedChunk> {
    let tag = match props.str_val("type") {
        Some("tip") => "Tip",
        Some("warning") => "Warning",
        Some("important") => "Important",
        Some("caution") => "Caution",
        _ => "Info",
    };
    render_banner(
        tag,
        props.display_text("title"),
        props.display_text("content"),
    )
}

fn render_metric(props: &ResolvedProps) -> Option<RenderedChunk> {
    let mut line = match (props.display_text("label"), props.scalar("value")) {
        (Some(l), Some(v)) => format!("- {l}: {v}"),
        (Some(l), None) => format!("- {l}"),
        (None, Some(v)) => format!("- {v}"),
        (None, None) => return None,
    };
    let arrow = match props.str_val("trend") {
        Some("up") => Some("↑"),
        Some("down") => Some("↓"),
        Some("neutral") => Some("→"),
        _ => None,
    };
    match (props.display_text("change"), arrow) {
        (Some(c), Some(a)) => line.push_str(&format!(" ({c} {a})")),
        (Some(c), None) => line.push_str(&format!(" ({c})")),
        (None, Some(a)) => line.push_str(&format!(" ({a})")),
        (None, None) => {}
    }
    if let Some(caption) = props.display_text("caption") {
        line.push_str(&format!(" — {caption}"));
    }
    Some(RenderedChunk {
        text: line,
        kind: RenderedKind::Inline,
    })
}

fn render_key_value(props: &ResolvedProps) -> Option<RenderedChunk> {
    let mut lines = Vec::new();
    if let Some(items) = props.array_val("items") {
        for obj in items.iter().filter_map(Value::as_object) {
            let k = obj
                .get("key")
                .or_else(|| obj.get("label"))
                .map(value_to_inline_string)
                .unwrap_or_default();
            let v = obj
                .get("value")
                .map(value_to_inline_string)
                .unwrap_or_default();
            match (k.trim(), v.trim()) {
                ("", "") => {}
                (k, "") => lines.push(format!("- {k}")),
                ("", v) => lines.push(format!("- {v}")),
                (k, v) => lines.push(format!("- {k}: {v}")),
            }
        }
    }
    if lines.is_empty() {
        let label = props
            .display_text("label")
            .or_else(|| props.display_text("key"));
        match (label, props.scalar("value")) {
            (Some(l), Some(v)) => lines.push(format!("- {l}: {v}")),
            (Some(l), None) => lines.push(format!("- {l}")),
            (None, Some(v)) => lines.push(format!("- {v}")),
            (None, None) => return None,
        }
    }
    let kind = if lines.len() > 1 {
        RenderedKind::Block
    } else {
        RenderedKind::Inline
    };
    Some(RenderedChunk {
        text: lines.join("\n"),
        kind,
    })
}

fn escape_table_cell(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_ws = false;
    for ch in raw.trim().chars() {
        match ch {
            '|' => {
                out.push_str("\\|");
                prev_ws = false;
            }
            '\n' | '\r' | '\t' | ' ' => {
                if !prev_ws {
                    out.push(' ');
                    prev_ws = true;
                }
            }
            _ => {
                out.push(ch);
                prev_ws = false;
            }
        }
    }
    out
}

fn render_list_item(props: &ResolvedProps) -> Option<RenderedChunk> {
    let title = props.scalar("title")?;
    let mut out = String::new();
    if let Some(leading) = props.display_text("leading") {
        out.push_str(leading);
        out.push(' ');
    }
    out.push_str(&title);
    if let Some(trailing) = props.scalar("trailing") {
        out.push_str(" — ");
        out.push_str(&trailing);
    }
    if let Some(subtitle) = props.scalar("subtitle") {
        out.push_str(" (");
        out.push_str(&subtitle);
        out.push(')');
    }
    Some(RenderedChunk {
        text: format!("- {out}"),
        kind: RenderedKind::Inline,
    })
}

fn render_progress(props: &ResolvedProps) -> Option<RenderedChunk> {
    let label = props.display_text("label");
    if props.is_dynamic("value") || props.is_dynamic("max") {
        return Some(format_dynamic_progress_line(label));
    }
    let value = props.f64_val("value")?;
    let max = props
        .f64_val("max")
        .filter(|&m| m.is_finite() && m > 0.0)
        .unwrap_or(100.0);
    format_progress_line(label, value, max, (max - 100.0).abs() > f64::EPSILON)
}

fn render_progress_bar(props: &ResolvedProps) -> Option<RenderedChunk> {
    let label = props.display_text("label");
    if props.is_dynamic("progress") || props.is_dynamic("total") {
        return Some(format_dynamic_progress_line(label));
    }
    let progress = props.f64_val("progress")?;
    let total = props.f64_val("total").filter(|&t| t.is_finite() && t > 0.0);
    let (max, show_ratio) = match total {
        Some(t) => (t, (t - 100.0).abs() > f64::EPSILON),
        None if (0.0..=1.0).contains(&progress) => (1.0, false),
        None => (100.0, false),
    };
    format_progress_line(label, progress, max, show_ratio)
}

fn format_dynamic_progress_line(label: Option<&str>) -> RenderedChunk {
    let text = match label {
        Some(l) if l != DYNAMIC_PLACEHOLDER => format!("{l}: {DYNAMIC_PLACEHOLDER}"),
        _ => DYNAMIC_PLACEHOLDER.to_owned(),
    };
    RenderedChunk {
        text,
        kind: RenderedKind::Inline,
    }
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
    let mut suffix = format!("[{}{}] {pct}%", "█".repeat(filled), "░".repeat(10 - filled));
    if show_ratio {
        let fmt_num = |n: f64| {
            if n.fract() == 0.0 {
                format!("{}", n as i64)
            } else {
                format!("{n:.1}")
            }
        };
        suffix.push_str(&format!(" ({}/{})", fmt_num(value), fmt_num(max)));
    }
    let text = label.map_or(suffix.clone(), |l| format!("{l}: {suffix}"));
    Some(RenderedChunk {
        text,
        kind: RenderedKind::Inline,
    })
}

fn resolve_repeat_items(repeat: &Value, ctx: EvalContext<'_, '_>) -> (Vec<Value>, bool) {
    let target = repeat
        .as_object()
        .and_then(|m| m.get("statePath"))
        .unwrap_or(repeat);
    match target {
        Value::String(path) => resolve_repeat_path_str(path, ctx),
        Value::Array(arr) => take_bounded_items(arr),
        Value::Object(_) => match ctx.resolve_value(target, 0) {
            Resolved::Value(Value::Array(arr)) => {
                let cut = arr.len() > MAX_REPEAT_ITEMS;
                (arr.into_iter().take(MAX_REPEAT_ITEMS).collect(), cut)
            }
            Resolved::Value(Value::String(path)) => resolve_repeat_path_str(&path, ctx),
            Resolved::Dynamic | Resolved::Value(_) => (Vec::new(), false),
        },
        _ => (Vec::new(), false),
    }
}

fn resolve_repeat_path_str(path: &str, ctx: EvalContext<'_, '_>) -> (Vec<Value>, bool) {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return ctx
            .repeat_item
            .and_then(Value::as_array)
            .or_else(|| ctx.state.as_array())
            .map_or((Vec::new(), false), |a| take_bounded_items(a));
    }
    let looked_up = if trimmed.starts_with('/') {
        ctx.resolve_state(trimmed)
    } else {
        ctx.resolve_item(trimmed)
            .or_else(|| ctx.resolve_state(trimmed))
    };
    looked_up
        .and_then(Value::as_array)
        .map_or((Vec::new(), false), |a| take_bounded_items(a))
}

fn take_bounded_items(arr: &[Value]) -> (Vec<Value>, bool) {
    (
        arr.iter().take(MAX_REPEAT_ITEMS).cloned().collect(),
        arr.len() > MAX_REPEAT_ITEMS,
    )
}

fn extract_string_list(value: Option<&Value>) -> Vec<&str> {
    value
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |a| a.iter().filter_map(Value::as_str).collect())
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
    fn evaluates_state_repeat_item_index_template_and_strict_cond() {
        let input = r##"~~~spec
{"op":"add","path":"/root","value":"card"}
{"op":"add","path":"/elements/card","value":{"type":"Card","props":{"title":{"$template":"Sprint ${/sprint} (${/env})"}},"children":["summary","code_check","num_check","tasks"]}}
{"op":"add","path":"/elements/summary","value":{"type":"Text","props":{"text":{"$cond":{"$state":"/healthy","eq":true},"$then":"All green","$else":"Needs attention"}}}}
{"op":"add","path":"/elements/code_check","value":{"type":"Text","props":{"text":{"$cond":{"$state":"/code","eq":"1"},"$then":"Passed","$else":"Failed"}}}}
{"op":"add","path":"/elements/num_check","value":{"type":"Text","props":{"text":{"$cond":{"$state":"/code","eq":1},"$then":"WrongTypeMatch","$else":"StrictTypeMismatch"}}}}
{"op":"add","path":"/elements/tasks","value":{"type":"List","props":{"ordered":true},"repeat":{"statePath":"/tasks","key":"id"},"children":["task-row"]}}
{"op":"add","path":"/elements/task-row","value":{"type":"ListItem","props":{"title":{"$item":"title"},"trailing":{"$template":"#${$index} · ${$item/owner}"}}}}
{"op":"add","path":"/state/sprint","value":42}
{"op":"add","path":"/state/env","value":"prod"}
{"op":"add","path":"/state/healthy","value":true}
{"op":"add","path":"/state/code","value":"01"}
{"op":"add","path":"/state/tasks","value":[{"id":"a","title":"Ship fallback","owner":"alice"},{"id":"b","title":"Run CI","owner":"bob"}]}
~~~"##;

        let out = format_channel_text(input);
        assert!(out.contains("[Sprint 42 (prod)]"), "{out}");
        assert!(out.contains("All green"), "{out}");
        assert!(
            out.contains("Failed"),
            "string \"01\" must not equal \"1\": {out}"
        );
        assert!(!out.contains("Passed"), "{out}");
        assert!(
            out.contains("StrictTypeMismatch"),
            "string must not equal number: {out}"
        );
        assert!(out.contains("1. Ship fallback — #0 · alice"), "{out}");
        assert!(out.contains("2. Run CI — #1 · bob"), "{out}");
    }

    #[test]
    fn unrecognized_directives_degrade_explicitly_without_wrong_values_or_dropping_text() {
        let input = r#"```spec
{"op":"add","path":"/root","value":"root"}
{"op":"add","path":"/elements/root","value":{"type":"Stack","children":["t_fmt","m_fmt","m_comp","cond_math"]}}
{"op":"add","path":"/elements/t_fmt","value":{"type":"Text","props":{"text":{"$format":"percent","value":0.42}}}}
{"op":"add","path":"/elements/m_fmt","value":{"type":"Metric","props":{"label":"Conversion","value":{"$format":"percent","value":0.42}}}}
{"op":"add","path":"/elements/m_comp","value":{"type":"Metric","props":{"label":"Clamped","value":{"$computed":"clamp","args":{"value":150,"min":0,"max":100}}}}}
{"op":"add","path":"/elements/cond_math","value":{"type":"Text","props":{"text":{"$cond":{"$math":"add","a":1,"b":2},"$then":"Yes","$else":"No"}}}}
```"#;
        let out = format_channel_text(input);
        assert!(out.contains(DYNAMIC_PLACEHOLDER), "{out}");
        assert!(
            out.contains(&format!("- Conversion: {DYNAMIC_PLACEHOLDER}")),
            "must not emit raw 0.42 without percent unit: {out}"
        );
        assert!(
            out.contains(&format!("- Clamped: {DYNAMIC_PLACEHOLDER}")),
            "{out}"
        );
        assert!(!out.contains("0.42"), "{out}");
        assert!(!out.contains("Yes") && !out.contains("No"), "{out}");
    }

    #[test]
    fn handles_streaming_patch_ops_and_whole_json_spec() {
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
{"op":"copy","from":"/state","path":"/state/dup"}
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
    fn large_state_report_is_not_silently_truncated_and_real_overflows_emit_explicit_notice() {
        let mut large_report = String::from("```spec\n");
        large_report.push_str("{\"op\":\"add\",\"path\":\"/root\",\"value\":\"tbl\"}\n");
        large_report.push_str(
            "{\"op\":\"add\",\"path\":\"/elements/tbl\",\"value\":{\"type\":\"Table\",\"props\":{\"columns\":[\"id\",\"name\",\"status\",\"region\",\"owner\",\"note\"],\"rows\":{\"$state\":\"/rows\"}}}}\n",
        );
        let rows: Vec<Value> = (0..250)
            .map(|i| {
                serde_json::json!({
                    "id": i,
                    "name": format!("svc-{i:03}"),
                    "status": "Healthy",
                    "region": "ap-northeast-1",
                    "owner": "platform",
                    "note": "steady"
                })
            })
            .collect();
        large_report.push_str(&format!(
            "{{\"op\":\"add\",\"path\":\"/state/rows\",\"value\":{}}}\n```",
            serde_json::to_string(&rows).unwrap()
        ));
        let rendered_large = format_channel_text(&large_report);
        assert!(rendered_large.contains("svc-000"), "{rendered_large}");
        assert!(
            rendered_large.contains(TRUNCATED_NOTICE),
            "{rendered_large}"
        );
        assert!(rendered_large.len() <= MAX_RENDERED_OUTPUT_BYTES + 64);

        let mut medium_report = String::from("```spec\n");
        medium_report.push_str("{\"op\":\"add\",\"path\":\"/root\",\"value\":\"t\"}\n");
        medium_report.push_str(
            "{\"op\":\"add\",\"path\":\"/elements/t\",\"value\":{\"type\":\"Text\",\"props\":{\"text\":{\"$state\":\"/tail\"}}}}\n",
        );
        let big_meta: Vec<Value> = (0..1_200)
            .map(|i| serde_json::json!({"a": i, "b": i, "c": i, "d": i}))
            .collect();
        medium_report.push_str(&format!(
            "{{\"op\":\"add\",\"path\":\"/state/meta\",\"value\":{}}}\n",
            serde_json::to_string(&big_meta).unwrap()
        ));
        medium_report.push_str(
            "{\"op\":\"add\",\"path\":\"/state/tail\",\"value\":\"Reached tail state\"}\n```",
        );
        assert_eq!(format_channel_text(&medium_report), "Reached tail state");

        let oversized_input = format!("```spec\n{}\n```", " ".repeat(MAX_SPEC_INPUT_BYTES + 16));
        assert_eq!(format_channel_text(&oversized_input), FALLBACK_NOTICE);

        let mut too_many_elements =
            String::from("```spec\n{\"op\":\"add\",\"path\":\"/root\",\"value\":\"e0\"}\n");
        for i in 0..=MAX_SPEC_ELEMENTS {
            too_many_elements.push_str(&format!(
                "{{\"op\":\"add\",\"path\":\"/elements/e{i}\",\"value\":{{\"type\":\"Text\",\"props\":{{\"text\":\"x\"}}}}}}\n"
            ));
        }
        too_many_elements.push_str("```");
        assert_eq!(format_channel_text(&too_many_elements), FALLBACK_NOTICE);

        let big_leaf = "A".repeat(1_024);
        let mut dag =
            String::from("```spec\n{\"op\":\"add\",\"path\":\"/root\",\"value\":\"n0\"}\n");
        for i in 0..10 {
            dag.push_str(&format!(
                "{{\"op\":\"add\",\"path\":\"/elements/n{i}\",\"value\":{{\"type\":\"Stack\",\"children\":[\"n{next}\",\"n{next}\"]}}}}\n",
                next = i + 1
            ));
        }
        dag.push_str(&format!(
            "{{\"op\":\"add\",\"path\":\"/elements/n10\",\"value\":{{\"type\":\"Text\",\"props\":{{\"text\":\"{big_leaf}\"}}}}}}\n```"
        ));
        let dag_out = format_channel_text(&dag);
        assert!(dag_out.contains(TRUNCATED_NOTICE), "{dag_out}");
        assert!(dag_out.len() <= MAX_RENDERED_OUTPUT_BYTES + 64);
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
        assert!(!out.contains("Val=Block One"), "{out}");
    }

    #[test]
    fn repeat_on_card_handles_empty_filtered_items_and_preserves_non_empty_header() {
        let input = r#"```spec
{"op":"add","path":"/root","value":"stack"}
{"op":"add","path":"/elements/stack","value":{"type":"Stack","children":["card_active","card_empty","list"]}}
{"op":"add","path":"/elements/card_active","value":{"type":"Card","props":{"title":"Active Alerts"},"repeat":{"statePath":"/alerts"},"children":["alert_row"]}}
{"op":"add","path":"/elements/card_empty","value":{"type":"Card","props":{"title":"Filtered Out Card"},"slots":{"header":["hdr"]},"repeat":{"statePath":"/alerts"},"visible":{"$item":"name","eq":"NonExistent"},"children":["alert_row"]}}
{"op":"add","path":"/elements/hdr","value":{"type":"Text","props":{"text":"Should not leak"}}}
{"op":"add","path":"/elements/alert_row","value":{"type":"StatusLine","props":{"label":{"$item":"name"},"status":"warning"}}}
{"op":"add","path":"/elements/list","value":{"type":"List","props":{"ordered":true},"repeat":{"statePath":"/tasks"},"visible":{"$item":"open","eq":true},"children":["task_txt"]}}
{"op":"add","path":"/elements/task_txt","value":{"type":"Text","props":{"text":{"$item":"title"}}}}
{"op":"add","path":"/state/alerts","value":[{"name":"CPU"},{"name":"Disk"}]}
{"op":"add","path":"/state/tasks","value":[{"title":"Closed","open":false},{"title":"Open A","open":true},{"title":"Open B","open":true}]}
```"#;
        let out = format_channel_text(input);
        assert!(out.contains("[Active Alerts]\n⚠ CPU\n⚠ Disk"), "{out}");
        assert!(!out.contains("Filtered Out Card"), "{out}");
        assert!(!out.contains("Should not leak"), "{out}");
        assert!(out.contains("1. Open A\n2. Open B"), "{out}");
        assert!(!out.contains("Closed"), "{out}");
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

        let solo_callout = r#"```spec
{"op":"add","path":"/root","value":"c"}
{"op":"add","path":"/elements/c","value":{"type":"Callout","props":{"type":"tip","title":"Tip"}}}
```"#;
        assert_eq!(format_channel_text(solo_callout), FALLBACK_NOTICE);
    }

    #[test]
    fn nested_repeat_dynamic_state_path_dynamic_list_ordered_tab_repeat_and_object_scalars() {
        let input = r#"```spec
{"op":"add","path":"/root","value":"root"}
{"op":"add","path":"/elements/root","value":{"type":"Stack","children":["groups","matrix","tabs","tbl","generic_col","closed_dlg"]}}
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
{"op":"add","path":"/elements/generic_col","value":{"type":"Collapsible","props":{"title":"Extra Notes"},"children":["col_txt"]}}
{"op":"add","path":"/elements/col_txt","value":{"type":"Text","props":{"text":"Inside collapsible"}}}
{"op":"add","path":"/elements/closed_dlg","value":{"type":"Dialog","props":{"title":"Hidden Modal","openPath":"/closed"},"children":["dlg_hidden"]}}
{"op":"add","path":"/elements/dlg_hidden","value":{"type":"Text","props":{"text":"Should not render"}}}
{"op":"add","path":"/state/useOrdered","value":true}
{"op":"add","path":"/state/closed","value":false}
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
        assert!(out.contains("Extra Notes\nInside collapsible"), "{out}");
        assert!(!out.contains("Hidden Modal"), "{out}");
    }

    #[test]
    fn cond_with_dynamic_rhs_degrades_instead_of_taking_else_and_visible_fails_closed() {
        let input = r#"```spec
{"op":"add","path":"/root","value":"root"}
{"op":"add","path":"/elements/root","value":{"type":"Stack","children":["quota","eq_cmp","hidden_banner","and_cond"]}}
{"op":"add","path":"/elements/quota","value":{"type":"Metric","props":{"label":"Quota","value":{"$cond":{"$state":"/used","gt":{"$math":"multiply","a":100,"b":0.8}},"$then":"Near limit","$else":"Healthy"}}}}
{"op":"add","path":"/elements/eq_cmp","value":{"type":"Text","props":{"text":{"$cond":{"$state":"/used","neq":{"$computed":"threshold"}},"$then":"Changed","$else":"Same"}}}}
{"op":"add","path":"/elements/hidden_banner","value":{"type":"Text","visible":{"$state":"/used","gt":{"$math":"multiply","a":100,"b":0.8}},"props":{"text":"Should stay hidden"}}}
{"op":"add","path":"/elements/and_cond","value":{"type":"Text","props":{"text":{"$cond":{"$and":[{"$state":"/used","gt":50},{"$state":"/used","lte":{"$math":"multiply","a":100,"b":0.95}}]},"$then":"In range","$else":"Out of range"}}}}
{"op":"add","path":"/state/used","value":90}
```"#;
        let out = format_channel_text(input);
        assert!(
            out.contains(&format!("- Quota: {DYNAMIC_PLACEHOLDER}")),
            "{out}"
        );
        assert!(
            !out.contains("Healthy"),
            "must not fall through to $else: {out}"
        );
        assert!(!out.contains("Near limit"), "{out}");
        assert!(!out.contains("Changed") && !out.contains("Same"), "{out}");
        assert!(
            !out.contains("Should stay hidden"),
            "visible must fail closed: {out}"
        );
        assert!(
            !out.contains("In range") && !out.contains("Out of range"),
            "$and with dynamic clause must degrade: {out}"
        );
    }

    #[test]
    fn progress_and_progress_bar_with_dynamic_operands_degrade_without_defaulting_max() {
        let input = r#"```spec
{"op":"add","path":"/root","value":"root"}
{"op":"add","path":"/elements/root","value":{"type":"Stack","children":["pb_labeled","pb_unlabeled","p_dyn_max","p_dyn_val","pb_static"]}}
{"op":"add","path":"/elements/pb_labeled","value":{"type":"ProgressBar","props":{"label":"Tasks","progress":8,"total":{"$computed":"count","path":"/tasks"}}}}
{"op":"add","path":"/elements/pb_unlabeled","value":{"type":"ProgressBar","props":{"progress":8,"total":{"$math":"add","a":8,"b":2}}}}
{"op":"add","path":"/elements/p_dyn_max","value":{"type":"Progress","props":{"label":"Quota","value":8,"max":{"$math":"multiply","a":10,"b":2}}}}
{"op":"add","path":"/elements/p_dyn_val","value":{"type":"Progress","props":{"label":"Score","value":{"$computed":"avg"},"max":10}}}
{"op":"add","path":"/elements/pb_static","value":{"type":"ProgressBar","props":{"label":"Done","progress":3,"total":4}}}
```"#;
        let out = format_channel_text(input);
        assert!(
            out.contains(&format!("Tasks: {DYNAMIC_PLACEHOLDER}")),
            "{out}"
        );
        assert!(
            out.contains(&format!("Quota: {DYNAMIC_PLACEHOLDER}")),
            "{out}"
        );
        assert!(
            out.contains(&format!("Score: {DYNAMIC_PLACEHOLDER}")),
            "{out}"
        );
        assert!(
            out.lines().any(|line| line.trim() == DYNAMIC_PLACEHOLDER),
            "unlabeled dynamic ProgressBar must render placeholder: {out}"
        );
        assert!(
            !out.contains("8%"),
            "must never fall back to max=100 and compute bogus 8%: {out}"
        );
        assert!(out.contains("Done: [████████░░] 75% (3/4)"), "{out}");
    }

    #[test]
    fn oversized_table_short_circuits_at_output_budget() {
        let rows: Vec<Value> = (0..2_000)
            .map(|i| {
                serde_json::json!([
                    format!("service-{i:04}"),
                    "healthy",
                    "payload-padding-0123456789"
                ])
            })
            .collect();
        let rows_json = serde_json::to_string(&rows).unwrap();
        let table_patch = format!(
            r#"{{"op":"add","path":"/elements/tbl","value":{{"type":"Table","props":{{"columns":["Service","Status","Details"],"rows":{rows_json}}}}}}}"#
        );
        let input = format!(
            "```spec
{}
{table_patch}
{}
```",
            r#"{"op":"add","path":"/root","value":"tbl"}"#,
            r#"{"op":"add","path":"/state/noop","value":true}"#
        );
        let out = format_channel_text(&input);
        assert!(out.contains("| Service | Status | Details |"), "{out}");
        assert!(out.contains("service-0000"), "{out}");
        assert!(!out.contains("service-1999"), "{out}");
        assert!(out.contains(TRUNCATED_NOTICE), "{out}");
        assert!(out.len() <= MAX_RENDERED_OUTPUT_BYTES + TRUNCATED_NOTICE.len() + 64);
    }
}
