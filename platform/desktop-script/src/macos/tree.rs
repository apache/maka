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

use super::ax::{Attributes, AxFailure, Element, Raw};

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
    /// The least and the greatest value of a slider or a stepper that holds a number.
    pub range: Option<(f64, f64)>,
    /// The titles of the columns of a table, in the order of the cells of a row.
    pub columns: Vec<String>,
    /// A field whose text is a list of items, such as addresses. Its value joins them with commas.
    pub holds_items: bool,
    /// The element was read from the picture of a window that tells nothing itself. The text is
    /// what a model is told of such a window; the window carries it too.
    pub drawn: Option<&'static str>,
}

impl Node {
    pub fn is(&self, role: &str) -> bool {
        self.role == role
    }

    pub fn is_secure(&self) -> bool {
        self.subrole == "AXSecureTextField"
    }

    /// A button that is on or off, as a checkbox is.
    pub fn is_switch(&self) -> bool {
        self.subrole == "AXSwitch"
    }

    /// A control that holds text which a person types.
    pub fn takes_text(&self) -> bool {
        matches!(
            self.role.as_str(),
            "AXTextField" | "AXTextArea" | "AXComboBox"
        )
    }

    pub fn value_text(&self) -> Option<String> {
        let toggle = matches!(
            self.role.as_str(),
            "AXCheckBox" | "AXRadioButton" | "AXToggle" | "AXDisclosureTriangle"
        ) || self.is_switch();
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

/// A number as an outline shows it: whole when it is, else with three decimals at most.
pub fn plain(number: f64) -> String {
    let text = format!("{number:.3}");
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        text
    }
}

/// The value that a slider takes for what a line gives it: a number within the slider's range.
/// The outline shows the ends with three decimals, so a number that close to an end is the end.
pub fn slider_value(text: &str, least: f64, most: f64) -> Result<f64, String> {
    let ends = format!(
        "this control takes a number from {} to {}",
        plain(least),
        plain(most)
    );
    let wanted: f64 = text.trim().parse().map_err(|_| ends.clone())?;
    let near = (most - least) * 0.002;
    if wanted < least - near || wanted > most + near || !wanted.is_finite() {
        return Err(ends);
    }
    Ok(if (wanted - most).abs() <= near {
        most
    } else if (wanted - least).abs() <= near {
        least
    } else {
        wanted
    })
}

/// Makes a text of an app one that a model can write again: without the invisible marks that
/// some apps put around numbers and file names, and with a plain space for every kind of space
/// that looks like one. A shop writes "11,15\u{a0}SGD", and a line that names it has a space there.
pub fn clean(text: &str) -> String {
    let marks = |c: char| matches!(c, '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}' | '\u{2066}'..='\u{2069}' | '\u{feff}' | '\u{ad}');
    let spaces = |c: char| {
        matches!(
            c,
            '\u{a0}' | '\u{2000}'..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}'
        )
    };
    if !text.contains(|c| marks(c) || spaces(c)) {
        return text.to_owned();
    }
    text.chars()
        .filter(|c| !marks(*c))
        .map(|c| if spaces(c) { ' ' } else { c })
        .collect()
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

#[derive(Clone)]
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
    /// Whether `element`, read as `node`, is one of those that it stands under. Some apps give an
    /// element as a part of its own parts, and a walk down such a tree has no end.
    fn is_above(&self, parent: Option<usize>, node: &Node, element: &Element) -> bool {
        let above = |index: &usize| self.nodes[*index].parent;
        let mut depth = 0;
        std::iter::successors(parent, above).any(|index| {
            let other = &self.nodes[index];
            depth += 1;
            depth > MAX_DEPTH
                || other.role == node.role
                    && other.frame == node.frame
                    && self.elements[index] == *element
        })
    }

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

    /// Whether both copies show the same things: the same pages when both have one, else the
    /// same elements with the same names and values.
    pub fn shows_what(&self, other: &Self) -> bool {
        if self.has_page() && other.has_page() {
            return self.shows_page_of(other);
        }
        let alike = |a: &Node, b: &Node| {
            a.role == b.role
                && a.title == b.title
                && a.description == b.description
                && a.value == b.value
                && (a.drawn.is_none() || a.id == b.id)
        };
        self.nodes.len() == other.nodes.len()
            && self
                .nodes
                .iter()
                .zip(&other.nodes)
                .all(|(a, b)| alike(a, b))
    }

