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

//! A copy of a window's Accessibility tree. `Node` is plain data, so matching and formatting are
//! pure functions over a slice of nodes in reading order.

use std::time::{Duration, Instant};

use objc2_core_foundation::{CGPoint, CGRect, CGSize};

use super::ax::{Attributes, AxFailure, Element};

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Text(String),
    Number(f64),
    Flag(bool),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Node {
    pub role: String,
    pub subrole: String,
    pub title: String,
    pub description: String,
    pub value: Option<Value>,
    pub id: String,
    pub placeholder: String,
    /// The text of the element that labels this one.
    pub label: String,
    pub enabled: bool,
    pub selected: bool,
    pub focused: bool,
    pub on_screen: bool,
    /// The part of the screen that the contents of this element can show in.
    pub clip: CGRect,
    pub frame: CGRect,
    pub parent: Option<usize>,
    /// The index after the last descendant: nodes are stored in depth-first order.
    pub end: usize,
    /// Rows that exist but were not fetched because they are scrolled out of view.
    pub hidden_rows: usize,
    /// What the popup of a page lets one choose: the first of its options, and how many it has.
    pub options: Vec<String>,
    pub option_count: usize,
}

impl Node {
    pub fn is(&self, role: &str) -> bool {
        self.role == role
    }

    pub fn is_secure(&self) -> bool {
        self.subrole == "AXSecureTextField"
    }

    pub fn value_text(&self) -> Option<String> {
        let toggle = matches!(
            self.role.as_str(),
            "AXCheckBox" | "AXRadioButton" | "AXToggle"
        );
        // The value of a heading on a web page is its level.
        if self.is("AXHeading") && !matches!(self.value, Some(Value::Text(_))) {
            return None;
        }
        match self.value.as_ref()? {
            Value::Text(text) => Some(text.clone()),
            Value::Flag(on) => Some(if *on { "on" } else { "off" }.into()),
            Value::Number(n) if toggle => Some(
                if *n == 0.0 {
                    "off"
                } else if *n == 1.0 {
                    "on"
                } else {
                    "mixed"
                }
                .into(),
            ),
            Value::Number(n) => Some(format!("{n}")),
        }
    }

    /// What a person would call the element.
    pub fn name(&self) -> &str {
        [
            &self.title,
            &self.description,
            &self.label,
            &self.placeholder,
        ]
        .into_iter()
        .find(|text| !text.is_empty())
        .map_or("", String::as_str)
    }
}

/// Removes the invisible direction marks some apps put around numbers and file names.
pub fn clean(text: &str) -> String {
    let marks = |c: char| matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    if text.contains(marks) {
        text.replace(marks, "")
    } else {
        text.to_owned()
    }
}

/// The value a `read` reports: the element's own value, else the text it contains, else its name.
pub fn read_value(nodes: &[Node], index: usize) -> String {
    let node = &nodes[index];
    // An empty field reads as empty. Any other element without a value of its own shows a text.
    let holds_text = matches!(
        node.role.as_str(),
        "AXTextField" | "AXTextArea" | "AXComboBox"
    );
    if let Some(value) = node
        .value_text()
        .filter(|value| holds_text || !value.is_empty())
    {
        return value;
    }
    let inner = inner_text(nodes, index, " ");
    if inner.is_empty() {
        node.name().to_owned()
    } else {
        inner
    }
}

/// The text shown inside an element, in reading order.
pub fn inner_text(nodes: &[Node], index: usize, separator: &str) -> String {
    // A heading on a web page holds its words again as texts.
    let texts: Vec<String> = (index + 1..nodes[index].end)
        .filter(|&at| {
            nodes[at].is("AXStaticText") || nodes[at].is("AXHeading") && nodes[at].end == at + 1
        })
        .map(|at| &nodes[at])
        .map(|node| {
            node.value_text()
                .filter(|text| !text.is_empty())
                .unwrap_or_else(|| node.name().to_owned())
        })
        .filter(|text| !text.trim().is_empty())
        .collect();
    texts.join(separator)
}

