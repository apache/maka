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

use maka_workspace_api::computer::ComputerWindowSummary;
use serde_json::{Value, json};

const MAX_UNINDEXED_READONLY_TEXT: usize = 40;
const MAX_WINDOW_SUMMARY: usize = 20;
const MAX_WINDOW_TITLE_CHARS: usize = 80;

pub(super) struct RawElement<H> {
    pub(super) handle: Option<H>,
    pub(super) role: String,
    pub(super) name: String,
    pub(super) point: [f64; 2],
    pub(super) value: Option<String>,
    pub(super) checked: Option<bool>,
    pub(super) focused: bool,
    /// True when the native accessibility node exposes an interactive action or
    /// control pattern (or when the backend cannot prove absence of actions).
    pub(super) has_interactive_action: bool,
    pub(super) bounds: [i32; 4],
}

fn truncate_summary_text(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    if max_chars <= 3 {
        return trimmed.chars().take(max_chars).collect();
    }
    let mut out: String = trimmed.chars().take(max_chars - 3).collect();
    out.push_str("...");
    out
}

fn is_readonly_text_role(role: &str) -> bool {
    matches!(role, "AXStaticText" | "AXHeading" | "Text" | "StatusBar")
        || matches!(
            role.to_ascii_lowercase().as_str(),
            "label" | "static" | "heading" | "status bar"
        )
}

fn is_container_role(role: &str) -> bool {
    matches!(
        role,
        "AXCell"
            | "AXRow"
            | "AXGroup"
            | "AXGenericElement"
            | "AXWebArea"
            | "AXScrollArea"
            | "AXSplitGroup"
            | "AXLayoutArea"
            | "AXLayoutItem"
            | "AXList"
            | "AXOutline"
            | "AXTable"
            | "AXColumn"
            | "AXToolbar"
            | "AXUnknown"
            | "AXSection"
            | "AXDocument"
            | "Group"
            | "Pane"
            | "DataItem"
            | "Table"
            | "List"
            | "Tree"
            | "Custom"
            | "Header"
            | "Document"
            | "ToolBar"
            | "DataGrid"
    ) || matches!(
        role.to_ascii_lowercase().as_str(),
        "panel"
            | "filler"
            | "table cell"
            | "table row"
            | "list"
            | "table"
            | "tree"
            | "scroll pane"
            | "split pane"
            | "document web"
            | "frame"
            | "grouping"
            | "section"
            | "unknown"
    )
}

#[cfg(any(test, target_os = "macos"))]
pub(super) fn macos_has_interactive_action(actions: &[String], has_custom: bool) -> bool {
    has_custom || actions.iter().any(|a| a != "AXShowMenu")
}

#[cfg(any(test, target_os = "linux"))]
pub(super) fn linux_has_interactive_action(actions: &[String]) -> bool {
    actions.iter().any(|a| {
        let lc = a.to_ascii_lowercase();
        lc != "show-menu" && lc != "show menu"
    })
}

fn is_empty_container(
    role: &str,
    name: &str,
    value: Option<&str>,
    checked: Option<bool>,
    focused: bool,
    has_interactive_action: bool,
) -> bool {
    !has_interactive_action
        && is_container_role(role)
        && name.trim().is_empty()
        && value.is_none()
        && checked.is_none()
        && !focused
}

