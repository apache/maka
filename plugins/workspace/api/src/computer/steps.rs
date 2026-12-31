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

use super::*;
use maka_agent_facts::tool_output::ImageOutput;
use std::collections::VecDeque;
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
pub enum DesktopTarget {
    Name(String),
    Window {
        app: Option<String>,
        #[serde(rename = "windowId")]
        window_id: Option<u32>,
    },
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DesktopRequest {
    /// Target window ("w<id>", app name, or { app, windowId }) or "screen". Omit to reuse the current target or frontmost window.
    pub target: Option<DesktopTarget>,
    /// Latest observation ID from a prior reply; aborts with stale_observation if the target changed.
    pub observation: Option<String>,
    /// Sequential steps; stops automatically on context change or user input. Omit to observe the target.
    #[serde(default)]
    pub steps: VecDeque<DesktopStep>,
    /// Post-batch capture mode ("auto" returns screenshot + AX elements; "none" skips capture and frame emission).
    #[serde(default)]
    pub observe: DesktopObserve,
}

#[derive(Default, Serialize, Deserialize, JsonSchema, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DesktopObserve {
    #[default]
    Auto,
    Screenshot,
    Ax,
    Both,
    None,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "op",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum DesktopStep {
    Apps,
    Windows,
    Open {
        app: String,
    },
    Observe {
        #[serde(default)]
        include: DesktopObserve,
    },
    /// Move the pointer to an element or coordinate (hover menus, tooltips, aiming, or drawing while mouse is held).
    Move {
        target: Target,
    },
    Click {
        target: Target,
        #[serde(default)]
        button: Button,
        #[schemars(range(min = 1, max = 3))]
        count: Option<u8>,
    },
    Type {
        text: String,
        target: Option<Target>,
        #[serde(default)]
        clear: bool,
        #[serde(default)]
        submit: bool,
    },
    Press {
        /// Key or chord, e.g. "Enter", "Escape", "cmd+l", "ctrl+shift+p".
        keys: String,
        /// Optional hold duration in milliseconds before release.
        duration_ms: Option<u64>,
    },
    Hold {
        /// Key or mouse button to hold within this batch (e.g. "shift", "cmd", "mouse_left"); auto-released on batch end.
        target: String,
        /// Optional element or [x, y] coordinate to move to before pressing a mouse button.
        at: Option<Target>,
    },
    Release {
        /// Previously held key or mouse button to release.
        target: String,
    },
    Scroll {
        /// Horizontal scroll delta in logical pixels.
        #[serde(default)]
        dx: i32,
        /// Vertical scroll delta in logical pixels (positive scrolls down).
        dy: i32,
        target: Option<Target>,
    },
    Drag {
        /// Drag start (used with to, or prepended before path).
        from: Option<Target>,
        /// Drag end (used with from, or appended after path).
        to: Option<Target>,
        /// Ordered waypoints for a single continuous stroke without releasing the mouse button.
        path: Option<Vec<Target>>,
    },
    Inspect {
        /// Logical pixel crop rectangle [x, y, width, height] within the current frame.
        rect: [u32; 4],
    },
    Wait {
        ms: u64,
    },
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserRequest {
    /// Attached tab handle (from reply.target or tabs.attach). Omit to reuse the active tab.
    pub target: Option<String>,
    /// Latest observation ID from a prior reply; aborts with stale_observation if the document changed.
    pub observation: Option<String>,
    /// Steps run in order and stop on navigation or changes to the document, dialog, tab visibility, or geometry. Same-page clicks may go undetected. Omit to observe the active tab.
    #[serde(default)]
    pub steps: VecDeque<BrowserStep>,
    /// Post-batch capture mode ("auto" returns screenshot + DOM elements; "none" skips capture and frame emission).
    #[serde(default)]
    pub observe: BrowserInclude,
}

#[derive(Default, Serialize, Deserialize, JsonSchema, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BrowserInclude {
    #[default]
    Auto,
    Screenshot,
    Dom,
    Both,
    None,
}
#[derive(Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "ComputerTabs")]
pub enum Tabs {
    #[default]
    List,
    Attach,
    Release,
}

/// Element handle "@<id>" from the latest observation, or [x, y] logical screenshot coordinates (top-left origin).
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
#[schemars(rename = "ComputerTarget")]
pub enum Target {
    Id(String),
    Point(#[serde(deserialize_with = "deserialize_numbers")] [f64; 2]),
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "op",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum BrowserStep {
    Tabs {
        #[serde(default)]
        action: Tabs,
        tab: Option<String>,
    },
    Open {
        url: String,
    },
    Navigate {
        url: String,
    },
    Observe {
        #[serde(default)]
        include: BrowserInclude,
    },
    /// Move the pointer to an element or coordinate (hover menus, tooltips, or drawing while mouse is held).
    Move {
        target: Target,
    },
    Click {
        target: Target,
        #[serde(default)]
        button: Button,
        #[schemars(range(min = 1, max = 3))]
        count: Option<u8>,
    },
    Type {
        text: String,
        target: Option<Target>,
        #[serde(default)]
        clear: bool,
        #[serde(default)]
        submit: bool,
    },
    Press {
        keys: String,
        duration_ms: Option<u64>,
    },
    Hold {
        target: String,
        /// Optional element or [x, y] coordinate to move to before pressing a mouse button.
        at: Option<Target>,
    },
    Release {
        target: String,
    },
    Scroll {
        #[serde(default, deserialize_with = "deserialize_numbers")]
        // JS serializes 0.0 as 0. The Host compares the bundled and native schemas exactly.
        #[schemars(transform = |schema: &mut schemars::Schema| { schema.insert("default".into(), Value::from(0)); })]
        dx: f64,
        #[serde(deserialize_with = "deserialize_numbers")]
        dy: f64,
        target: Option<Target>,
    },
    Drag {
        /// Drag start (used with to, or prepended before path).
        from: Option<Target>,
        /// Drag end (used with from, or appended after path).
        to: Option<Target>,
        /// Ordered waypoints for a single continuous stroke without releasing the mouse button.
        path: Option<Vec<Target>>,
    },
    Inspect {
        /// Logical pixel crop rectangle [x, y, width, height] within the current frame.
        #[serde(deserialize_with = "deserialize_numbers")]
        rect: [f64; 4],
    },
    Wait {
        ms: u64,
    },
    EvalJs {
        /// JavaScript expression or async function body evaluated in the page; return value is placed in results[i].
        script: String,
    },
    Upload {
        target: Target,
        paths: Vec<String>,
    },
    Download {
        target: Target,
        timeout_ms: Option<u64>,
    },
}

impl BrowserStep {
    pub fn input(&self) -> bool {
        matches!(
            self,
            Self::Move { .. }
                | Self::Click { .. }
                | Self::Type { .. }
                | Self::Press { .. }
                | Self::Hold { .. }
                | Self::Release { .. }
                | Self::Drag { .. }
                | Self::Scroll { .. }
                | Self::Wait { .. }
        )
    }
    pub fn targets(&self) -> Vec<&Target> {
        match self {
            Self::Move { target }
            | Self::Click { target, .. }
            | Self::Upload { target, .. }
            | Self::Download { target, .. } => vec![target],
            Self::Type { target, .. } | Self::Scroll { target, .. } => target.iter().collect(),
            Self::Hold { at, .. } => at.iter().collect(),
            Self::Drag { from, to, path } => from
                .iter()
                .chain(path.iter().flatten())
                .chain(to.iter())
                .collect(),
            _ => Vec::new(),
        }
    }
}

impl Target {
    pub fn id(&self) -> Option<u64> {
        if let Self::Id(s) = self {
            s.strip_prefix('@')?.parse().ok()
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
#[schemars(rename = "ComputerButton")]
pub enum Button {
    #[default]
    Left,
    Middle,
    Right,
}
impl Button {
    pub fn name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Middle => "middle",
            Self::Right => "right",
        }
    }
    pub fn buttons(self) -> u32 {
        match self {
            Self::Left => 1,
            Self::Middle => 4,
            Self::Right => 2,
        }
    }
}
fn deserialize_numbers<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    // Reconstruct numbers after enum buffering before decoding numeric payloads.
    let value = serde_json::Value::deserialize(deserializer)?;
    serde_json::from_value(value).map_err(serde::de::Error::custom)
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ComputerWindowSummary {
    pub id: String,
    pub app: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComputerReply {
    pub target: Option<String>,
    pub observation: Option<String>,
    pub executed: usize,
    pub stop: Option<ComputerStop>,
    pub unknown_step: Option<usize>,
    pub elements: Vec<ComputerElement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows: Option<Vec<ComputerWindowSummary>>,
    pub frame: Option<ComputerFrame>,
    pub results: Vec<Value>,
    pub error: Option<String>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComputerStop {
    pub reason: String,
    pub next_step: usize,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ComputerFrame {
    pub width: u32,
    pub height: u32,
    pub image: ImageOutput,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
pub enum ComputerElement {
    Control {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        role: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        name: String,
        #[serde(deserialize_with = "deserialize_numbers")]
        point: [f64; 2],
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        checked: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        focused: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bounds: Option<[i32; 4]>,
    },
    Dialog {
        role: String,
        name: String,
        #[serde(rename = "type")]
        kind: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn two_mutations_accept_distinct_actions_and_logical_points() {
        let desktop = json!({"target":{"app":"Example","windowId":7},"steps":[
            {"op":"hold","target":"shift"},
            {"op":"press","keys":"l","durationMs":180},
            {"op":"release","target":"shift"},
            {"op":"click","target":[10.5,29.25]},
            {"op":"inspect","rect":[8,22,40,28]}]});
        let browser = json!({"target":"t1","steps":[
            {"op":"eval_js","script":"document.title='new'"},
            {"op":"upload","target":"@4","paths":["a.png"]},
            {"op":"download","target":[2,7],"timeoutMs":5000}]});
        assert!(validate("Desktop", &desktop).is_ok());
        assert!(validate("Browser", &browser).is_ok());
        assert!(validate("Browser", &desktop).is_err());
        assert!(validate("Desktop", &browser).is_err());
        let Interface::Service { methods } = contract().interface else {
            panic!()
        };
        assert_eq!(methods.len(), 6);
        assert_eq!(methods["browser"].output, methods["desktop"].output);
        assert!(
            methods["desktop"].input["properties"]["steps"]
                .get("maxItems")
                .is_none()
        );
        assert!(
            methods["browser"].input["properties"]["steps"]
                .get("maxItems")
                .is_none()
        );
    }

    #[test]
    fn reply_keeps_partial_results_and_native_image_reference() {
        let raw = json!({"target":"w3","observation":"o19","executed":1,"unknownStep":1,
         "stop":{"reason":"outcome_unknown","nextStep":2},
         "results":[null],"error":null,
         "elements":[{"id":"@2","role":"button","name":"Save","point":[127.5,18.75]}],
         "frame":{"width":375,"height":240,"image":{"mimeType":"image/jpeg","ref":{"kind":"session_file","sessionId":"s","relativePath":"frame.jpg"}}}});
        let reply: ComputerReply = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(serde_json::to_value(reply).unwrap(), raw);
    }

    #[test]
    fn reply_omits_empty_element_name_and_preserves_window_summaries() {
        let raw = json!({"target":null,"observation":null,"executed":0,"unknownStep":null,
         "stop":{"reason":"window_unavailable","nextStep":0},
         "results":[],"error":"Window closed",
         "elements":[{"id":"@1","role":"AXButton","point":[12.0,14.0],"bounds":[0,4,24,20]}],
         "windows":[{"id":"w7","app":"Notes","title":"Scratch"}],
         "frame":null});
        let reply: ComputerReply = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(serde_json::to_value(reply).unwrap(), raw);
    }
}