pub struct Snapshot {
    pub nodes: Vec<Node>,
    pub elements: Vec<Element>,
    /// Some rows were left out because they are scrolled out of view.
    pub partial: bool,
    pub took: Duration,
    /// Where the open menu of a page's popup starts. It is not a part of the window.
    pub menu: Option<usize>,
}

impl Snapshot {
    pub fn position(&self, element: &Element) -> Option<usize> {
        self.elements.iter().position(|other| other == element)
    }

    /// Whether the web pages of both copies show the same things. Where the keyboard is and where
    /// things are on the screen do not count; nor does what the browser shows around a page, such
    /// as the address, which changes before the page does.
    pub fn shows_page_of(&self, other: &Self) -> bool {
        let inside = |copy: &'_ Self| -> Vec<usize> {
            let areas = copy
                .nodes
                .iter()
                .enumerate()
                .filter(|(_, node)| node.is("AXWebArea"));
            areas
                .flat_map(|(index, node)| index + 1..node.end)
                .collect()
        };
        let alike = |a: &Node, b: &Node| {
            a.role == b.role
                && a.title == b.title
                && a.description == b.description
                && a.value == b.value
                && a.enabled == b.enabled
                && a.selected == b.selected
        };
        let (mine, theirs) = (inside(self), inside(other));
        mine.len() == theirs.len()
            && mine
                .iter()
                .zip(&theirs)
                .all(|(&a, &b)| alike(&self.nodes[a], &other.nodes[b]))
    }

    /// Whether a web page with something on it is in the copy.
    pub fn has_page(&self) -> bool {
        self.nodes
            .iter()
            .enumerate()
            .any(|(index, node)| node.is("AXWebArea") && node.end > index + 1)
    }

    /// The web page that an element is part of.
    pub fn page_of(&self, index: usize) -> Option<usize> {
        let mut at = Some(index);
        while let Some(node) = at {
            if self.nodes[node].is("AXWebArea") {
                return Some(node);
            }
            at = self.nodes[node].parent;
        }
        None
    }

    /// The dialog of a page, or the sheet, that an element is part of.
    pub fn dialog_of(&self, index: usize) -> Option<usize> {
        let mut at = self.nodes[index].parent;
        while let Some(node) = at {
            if self.nodes[node].is("AXSheet")
                || matches!(
                    self.nodes[node].subrole.as_str(),
                    "AXApplicationDialog" | "AXApplicationAlertDialog"
                )
            {
                return Some(node);
            }
            at = self.nodes[node].parent;
        }
        None
    }

    /// Whether the element is in a list that was copied only in part, so that a copy without it
    /// does not prove that it was not there.
    pub fn is_in_long_list(&self, index: usize) -> bool {
        let mut at = Some(index);
        while let Some(node) = at {
            if self.nodes[node].hidden_rows > 0 {
                return true;
            }
            at = self.nodes[node].parent;
        }
        false
    }
}

/// Lists longer than this are read through their visible rows, so that a table with thousands of
/// rows costs as much as the part on the screen.
const LONG_LIST: usize = 24;
/// The options of a popup that are read. Each costs a round trip, and a list of countries has 200.
pub const MAX_OPTIONS: usize = 40;
const MAX_NODES: usize = 6000;

pub struct Reader {
    node: Attributes,
    visible_rows: Attributes,
    label: Attributes,
}

impl Default for Reader {
    fn default() -> Self {
        Self {
            node: Attributes::new(&[
                "AXRole",
                "AXSubrole",
                "AXTitle",
                "AXDescription",
                "AXValue",
                "AXIdentifier",
                "AXPlaceholderValue",
                "AXEnabled",
                "AXSelected",
                "AXFrame",
                "AXChildren",
            ]),
            visible_rows: Attributes::new(&["AXVisibleRows", "AXVisibleChildren"]),
            label: Attributes::new(&["AXValue", "AXTitle"]),
        }
    }
}