pub(super) fn compact_elements<H, F>(
    raw: impl IntoIterator<Item = RawElement<H>>,
    mut retain: F,
) -> Vec<Value>
where
    F: FnMut(H) -> String,
{
    let mut elements = Vec::new();
    let mut readonly_text = 0usize;

    for el in raw {
        let name = if el.name.trim().is_empty() {
            String::new()
        } else {
            el.name
        };
        let value = el.value.filter(|v| !v.is_empty() && v != &name);

        if let Some(handle) = el.handle {
            if is_empty_container(
                &el.role,
                &name,
                value.as_deref(),
                el.checked,
                el.focused,
                el.has_interactive_action,
            ) {
                continue;
            }
            let mut entry = serde_json::Map::new();
            entry.insert("id".into(), json!(retain(handle)));
            entry.insert("role".into(), json!(el.role));
            if !name.is_empty() {
                entry.insert("name".into(), json!(name));
            }
            entry.insert("point".into(), json!(el.point));
            if let Some(v) = value {
                entry.insert("value".into(), json!(v));
            }
            if let Some(c) = el.checked {
                entry.insert("checked".into(), json!(c));
            }
            if el.focused {
                entry.insert("focused".into(), json!(true));
            }
            entry.insert("bounds".into(), json!(el.bounds));
            elements.push(Value::Object(entry));
        } else if readonly_text < MAX_UNINDEXED_READONLY_TEXT
            && is_readonly_text_role(&el.role)
            && (value.is_some() || !name.is_empty())
        {
            readonly_text += 1;
            let mut entry = serde_json::Map::new();
            entry.insert("role".into(), json!(el.role));
            if !name.is_empty() {
                entry.insert("name".into(), json!(name));
            }
            entry.insert("point".into(), json!(el.point));
            if let Some(v) = value {
                entry.insert("value".into(), json!(v));
            }
            entry.insert("bounds".into(), json!(el.bounds));
            elements.push(Value::Object(entry));
        }
    }

    elements
}

pub(super) fn summarize_windows(
    windows: impl IntoIterator<Item = (u64, String, String)>,
) -> Vec<ComputerWindowSummary> {
    windows
        .into_iter()
        .take(MAX_WINDOW_SUMMARY)
        .map(|(id, app, title)| ComputerWindowSummary {
            id: format!("w{id}"),
            app: truncate_summary_text(&app, MAX_WINDOW_TITLE_CHARS),
            title: truncate_summary_text(&title, MAX_WINDOW_TITLE_CHARS),
        })
        .collect()
}