    /// Whether the copy was filled from the picture of the window.
    pub fn is_drawn(&self) -> bool {
        self.nodes.last().is_some_and(|node| node.drawn.is_some())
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
/// Far more than an app nests, and far less than fills the stack of a thread.
const MAX_DEPTH: usize = 300;
/// The most columns of a table whose titles are read.
const MAX_COLUMNS: usize = 24;

pub struct Reader {
    node: Attributes,
    visible_rows: Attributes,
    label: Attributes,
    range: Attributes,
    title: Attributes,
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
            range: Attributes::new(&["AXMinValue", "AXMaxValue"]),
            title: Attributes::new(&["AXTitle"]),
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
        name_cells(&mut snapshot.nodes);
        name_by_captions(&mut snapshot.nodes);
        name_sidebars(&mut snapshot.nodes);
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
            .map(|text| {
                Value::Text(if role == "AXColorWell" {
                    colour_hex(&text).unwrap_or(text)
                } else {
                    clean(&text)
                })
            })
            .or_else(|| raw.flag().map(Value::Flag))
            .or_else(|| raw.number().map(Value::Number))
            .or_else(|| {
                raw.date()
                    .filter(|_| role == "AXDateTimeArea")
                    .map(|at| Value::Text(day_text(at, self.shows_time(element))))
            });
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
        if out.is_above(parent, &node, element) {
            out.partial = true;
            return Ok(());
        }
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
        if matches!(
            node.role.as_str(),
            "AXSlider" | "AXIncrementor" | "AXLevelIndicator"
        ) && matches!(node.value, Some(Value::Number(_)))
        {
            node.range = element
                .fetch(&self.range)
                .ok()
                .and_then(|ends| Some((ends.first()?.number()?, ends.get(1)?.number()?)))
                .filter(|(least, most)| least < most);
        }
        let index = out.nodes.len();
        let is_list = matches!(
            node.role.as_str(),
            "AXOutline" | "AXTable" | "AXList" | "AXGrid"
        );
        out.nodes.push(node);
        out.elements.push(element.clone());

        // The parts of a date control are its stepper and its fields: the control takes a date whole.
        if out.nodes[index].is("AXDateTimeArea") {
            out.nodes[index].end = out.nodes.len();
            return Ok(());
        }
        if matches!(out.nodes[index].role.as_str(), "AXTable" | "AXOutline") {
            out.nodes[index].columns = self.columns(element);
        }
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
        // A field that holds items, such as the addresses of a letter, gives one mark for each
        // item as its value, and the items as its parts. A person reads the items as its text.
        if let Some(items) = items_of(&out.nodes[index..]) {
            out.nodes[index].value = Some(Value::Text(items));
            out.nodes[index].holds_items = true;
            out.nodes.truncate(index + 1);
            out.elements.truncate(index + 1);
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

    /// The titles of the columns of a table, from its header. A table without a header has none.
    fn columns(&self, table: &Element) -> Vec<String> {
        let Some(header) = table.get("AXHeader").ok().and_then(|raw| raw.element()) else {
            return Vec::new();
        };
        let cells = header
            .get("AXChildren")
            .map(|raw| raw.elements())
            .unwrap_or_default();
        let title = |cell: &Element| {
            cell.fetch(&self.title)
                .ok()
                .and_then(|values| values.first().and_then(Raw::text))
                .map(|text| clean(&text))
                .unwrap_or_default()
        };
        let titles: Vec<String> = cells.iter().take(MAX_COLUMNS).map(title).collect();
        if titles.iter().all(String::is_empty) {
            Vec::new()
        } else {
            titles
        }
    }

    /// Whether a date control shows a time of day beside the day, or alone.
    fn shows_time(&self, element: &Element) -> bool {
        // The parts that the control shows, as AppKit counts them: hours and minutes are 0x0c.
        element
            .get("AXDateTimeComponents")
            .ok()
            .and_then(|raw| raw.number())
            .is_some_and(|parts| parts as u64 & 0x0c != 0)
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

/// Whether a control is one that a text beside it names: it holds a value, and a form has many
/// of its kind.
pub fn takes_caption(node: &Node) -> bool {
    matches!(
        node.role.as_str(),
        "AXTextField"
            | "AXTextArea"
            | "AXComboBox"
            | "AXPopUpButton"
            | "AXCheckBox"
            | "AXRadioButton"
            | "AXSlider"
            | "AXIncrementor"
            | "AXDateTimeArea"
            | "AXColorWell"
            | "AXLevelIndicator"
    ) || node.is_switch()
}

/// A name as a caption gives it: without the colon that ends a caption.
pub fn caption_name(text: &str) -> &str {
    text.trim().trim_end_matches([':', '：']).trim_end()
}

/// The longest text that is taken for the caption of a control.
const LONGEST_CAPTION: usize = 40;

/// Gives a control that has no name the text that stands right before it on its line, as the
/// caption of a form does. Apps that set no label on a control still show a person which one it
/// is; without this a model sees a row of fields that only their values tell apart.
pub fn name_by_captions(nodes: &mut [Node]) {
    let wraps = |node: &Node| {
        matches!(node.role.as_str(), "AXGroup" | "AXUnknown" | "AXCell")
            && node.name().is_empty()
            && node.value.is_none()
    };
    for index in 1..nodes.len() {
        if !takes_caption(&nodes[index]) || !nodes[index].name().is_empty() {
            continue;
        }
        let Some(before) = (1..index).rev().take(4).find(|&at| !wraps(&nodes[at])) else {
            continue;
        };
        let caption = &nodes[before];
        let Some(Value::Text(text)) = caption
            .value
            .as_ref()
            .filter(|_| caption.is("AXStaticText") && caption.end == before + 1)
        else {
            continue;
        };
        let name = caption_name(text);
        if name.is_empty() || name.chars().count() > LONGEST_CAPTION {
            continue;
        }
        let (a, b) = (caption.frame, nodes[index].frame);
        let middle = |frame: CGRect| frame.origin.y + frame.size.height / 2.0;
        let same_line = (middle(a) - middle(b)).abs() <= a.size.height.max(b.size.height) / 2.0;
        if same_line && a.origin.x + a.size.width <= b.origin.x + 1.0 {
            nodes[index].label = name.to_owned();
        }
    }
}

/// What the list of places beside the content of a window is called.
pub const SIDEBAR: &str = "sidebar";

/// Gives the list of places in the first pane of a split window the name "sidebar", where the
/// app gives it none: a click on a row there opens the place, and the other pane shows what is
/// in it. Such a list has no columns, and a list of content follows it in the same split. A
/// folder stands in both, and without the name a model cannot say which row it means.
pub fn name_sidebars(nodes: &mut [Node]) {
    let is_list = |node: &Node| matches!(node.role.as_str(), "AXOutline" | "AXTable" | "AXList");
    for split in 0..nodes.len() {
        if !nodes[split].is("AXSplitGroup") {
            continue;
        }
        let lists: Vec<usize> = (split + 1..nodes[split].end)
            .filter(|&at| is_list(&nodes[at]))
            .collect();
        let Some((&first, rest)) = lists.split_first() else {
            continue;
        };
        // The lists inside the first one are its own parts.
        let content = rest.iter().any(|&other| other >= nodes[first].end);
        if content && nodes[first].name().is_empty() && nodes[first].columns.is_empty() {
            nodes[first].label = SIDEBAR.to_owned();
        }
    }
}

/// Gives the controls in the cells of a table the title of their column, where they have no
/// name: the cells of a row stand in the order of the columns.
pub fn name_cells(nodes: &mut [Node]) {
    for table in 0..nodes.len() {
        if nodes[table].columns.is_empty() {
            continue;
        }
        let columns = nodes[table].columns.clone();
        let mut row = table + 1;
        while row < nodes[table].end {
            if nodes[row].is("AXRow") {
                let mut cell = row + 1;
                let mut place = 0;
                while cell < nodes[row].end {
                    if nodes[cell].is("AXCell") {
                        let title = columns.get(place).map(String::as_str).unwrap_or_default();
                        let control =
                            (cell + 1..nodes[cell].end).find(|&at| takes_caption(&nodes[at]));
                        if let Some(control) =
                            control.filter(|&at| !title.is_empty() && nodes[at].name().is_empty())
                        {
                            nodes[control].label = title.to_owned();
                        }
                        place += 1;
                    }
                    cell = nodes[cell].end.max(cell + 1);
                }
            }
            row = nodes[row].end.max(row + 1);
        }
    }
}

/// The stepper that stands right after a text field on its line. A person sees the two as one
/// control: the field shows the number, and the arrows change it.
pub fn stepper_beside(nodes: &[Node], index: usize) -> Option<usize> {
    let field = &nodes[index];
    let next = field.end;
    let stepper = nodes.get(next).filter(|node| {
        field.is("AXTextField")
            && node.is("AXIncrementor")
            && node.parent == field.parent
            && node.range.is_some()
    })?;
    let (a, b) = (field.frame, stepper.frame);
    let middle = |frame: CGRect| frame.origin.y + frame.size.height / 2.0;
    let beside = (middle(a) - middle(b)).abs() <= a.size.height / 2.0
        && b.origin.x >= a.origin.x + a.size.width - 1.0
        && b.origin.x <= a.origin.x + a.size.width + 24.0;
    beside.then_some(next)
}

/// Whether the title of a window says that its page is still loading. Many pages show their
/// frame at once, name themselves "Loading…" and fill in what they are about a moment later.
pub fn says_loading(title: &str) -> bool {
    const WORDS: &[&str] = &[
        "loading",
        "加载中",
        "正在加载",
        "載入中",
        "正在載入",
        "読み込み中",
        "로딩",
        "불러오는 중",
        "laden",
        "wird geladen",
        "chargement",
        "cargando",
        "caricamento",
        "carregando",
        "загрузка",
    ];
    let title = title.trim().to_lowercase();
    // After the word comes nothing, or a mark such as … or a dash: "Loading dock" is a title.
    WORDS.iter().any(|word| {
        title
            .strip_prefix(word)
            .is_some_and(|rest| !rest.trim_start().starts_with(|c: char| c.is_alphanumeric()))
    })
}

/// The mark that stands in the text of a field for an item that is not text.
const ITEM: char = '\u{fffc}';

/// The items of a field that holds items, joined with commas. `nodes` starts at the field and
/// holds what was read under it.
pub fn items_of(nodes: &[Node]) -> Option<String> {
    let field = nodes
        .first()
        .filter(|node| node.is("AXTextField") || node.is("AXTextArea"))?;
    let Some(Value::Text(text)) = &field.value else {
        return None;
    };
    if text.is_empty()
        || !text
            .chars()
            .all(|c| c == ITEM || c.is_whitespace() || c == ',')
    {
        return None;
    }
    let items: Vec<&str> = nodes[1..]
        .iter()
        .filter(|node| node.subrole == "AXTextAttachment")
        .filter_map(|node| match &node.value {
            Some(Value::Text(item)) if !item.trim().is_empty() => Some(item.trim()),
            _ => None,
        })
        .collect();
    (!items.is_empty()).then(|| items.join(", "))
}

/// The colour that a colour well reports as "rgb 0.2 0.4 1 1", in the form #3366FF.
pub fn colour_hex(text: &str) -> Option<String> {
    let mut parts = text.split_whitespace();
    if parts.next()? != "rgb" {
        return None;
    }
    let mut hex = String::from("#");
    for _ in 0..3 {
        let part: f64 = parts.next()?.parse().ok()?;
        hex.push_str(&format!(
            "{:02X}",
            (part.clamp(0.0, 1.0) * 255.0).round() as u8
        ));
    }
    Some(hex)
}

/// A moment as a date control shows it on this Mac: the day, and the time of day when the
/// control shows one.
pub fn day_text(seconds: f64, with_time: bool) -> String {
    let at = seconds.floor() as libc::time_t;
    // SAFETY: a plain structure of numbers, which `localtime_r` fills.
    let mut parts: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are valid for the call.
    unsafe { libc::localtime_r(&at, &mut parts) };
    let day = format!(
        "{:04}-{:02}-{:02}",
        parts.tm_year + 1900,
        parts.tm_mon + 1,
        parts.tm_mday
    );
    if with_time {
        format!("{day} {:02}:{:02}", parts.tm_hour, parts.tm_min)
    } else {
        day
    }
}

/// The year, the month and the day that a text names: `2026-07-25`, `2026/7/25`, `2026年7月25日`,
/// or with the year last, as `7/25/2026`. Nothing for a text that is no such day.
pub fn day_parts(text: &str) -> Option<(i32, u32, u32)> {
    let mut groups: Vec<String> = Vec::new();
    let mut open = false;
    for c in text.trim().chars() {
        match (c.is_ascii_digit(), open) {
            (true, true) => groups.last_mut()?.push(c),
            (true, false) => groups.push(c.to_string()),
            (false, _) if c.is_alphabetic() && !matches!(c, '年' | '月' | '日' | '号') => {
                return None;
            }
            (false, _) => {}
        }
        open = c.is_ascii_digit();
    }
    let [first, second, third] = &groups[..] else {
        return None;
    };
    let number = |group: &String| group.parse::<u32>().ok();
    let (year, month, day) = match (first.len(), third.len()) {
        (4, _) => (number(first)?, number(second)?, number(third)?),
        (_, 4) => (number(third)?, number(first)?, number(second)?),
        _ => return None,
    };
    ((1..=12).contains(&month) && (1..=31).contains(&day)).then_some((year as i32, month, day))
}

/// The moment that a date control takes for what a line gives it: a day as `2026-07-25`, with
/// `14:30` after it for a control that shows a time. A day alone keeps the time of day that the
/// control holds, so that the control shows that day whatever time zone it counts in.
pub fn day_value(text: &str, holds: f64) -> Result<f64, String> {
    let wrong = || "this control takes a date such as 2026-07-25, or 2026-07-25 14:30".to_owned();
    let mut words = text.split_whitespace();
    let day: Vec<i32> = words
        .next()
        .ok_or_else(wrong)?
        .split(['-', '/', '.'])
        .map(|part| part.parse::<i32>().map_err(|_| wrong()))
        .collect::<Result<_, _>>()?;
    let [year, month, date] = day[..] else {
        return Err(wrong());
    };
    if !(1..=12).contains(&month) || !(1..=31).contains(&date) || !(1..=9999).contains(&year) {
        return Err(wrong());
    }
    let clock = match words.next() {
        Some(clock) => {
            let parts: Vec<i32> = clock
                .split(':')
                .map(|part| part.parse::<i32>().map_err(|_| wrong()))
                .collect::<Result<_, _>>()?;
            match parts[..] {
                [hour, minute] | [hour, minute, _]
                    if (0..24).contains(&hour) && (0..60).contains(&minute) =>
                {
                    Some((hour, minute))
                }
                _ => return Err(wrong()),
            }
        }
        None => None,
    };
    if words.next().is_some() {
        return Err(wrong());
    }
    let held = holds.floor() as libc::time_t;
    // SAFETY: a plain structure of numbers, which `localtime_r` fills.
    let mut parts: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are valid for the call.
    unsafe { libc::localtime_r(&held, &mut parts) };
    parts.tm_year = year - 1900;
    parts.tm_mon = month - 1;
    parts.tm_mday = date;
    if let Some((hour, minute)) = clock {
        parts.tm_hour = hour;
        parts.tm_min = minute;
        parts.tm_sec = 0;
    }
    parts.tm_isdst = -1;
    // SAFETY: a valid structure; `mktime` brings it into range and reads the time zone.
    let made = unsafe { libc::mktime(&mut parts) };
    if made == -1 || parts.tm_mday != date {
        return Err(wrong());
    }
    Ok(made as f64)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_day_is_read_from_the_forms_that_people_and_browsers_write() {
        assert_eq!(day_parts("2027-05-19"), Some((2027, 5, 19)));
        assert_eq!(day_parts("2027/2/10"), Some((2027, 2, 10)));
        assert_eq!(day_parts("2027 年 3 月 9 日"), Some((2027, 3, 9)));
        assert_eq!(day_parts("8/28/2027"), Some((2027, 8, 28)));
        for text in [
            "2027",
            "May 19, 2027",
            "2027-13-01",
            "19",
            "tomorrow",
            "2027-05-19 14:30:00",
        ] {
            assert_eq!(day_parts(text), None, "{text}");
        }
    }

    fn at(role: &str, x: f64, y: f64, parent: usize) -> Node {
        Node {
            role: role.into(),
            frame: CGRect::new(CGPoint::new(x, y), CGSize::new(60.0, 20.0)),
            parent: Some(parent),
            ..Node::default()
        }
    }

    fn finish(mut nodes: Vec<Node>) -> Vec<Node> {
        for index in (0..nodes.len()).rev() {
            nodes[index].end = (index + 1..nodes.len())
                .find(|&next| {
                    nodes[next]
                        .parent
                        .is_none_or(|parent| parent < index && !is_under(&nodes, parent, index))
                })
                .unwrap_or(nodes.len());
        }
        nodes
    }

    fn is_under(nodes: &[Node], mut at: usize, top: usize) -> bool {
        loop {
            if at == top {
                return true;
            }
            match nodes[at].parent {
                Some(parent) => at = parent,
                None => return false,
            }
        }
    }

    #[test]
    fn a_control_without_a_name_takes_the_caption_before_it_on_its_line() {
        let text = |words: &str, x: f64, y: f64| Node {
            value: Some(Value::Text(words.into())),
            ..at("AXStaticText", x, y, 0)
        };
        let mut nodes = finish(vec![
            Node {
                role: "AXWindow".into(),
                ..Node::default()
            },
            text("City:", 0.0, 0.0),
            at("AXComboBox", 64.0, 0.0, 0),
            text("Copies：", 0.0, 30.0),
            at("AXTextField", 64.0, 31.0, 0),
            at("AXIncrementor", 130.0, 30.0, 0),
            text("Airplane mode:", 0.0, 60.0),
            Node {
                subrole: "AXSwitch".into(),
                ..at("AXButton", 64.0, 58.0, 0)
            },
            text("A note that stands above a field.", 0.0, 90.0),
            at("AXTextField", 0.0, 120.0, 0),
            text("Name:", 0.0, 150.0),
            Node {
                title: "Search".into(),
                ..at("AXTextField", 64.0, 150.0, 0)
            },
            text("Go", 0.0, 180.0),
            at("AXButton", 64.0, 180.0, 0),
        ]);
        name_by_captions(&mut nodes);
        let names: Vec<&str> = nodes.iter().map(Node::name).collect();
        assert_eq!(
            names,
            [
                "",
                "",
                "City",
                "",
                "Copies",
                "",
                "",
                "Airplane mode",
                "",
                "",
                "",
                "Search",
                "",
                ""
            ]
        );
    }

    #[test]
    fn the_control_in_a_cell_takes_the_title_of_its_column() {
        let mut nodes = finish(vec![
            Node {
                role: "AXWindow".into(),
                ..Node::default()
            },
            Node {
                columns: vec!["Item".into(), "Qty".into(), String::new()],
                ..at("AXTable", 0.0, 0.0, 0)
            },
            at("AXRow", 0.0, 0.0, 1),
            at("AXCell", 0.0, 0.0, 2),
            at("AXTextField", 0.0, 0.0, 3),
            at("AXCell", 0.0, 0.0, 2),
            at("AXTextField", 0.0, 0.0, 5),
            at("AXCell", 0.0, 0.0, 2),
            at("AXCheckBox", 0.0, 0.0, 7),
            at("AXRow", 0.0, 0.0, 1),
            at("AXCell", 0.0, 0.0, 9),
            Node {
                value: Some(Value::Text("Pens".into())),
                ..at("AXStaticText", 0.0, 0.0, 10)
            },
            at("AXCell", 0.0, 0.0, 9),
            at("AXTextField", 0.0, 0.0, 12),
        ]);
        name_cells(&mut nodes);
        let names: Vec<&str> = nodes.iter().map(Node::name).collect();
        assert_eq!(
            names,
            [
                "", "", "", "", "Item", "", "Qty", "", "", "", "", "", "", "Qty"
            ]
        );
    }

    #[test]
    fn a_title_that_says_loading_is_told_from_one_that_starts_alike() {
        for title in [
            "Loading… - Browser",
            "loading",
            "加载中… - 浏览器",
            "読み込み中",
            "Laden… – Browser",
        ] {
            assert!(says_loading(title), "{title}");
        }
        for title in [
            "Loading dock schedule",
            "Ladenburg",
            "Inbox - Mail",
            "",
            "How pages load",
        ] {
            assert!(!says_loading(title), "{title}");
        }
    }

    #[test]
    fn a_field_of_items_reads_as_its_items() {
        let item = |text: &str| Node {
            subrole: "AXTextAttachment".into(),
            value: Some(Value::Text(text.into())),
            ..at("AXTextField", 0.0, 0.0, 0)
        };
        let field = |text: &str| Node {
            value: Some(Value::Text(text.into())),
            ..at("AXTextField", 0.0, 0.0, 0)
        };
        assert_eq!(
            items_of(&[
                field("\u{fffc}\u{fffc}"),
                item("anna@example.com"),
                item("bo@example.com")
            ])
            .as_deref(),
            Some("anna@example.com, bo@example.com")
        );
        assert_eq!(
            items_of(&[field("to \u{fffc}"), item("anna@example.com")]),
            None
        );
        assert_eq!(items_of(&[field("plain")]), None);
        assert_eq!(items_of(&[field("")]), None);
    }

    #[test]
    fn a_colour_and_a_date_read_as_a_person_writes_them() {
        assert_eq!(colour_hex("rgb 0.2 0.4 1 1").as_deref(), Some("#3366FF"));
        assert_eq!(colour_hex("rgb 1 0 0 1").as_deref(), Some("#FF0000"));
        assert_eq!(colour_hex("red"), None);
        // A day alone keeps the time of day that the control holds.
        let held = day_value("2026-03-01 08:15", 0.0).unwrap();
        assert_eq!(day_text(held, true), "2026-03-01 08:15");
        let moved = day_value("2026-07-25", held).unwrap();
        assert_eq!(day_text(moved, true), "2026-07-25 08:15");
        assert_eq!(
            day_text(day_value("2026/7/5 23:59", held).unwrap(), false),
            "2026-07-05"
        );
        for text in [
            "",
            "tomorrow",
            "2026-13-01",
            "2026-02-30",
            "25/4/2026",
            "2026-07-25 25:00",
            "2026-07-25 10:00 pm",
        ] {
            assert!(day_value(text, held).is_err(), "{text}");
        }
    }

    #[test]
    fn a_text_is_cleaned_to_what_a_line_can_name() {
        assert_eq!(
            clean("11,15\u{a0}SGD UVP:\u{202f}16,73\u{2009}SGD"),
            "11,15 SGD UVP: 16,73 SGD"
        );
        assert_eq!(clean("\u{200e}report\u{200b}.pdf\u{feff}"), "report.pdf");
        assert_eq!(clean("抹茶\u{3000}100g"), "抹茶 100g");
        assert_eq!(clean("plain text"), "plain text");
    }

    #[test]
    fn a_slider_takes_a_number_within_its_range_and_its_ends_as_the_outline_shows_them() {
        assert_eq!(slider_value("3", 1.0, 11.0), Ok(3.0));
        assert_eq!(slider_value(" 11 ", 1.0, 11.0), Ok(11.0));
        // The outline shows 5.545 for an end at 5.545177.
        assert_eq!(slider_value(&plain(5.545177), 1.0, 5.545177), Ok(5.545177));
        assert_eq!(slider_value("0.5", 0.5004, 1.0), Ok(0.5004));
        for text in ["12", "0", "max", "", "NaN", "inf"] {
            assert_eq!(
                slider_value(text, 1.0, 11.0),
                Err("this control takes a number from 1 to 11".to_owned()),
                "{text}"
            );
        }
        assert_eq!(plain(0.3125), "0.312");
        assert_eq!(plain(100.0), "100");
    }
}