struct Visit<'a> {
    focused: Option<&'a Element>,
    all_rows: bool,
    stop_at: Instant,
}

impl Reader {
    /// Copies the tree under `root`. `all_rows` also reads the rows that are scrolled out of view.
    /// The copy stops at `limit` and is marked partial, so that a huge tree cannot hold a command.
    pub fn capture(
        &self,
        root: &Element,
        focused: Option<&Element>,
        all_rows: bool,
        limit: Duration,
    ) -> Result<Snapshot, AxFailure> {
        self.capture_window(root, focused, None, all_rows, limit)
    }

    /// Like `capture`, with the open menu of a page's popup after the window's own elements.
    pub fn capture_window(
        &self,
        root: &Element,
        focused: Option<&Element>,
        menu: Option<&Element>,
        all_rows: bool,
        limit: Duration,
    ) -> Result<Snapshot, AxFailure> {
        let start = Instant::now();
        let mut snapshot = Snapshot {
            nodes: Vec::new(),
            elements: Vec::new(),
            partial: false,
            took: Duration::ZERO,
            menu: None,
        };
        let mut visit = Visit {
            focused,
            all_rows,
            stop_at: start + limit,
        };
        self.visit(root, None, &mut visit, &mut snapshot)?;
        // Most times the browser puts the menu into the window, beside the page.
        let in_window = snapshot.nodes.iter().any(|node| node.is("AXMenu"));
        if let Some(menu) = menu.filter(|_| !snapshot.nodes.is_empty() && !in_window) {
            snapshot.menu = Some(snapshot.nodes.len());
            self.visit(menu, Some(0), &mut visit, &mut snapshot)?;
            snapshot.nodes[0].end = snapshot.nodes.len();
        }
        snapshot.took = start.elapsed();
        Ok(snapshot)
    }