#[cfg(any(test, target_os = "macos"))]
pub(super) fn window_unavailable_reply(
    results: Vec<Value>,
    error: impl Into<String>,
    windows: Vec<ComputerWindowSummary>,
) -> Value {
    let executed = results.len();
    json!({
        "executed": executed,
        "stop": { "reason": "window_unavailable", "nextStep": executed },
        "results": results,
        "elements": [],
        "windows": windows,
        "error": error.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_workspace_api::computer::ComputerReply;

    #[test]
    fn lossless_compaction_drops_empty_containers_and_empty_names_while_preserving_text_and_geometry()
     {
        let long_text = "Unread meeting summary with full details ".repeat(12); // ~492 chars
        let mut raw = Vec::new();
        // 146 empty AXCell shells with only passive chrome (no interactive action)
        for i in 0..146 {
            raw.push(RawElement {
                handle: Some(2000 + i),
                role: "AXCell".into(),
                name: "   ".into(),
                point: [25.0, i as f64 * 20.0 + 10.0],
                value: None,
                checked: None,
                focused: false,
                has_interactive_action: false,
                bounds: [0, i as i32 * 20, 50, 20],
            });
        }
        // 21 empty AXRow shells without interactive actions + 2 named AXRow entries
        for i in 0..21 {
            raw.push(RawElement {
                handle: Some(3000 + i),
                role: "AXRow".into(),
                name: String::new(),
                point: [400.0, i as f64 * 20.0 + 10.0],
                value: None,
                checked: None,
                focused: false,
                has_interactive_action: false,
                bounds: [0, i as i32 * 20, 800, 24],
            });
        }
        for i in 0..2 {
            raw.push(RawElement {
                handle: Some(3500 + i),
                role: "AXRow".into(),
                name: format!("Row {i}: {long_text}"),
                point: [400.0, i as f64 * 24.0 + 12.0],
                value: None,
                checked: None,
                focused: false,
                has_interactive_action: false,
                bounds: [0, i as i32 * 24, 800, 24],
            });
        }
        // Indexed AXStaticText nodes with long text must be preserved losslessly
        for i in 0..50 {
            raw.push(RawElement {
                handle: Some(1000 + i),
                role: "AXStaticText".into(),
                name: format!("Text {i}: {long_text}"),
                point: [210.0, i as f64 * 20.0 + 9.0],
                value: None,
                checked: None,
                focused: false,
                has_interactive_action: false,
                bounds: [10, i as i32 * 20, 400, 18],
            });
        }
        // Interactive controls including unnamed icon buttons and long values
        for i in 0..20 {
            raw.push(RawElement {
                handle: Some(4000 + i),
                role: if i % 2 == 0 {
                    "AXButton"
                } else {
                    "AXTextField"
                }
                .into(),
                name: if i % 2 == 0 {
                    String::new()
                } else {
                    format!("Field {i}")
                },
                point: [60.0, i as f64 * 20.0 + 12.0],
                value: (i % 2 == 1).then(|| format!("Val {i}: {long_text}")),
                checked: None,
                focused: i == 1,
                has_interactive_action: true,
                bounds: [20, i as i32 * 20, 80, 24],
            });
        }

        let mut next = 0usize;
        let elements = compact_elements(raw, |_h| {
            next += 1;
            format!("@{next}")
        });

        let cell_count = elements.iter().filter(|e| e["role"] == "AXCell").count();
        let row_count = elements.iter().filter(|e| e["role"] == "AXRow").count();
        let static_count = elements
            .iter()
            .filter(|e| e["role"] == "AXStaticText")
            .count();
        let button_count = elements.iter().filter(|e| e["role"] == "AXButton").count();
        let field_count = elements
            .iter()
            .filter(|e| e["role"] == "AXTextField")
            .count();

        assert_eq!(cell_count, 0, "empty AXCell containers must be filtered");
        assert_eq!(row_count, 2, "only named AXRow containers remain");
        assert_eq!(static_count, 50, "indexed AXStaticText must not be dropped");
        assert_eq!(button_count, 10, "unnamed icon buttons must be kept");
        assert_eq!(field_count, 10);
        assert_eq!(next, elements.len());

        // Long text is preserved verbatim without truncation.
        assert_eq!(
            elements[0]["name"].as_str().unwrap(),
            format!("Row 0: {long_text}")
        );
        let field = elements
            .iter()
            .find(|e| e["role"] == "AXTextField")
            .unwrap();
        assert_eq!(
            field["value"].as_str().unwrap(),
            format!("Val 1: {long_text}")
        );

        for el in &elements {
            assert!(el.get("point").is_some(), "point must be preserved");
            assert!(el.get("bounds").is_some(), "bounds must be preserved");
            if let Some(name) = el.get("name") {
                assert!(
                    !name.as_str().unwrap().is_empty(),
                    "empty name must be omitted"
                );
            }
        }
        // Unnamed buttons omit the name key completely.
        let unnamed_btn = elements.iter().find(|e| e["role"] == "AXButton").unwrap();
        assert!(unnamed_btn.get("name").is_none());

        // Deserializes cleanly into ComputerReply and round-trips without empty name.
        let reply_json = json!({
            "target": "w42",
            "executed": 0,
            "results": [],
            "elements": elements,
        });
        let reply: ComputerReply = serde_json::from_value(reply_json).unwrap();
        assert_eq!(reply.elements.len(), 72);
        let reserialized = serde_json::to_value(reply).unwrap();
        let btn_out = reserialized["elements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["role"] == "AXButton")
            .unwrap();
        assert!(btn_out.get("name").is_none());
    }

    #[test]
    fn unnamed_containers_with_native_interactive_actions_are_preserved() {
        let raw = vec![
            // macOS unnamed AXGroup with custom action / AXPress
            RawElement {
                handle: Some(1),
                role: "AXGroup".into(),
                name: String::new(),
                point: [40.0, 40.0],
                value: None,
                checked: None,
                focused: false,
                has_interactive_action: true,
                bounds: [0, 0, 80, 80],
            },
            // Windows UIA unnamed Custom exposing InvokePattern
            RawElement {
                handle: Some(2),
                role: "Custom".into(),
                name: String::new(),
                point: [120.0, 40.0],
                value: None,
                checked: None,
                focused: false,
                has_interactive_action: true,
                bounds: [80, 0, 80, 80],
            },
            // Windows UIA unnamed DataItem exposing SelectionItemPattern
            RawElement {
                handle: Some(3),
                role: "DataItem".into(),
                name: String::new(),
                point: [200.0, 40.0],
                value: None,
                checked: None,
                focused: false,
                has_interactive_action: true,
                bounds: [160, 0, 80, 80],
            },
            // Pure actionless empty AXGroup shell: safe to drop
            RawElement {
                handle: Some(4),
                role: "AXGroup".into(),
                name: String::new(),
                point: [280.0, 40.0],
                value: None,
                checked: None,
                focused: false,
                has_interactive_action: false,
                bounds: [240, 0, 80, 80],
            },
        ];

        let mut next = 0usize;
        let elements = compact_elements(raw, |_| {
            next += 1;
            format!("@{next}")
        });
        let roles: Vec<&str> = elements
            .iter()
            .map(|e| e["role"].as_str().unwrap())
            .collect();
        assert_eq!(roles, vec!["AXGroup", "Custom", "DataItem"]);
        assert_eq!(next, 3);
    }

    #[test]
    fn scrollable_unnamed_containers_remain_addressable_while_menu_only_shells_drop() {
        assert!(macos_has_interactive_action(
            &["AXShowMenu".into(), "AXScrollToVisible".into()],
            false
        ));
        assert!(!macos_has_interactive_action(&["AXShowMenu".into()], false));
        assert!(linux_has_interactive_action(&[
            "show-menu".into(),
            "scroll".into()
        ]));
        assert!(!linux_has_interactive_action(&["show-menu".into()]));

        let raw = vec![
            RawElement {
                handle: Some(10),
                role: "AXScrollArea".into(),
                name: String::new(),
                point: [200.0, 200.0],
                value: None,
                checked: None,
                focused: false,
                has_interactive_action: macos_has_interactive_action(
                    &["AXShowMenu".into(), "AXScrollToVisible".into()],
                    false,
                ),
                bounds: [0, 0, 400, 400],
            },
            RawElement {
                handle: Some(11),
                role: "AXCell".into(),
                name: String::new(),
                point: [20.0, 20.0],
                value: None,
                checked: None,
                focused: false,
                has_interactive_action: macos_has_interactive_action(&["AXShowMenu".into()], false),
                bounds: [0, 0, 40, 40],
            },
        ];

        let mut next = 0usize;
        let elements = compact_elements(raw, |_| {
            next += 1;
            format!("@{next}")
        });
        assert_eq!(elements.len(), 1);
        assert_eq!(elements[0]["role"], "AXScrollArea");
        assert_eq!(elements[0]["id"], "@1");
    }

    #[test]
    fn window_unavailable_reply_includes_capped_visible_window_summaries() {
        let raw_windows: Vec<_> = (1..=30u64)
            .map(|i| {
                (
                    i,
                    format!("App{i}"),
                    if i == 1 {
                        "超长窗口标题".repeat(30)
                    } else if i == 2 {
                        "   ".into()
                    } else {
                        format!("Doc {i}")
                    },
                )
            })
            .collect();
        let summaries = summarize_windows(raw_windows);
        assert_eq!(summaries.len(), MAX_WINDOW_SUMMARY);
        assert_eq!(summaries[0].id, "w1");
        assert_eq!(summaries[0].app, "App1");
        assert_eq!(summaries[0].title.chars().count(), MAX_WINDOW_TITLE_CHARS);
        assert!(summaries[0].title.ends_with("..."));
        assert!(summaries[1].title.is_empty());

        let reply_json = window_unavailable_reply(vec![], "Window closed", summaries);
        assert_eq!(reply_json["stop"]["reason"], "window_unavailable");
        assert_eq!(
            reply_json["windows"].as_array().unwrap().len(),
            MAX_WINDOW_SUMMARY
        );
        assert!(reply_json["windows"][1].get("title").is_none());

        let parsed: ComputerReply = serde_json::from_value(reply_json).unwrap();
        assert_eq!(parsed.windows.as_ref().unwrap().len(), MAX_WINDOW_SUMMARY);
        assert_eq!(parsed.windows.as_ref().unwrap()[0].id, "w1");
    }
}
