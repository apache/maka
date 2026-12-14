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

use super::{DomElement, ElementRef, dialogs::ActiveDialog, failed};
use cua_driver_core::browser::JsonStringLiteral;
use maka_agent_facts::{language::Language, tools::ToolError};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

// Indices identify nodes, not their current row positions. Removed indices
// cannot acquire a new meaning, including after navigation or reconnection.
#[derive(Default)]
pub(super) struct Projection {
    document: String,
    indices: HashMap<String, u64>,
    next: u64,
}

impl Projection {
    pub(super) fn begin_dom(&mut self, document: &str) {
        if self.document != document {
            self.document = document.into();
            self.indices.clear();
        }
        if self
            .indices
            .keys()
            .filter(|key| key.starts_with("dom-cua:"))
            .count()
            > 5_000
        {
            self.indices.retain(|key, _| !key.starts_with("dom-cua:"));
        }
    }
    pub(super) fn dom_reference(
        &mut self,
        document: &str,
        element: &DomElement,
    ) -> Result<u64, ToolError> {
        if self.document != document {
            self.document = document.into();
            self.indices.clear();
        }
        let frame = element
            .frame
            .as_ref()
            .ok_or_else(|| failed("DOM node lacks its frame identity"))?;
        let key = format!("dom-cua:{}:{}:{}", frame.id, frame.loader, element.backend);
        if let Some(index) = self.indices.get(&key) {
            return Ok(*index);
        }
        // DOM CUA exposes nonempty decimal strings; retain the one existing
        // monotonic allocator so a retired AX/DOM reference cannot alias.
        self.next = self.next.max(1);
        let index = self.next;
        self.next = index
            .checked_add(1)
            .filter(|next| *next <= 9_007_199_254_740_991)
            .ok_or_else(|| failed("browser reference index limit reached; reset Cua"))?;
        self.indices.insert(key, index);
        Ok(index)
    }
    pub(super) fn render(
        &mut self,
        document: &str,
        nodes: &[Value],
        language: Language,
    ) -> Result<(String, HashMap<u64, ElementRef>), ToolError> {
        self.render_nodes(document, nodes, None, language)
    }

    // Only this trusted synthetic tree can supply an already quoted root name.
    // Ordinary CDP nodes cannot select this path using a field or a node ID.
    pub(super) fn render_dialog(
        &mut self,
        document: &str,
        dialog: &ActiveDialog,
        title: &JsonStringLiteral,
        language: Language,
    ) -> Result<(String, HashMap<u64, ElementRef>), ToolError> {
        if let Ok(title) = title.strict_scalar() {
            return self.render(document, &dialog.ax_nodes(&title), language);
        }
        // This internal empty name has no output authority. The actual title
        // remains the validated literal, inserted at the existing quoted slot.
        let nodes = dialog.ax_nodes("");
        let root = format!("javascript-dialog:{}:root", dialog.metadata.id);
        self.render_nodes(
            document,
            &nodes,
            Some(DialogRootName { id: &root, title }),
            language,
        )
    }

    fn render_nodes(
        &mut self,
        document: &str,
        nodes: &[Value],
        dialog_root_name: Option<DialogRootName<'_>>,
        language: Language,
    ) -> Result<(String, HashMap<u64, ElementRef>), ToolError> {
        if self.document != document {
            self.document = document.to_owned();
            self.indices.clear();
        }
        let nodes: HashMap<&str, &Value> = nodes
            .iter()
            .filter_map(|node| Some((node["nodeId"].as_str()?, node)))
            .collect();
        let mut walk = Walk {
            projection: self,
            nodes: &nodes,
            seen: HashSet::new(),
            retained: HashSet::new(),
            rows: Vec::new(),
            refs: HashMap::new(),
            dialog_root_name,
        };
        // CDP supplies parents before children. Sort root IDs for a stable
        // presentation rather than relying on HashMap iteration order.
        let mut roots: Vec<_> = nodes
            .iter()
            .filter(|(_, node)| {
                node["parentId"]
                    .as_str()
                    .is_none_or(|id| !nodes.contains_key(id))
            })
            .map(|(id, _)| *id)
            .collect();
        roots.sort_unstable();
        for root in roots {
            walk.visit(root, 0, "", language)?;
        }
        walk.projection
            .indices
            .retain(|key, _| key.starts_with("dom-cua:") || walk.retained.contains(key));
        Ok((walk.rows.join("\n"), walk.refs))
    }
}

struct DialogRootName<'a> {
    id: &'a str,
    title: &'a JsonStringLiteral,
}