    fn visit(
        &self,
        element: &Element,
        parent: Option<usize>,
        visit: &mut Visit,
        out: &mut Snapshot,
    ) -> Result<(), AxFailure> {
        if out.nodes.len() >= MAX_NODES || parent.is_some() && Instant::now() > visit.stop_at {
            out.partial = true;
            return Ok(());
        }
        let values = match element.fetch(&self.node) {
            Ok(values) if values.len() == 11 => values,
            Ok(_) => return Ok(()),
            // An element that vanished between its parent's reply and this one is simply not there.
            Err(AxFailure::NoAnswer) => return Err(AxFailure::NoAnswer),
            Err(failure) if parent.is_none() => return Err(failure),
            Err(_) => return Ok(()),
        };
        let role = values[0].text().unwrap_or_default();
        // Scroll bars, rulers and columns repeat what is shown elsewhere and cost many round trips.
        if matches!(
            role.as_str(),
            "AXScrollBar" | "AXRuler" | "AXColumn" | "AXSplitter" | "AXValueIndicator"
        ) {
            return Ok(());
        }
        // The popup of a page holds its options, open or not, as elements that take no press.
        if role == "AXMenu"
            && let Some(popup) = parent.filter(|&parent| {
                out.nodes[parent].is("AXPopUpButton") && out.page_of(parent).is_some()
            })
        {
            let options = values[10].elements();
            let words = |option: &Element| {
                option
                    .get("AXValue")
                    .ok()
                    .and_then(|raw| raw.text())
                    .map(|text| clean(&text).trim().to_owned())
            };
            out.nodes[popup].options = options.iter().take(MAX_OPTIONS).filter_map(words).collect();
            out.nodes[popup].option_count = options.len();
            return Ok(());
        }
        let text = |i: usize| {
            values[i]
                .text()
                .map(|text| clean(&text))
                .unwrap_or_default()
        };
        let raw = &values[4];
        let value = raw
            .text()
            .map(|text| Value::Text(clean(&text)))
            .or_else(|| raw.flag().map(Value::Flag))
            .or_else(|| raw.number().map(Value::Number));
        let frame = values[9].rect();
        let around = parent.map_or(frame.unwrap_or_default(), |parent| out.nodes[parent].clip);
        let clip = match frame {
            Some(frame) if role == "AXScrollArea" => overlap(&frame, &around),
            _ => around,
        };
        // A browser gives an element that is scrolled out of a page a place on the edge of the page,
        // one point high when it is above the part in view.
        let least = if parent.is_some_and(|parent| out.page_of(parent).is_some()) {
            1.0
        } else {
            0.0
        };
        let mut node = Node {
            subrole: text(1),
            title: text(2),
            description: text(3),
            value,
            id: text(5),
            placeholder: text(6),
            enabled: values[7].flag().unwrap_or(true),
            selected: values[8].flag().unwrap_or(false),
            focused: visit.focused == Some(element),
            on_screen: frame.is_some_and(|frame| {
                let shown = overlap(&frame, &around);
                shown.size.width > least && shown.size.height > least
            }),
            clip,
            frame: frame.unwrap_or_default(),
            parent,
            role,
            ..Node::default()
        };
        if node.is_secure() {
            node.value = None;
        }
        // An option of a page's popup has its words as its value.
        if node.is("AXMenuItem")
            && node.title.is_empty()
            && matches!(node.value, Some(Value::Text(_)))
        {
            node.title = node
                .value
                .take()
                .and_then(|value| {
                    if let Value::Text(text) = value {
                        Some(text)
                    } else {
                        None
                    }
                })
                .unwrap_or_default();
        }
        if node.title.is_empty() && node.description.is_empty() && takes_label(&node.role) {
            node.label = self.label_of(element);
        }
        let index = out.nodes.len();
        let is_list = matches!(
            node.role.as_str(),
            "AXOutline" | "AXTable" | "AXList" | "AXGrid"
        );
        out.nodes.push(node);
        out.elements.push(element.clone());

        let mut children = values[10].elements();
        if is_list && !visit.all_rows && children.len() > LONG_LIST {
            if let Some(visible) = self.visible(element) {
                out.nodes[index].hidden_rows = children.len().saturating_sub(visible.len());
                out.partial |= visible.len() < children.len();
                children = visible;
            }
        }
        for child in &children {
            self.visit(child, Some(index), visit, out)?;
        }
        out.nodes[index].end = out.nodes.len();
        Ok(())
    }

    fn visible(&self, element: &Element) -> Option<Vec<Element>> {
        element
            .fetch(&self.visible_rows)
            .ok()?
            .iter()
            .map(|raw| raw.elements())
            .find(|rows| !rows.is_empty())
    }

    fn label_of(&self, element: &Element) -> String {
        element
            .get("AXTitleUIElement")
            .ok()
            .and_then(|raw| raw.element())
            .and_then(|label| label.fetch(&self.label).ok())
            .and_then(|values| {
                values
                    .iter()
                    .find_map(|raw| raw.text().filter(|text| !text.is_empty()))
            })
            .map(|text| clean(&text))
            .unwrap_or_default()
    }
}

fn takes_label(role: &str) -> bool {
    matches!(
        role,
        "AXTextField"
            | "AXTextArea"
            | "AXComboBox"
            | "AXPopUpButton"
            | "AXCheckBox"
            | "AXRadioButton"
            | "AXSlider"
            | "AXIncrementor"
    )
}

fn overlap(a: &CGRect, b: &CGRect) -> CGRect {
    let (left, top) = (a.origin.x.max(b.origin.x), a.origin.y.max(b.origin.y));
    let right = (a.origin.x + a.size.width).min(b.origin.x + b.size.width);
    let bottom = (a.origin.y + a.size.height).min(b.origin.y + b.size.height);
    CGRect::new(
        CGPoint::new(left, top),
        CGSize::new((right - left).max(0.0), (bottom - top).max(0.0)),
    )
}