// serde_json's byte visitor decodes JSON strings to WTF-8, preserving lone
// surrogate units. JSON parsing and escape validation stay in that library.
fn canonical_dialog_name(title: &JsonStringLiteral) -> Result<String, ToolError> {
    struct Bytes;
    impl<'de> serde::de::Visitor<'de> for Bytes {
        type Value = Vec<u8>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a JSON string")
        }

        fn visit_bytes<E: serde::de::Error>(self, bytes: &[u8]) -> Result<Self::Value, E> {
            Ok(bytes.to_vec())
        }
    }

    let mut deserializer = serde_json::Deserializer::from_str(title.json());
    let bytes = serde::Deserializer::deserialize_bytes(&mut deserializer, Bytes).map_err(failed)?;
    let mut remaining = bytes.as_slice();
    let mut quoted = String::from("\"");
    while !remaining.is_empty() {
        let (scalar, rest) = match std::str::from_utf8(remaining) {
            Ok(scalar) => (scalar, &[][..]),
            Err(error) => {
                let (scalar, rest) = remaining.split_at(error.valid_up_to());
                (std::str::from_utf8(scalar).map_err(failed)?, rest)
            }
        };
        let encoded = serde_json::to_string(scalar).map_err(failed)?;
        // A serialized str always has these two ASCII quote delimiters.
        quoted.push_str(&encoded[1..encoded.len() - 1]);
        if rest.is_empty() {
            break;
        }
        match rest {
            [0xed, second @ 0xa0..=0xbf, third @ 0x80..=0xbf, tail @ ..] => {
                let unit = 0xd000 | (u16::from(*second & 0x3f) << 6) | u16::from(*third & 0x3f);
                quoted.push_str(&format!("\\u{unit:04x}"));
                remaining = tail;
            }
            _ => return Err(failed("decoded dialog title contains invalid WTF-8")),
        }
    }
    quoted.push('"');
    Ok(quoted)
}

struct Walk<'a> {
    projection: &'a mut Projection,
    nodes: &'a HashMap<&'a str, &'a Value>,
    seen: HashSet<&'a str>,
    retained: HashSet<String>,
    rows: Vec<String>,
    refs: HashMap<u64, ElementRef>,
    dialog_root_name: Option<DialogRootName<'a>>,
}
impl<'a> Walk<'a> {
    fn visit(
        &mut self,
        id: &'a str,
        depth: usize,
        parent_name: &'a str,
        language: Language,
    ) -> Result<(), ToolError> {
        let mut pending = vec![(id, depth, parent_name)];
        while let Some((id, depth, parent_name)) = pending.pop() {
            if !self.seen.insert(id) {
                continue;
            }
            let Some(node) = self.nodes.get(id).copied() else {
                continue;
            };
            let role = node["role"]["value"].as_str().unwrap_or("unknown");
            if role == "InlineTextBox" {
                continue;
            }
            let name = node["name"]["value"].as_str().unwrap_or("");
            let content = &node["value"]["value"];
            let transparent = node["ignored"] == true
                || (matches!(role, "generic" | "none" | "LabelText")
                    && name.is_empty()
                    && node["actions"].as_array().is_none_or(Vec::is_empty))
                || (role == "StaticText" && !name.is_empty() && name == parent_name);
            let mut child_depth = depth;
            if !transparent {
                let scope = node["makaFrame"]
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let loader = node["makaFrame"]
                    .get("loader")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let identity = node["backendDOMNodeId"]
                    .as_u64()
                    .map(|id| format!("{scope}:{loader}:dom:{id}"))
                    .unwrap_or_else(|| format!("ax:{id}"));
                let index = if let Some(index) = self.projection.indices.get(&identity) {
                    *index
                } else {
                    let index = self.projection.next;
                    self.projection.next = index
                        .checked_add(1)
                        .filter(|next| *next <= 9_007_199_254_740_991)
                        .ok_or_else(|| {
                            failed(crate::language::i18n_catalog::browser::ax_index_limit(
                                language,
                            ))
                        })?;
                    self.projection.indices.insert(identity.clone(), index);
                    index
                };
                self.retained.insert(identity);
                if let Some(dialog) = node.get("makaDialog") {
                    self.refs.insert(
                        index,
                        ElementRef::Dialog(serde_json::from_value(dialog.clone()).map_err(failed)?),
                    );
                } else if let Some(backend) = node["backendDOMNodeId"].as_u64() {
                    self.refs.insert(
                        index,
                        ElementRef::Dom(DomElement {
                            backend,
                            frame: serde_json::from_value(node["makaFrame"].clone()).ok(),
                        }),
                    );
                }
                let quoted_name = if let Some(root) = self
                    .dialog_root_name
                    .as_ref()
                    .filter(|root| root.id == id && role == "RootWebArea")
                {
                    canonical_dialog_name(root.title)?
                } else {
                    json!(name).to_string()
                };
                let mut row = format!("{}{index} {role} {quoted_name}", "  ".repeat(depth));
                if !content.is_null() && content != "" {
                    row.push_str(&format!(" value={content}"));
                }
                if let Some(actions) = node
                    .get("actions")
                    .filter(|value| value.as_array().is_some_and(|actions| !actions.is_empty()))
                {
                    row.push_str(&format!(" actions={actions}"));
                }
                if let Some(properties) = node["properties"].as_array() {
                    for property in properties {
                        let key = property["name"].as_str().unwrap_or("");
                        let value = &property["value"]["value"];
                        match key {
                            "disabled" | "focused" | "readonly" | "required" | "busy"
                                if value == true =>
                            {
                                row.push_str(&format!(" [{key}]"));
                            }
                            "checked" | "selected" | "expanded" if !value.is_null() => {
                                row.push_str(&format!(" [{key}={value}]"));
                            }
                            _ => {}
                        }
                    }
                }
                self.rows.push(row);
                child_depth += 1;
            }
            let child_name = if transparent { parent_name } else { name };
            if let Some(children) = node["childIds"].as_array() {
                for child in children.iter().rev() {
                    if let Some(child) = child.as_str() {
                        pending.push((child, child_depth, child_name));
                    }
                }
            }
        }
        Ok(())
    }
}
