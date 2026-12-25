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

//! Writes a window as text for a model: one line per element, layout containers left out.

use super::select::role_word;
use super::tree::{Node, inner_text};

pub struct Limits {
    pub tokens: usize,
    pub lines: usize,
}

const LONGEST_VALUE: usize = 300;

/// A rough token count: about four ASCII characters or one other character to a token.
pub fn tokens(text: &str) -> usize {
    let ascii = text.bytes().filter(u8::is_ascii).count();
    let other = text.chars().filter(|c| !c.is_ascii()).count();
    ascii.div_ceil(4) + other + 1
}

/// The part of an identifier worth showing. Everything returned is a substring of the identifier,
/// so a selector finds the element by it.
pub(super) fn short_id(id: &str) -> Option<&str> {
    let id = id.split(['*', ':']).next().unwrap_or(id);
    let id = if id.matches('.').count() >= 2 {
        let id = id.strip_suffix(".extension").unwrap_or(id);
        id.rsplit('.').next().unwrap_or(id)
    } else {
        id
    };
    let meaningful = id.len() > 1
        && id.len() <= 40
        && !id.starts_with('_')
        && !id.contains([' ', ';', ','])
        && id.chars().filter(char::is_ascii_digit).count() * 3 <= id.len();
    meaningful.then_some(id)
}

/// One line of an outline.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Line {
    depth: usize,
    role: String,
    name: String,
    /// The value, the identifier and the states, as they follow the name.
    rest: String,
    /// What a selector can name: numbered when several lines read alike.
    control: bool,
    /// In the part of the window that a person sees without scrolling.
    seen: bool,
    /// The place among the lines that read alike, from 1.
    place: Option<usize>,
}

impl Line {
    fn note(depth: usize, text: String) -> Self {
        Self {
            depth,
            role: text,
            name: String::new(),
            rest: String::new(),
            control: false,
            seen: true,
            place: None,
        }
    }

    fn text(&self) -> String {
        let mut text = format!("{:depth$}{}", "", self.role, depth = self.depth);
        if !self.name.is_empty() {
            text.push_str(&format!(" {}", quote(&self.name)));
        }
        if let Some(place) = self.place {
            text.push_str(&format!(" #{place}"));
        }
        text.push_str(&self.rest);
        text
    }
}

struct Writer<'a> {
    nodes: &'a [Node],
    shared: Vec<bool>,
    lines: Vec<Line>,
}

/// Outlines the tree. `app` heads the text with the app's name. When not everything fits, the part
/// that a person sees without scrolling comes first, and a note stands where lines were left out.
pub fn render(app: &str, nodes: &[Node], limits: &Limits) -> String {
    let Some(root) = nodes.first() else {
        return format!("app {app:?} has no window");
    };
    let shared = nodes
        .iter()
        .map(|node| {
            !node.id.is_empty() && nodes.iter().filter(|other| other.id == node.id).count() > 1
        })
        .collect();
    let mut writer = Writer {
        nodes,
        shared,
        lines: Vec::new(),
    };
    writer.children(0, 1);
    number_alike(&mut writer.lines);
    let mut lines: Vec<(String, bool)> = writer
        .lines
        .iter()
        .map(|line| (line.text(), line.seen))
        .collect();
    if lines.iter().map(|(line, _)| tokens(line)).sum::<usize>() > limits.tokens {
        lines = shorten_runs(lines);
    }

    let mut out = format!(
        "app {} {} {}",
        quote(app),
        role_word(root),
        quote(root.name())
    );
    let mut spent = tokens(&out);
    let mut shown = vec![false; lines.len()];
    let mut count = 0;
    for seen in [true, false] {
        for (index, (line, _)) in lines
            .iter()
            .enumerate()
            .filter(|(_, (_, on_screen))| *on_screen == seen)
        {
            spent += tokens(line);
            if count == limits.lines || spent > limits.tokens {
                break;
            }
            shown[index] = true;
            count += 1;
        }
    }
    let mut at = 0;
    while at < lines.len() {
        if shown[at] {
            out.push('\n');
            out.push_str(&lines[at].0);
            at += 1;
            continue;
        }
        let end = at + shown[at..].iter().take_while(|shown| !**shown).count();
        let below = lines[at..end].iter().any(|(_, seen)| !seen) && count < limits.lines;
        out.push_str(&format!("\n … {} more elements not shown", end - at));
        if below {
            out.push_str("; scroll, then read, to see them");
        }
        at = end;
    }
    out
}

/// Numbers the controls that have the same kind and name, so that `#n` picks one without counting.
fn number_alike(lines: &mut [Line]) {
    let mut places: std::collections::HashMap<(String, String), Vec<usize>> =
        std::collections::HashMap::new();
    for (index, line) in lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.control && !line.name.is_empty())
    {
        places
            .entry((line.role.clone(), line.name.to_lowercase()))
            .or_default()
            .push(index);
    }
    for alike in places.into_values().filter(|alike| alike.len() > 1) {
        for (place, index) in alike.into_iter().enumerate() {
            lines[index].place = Some(place + 1);
        }
    }
}

/// The options of a page's popup that a line shows: enough for a choice of sizes or cities.
const SHOWN_OPTIONS: usize = 12;

/// One line about one element, for a list of candidates.
pub fn describe(nodes: &[Node], index: usize) -> String {
    let node = &nodes[index];
    let text = inner_text(nodes, index, " ");
    let name = if node.name().is_empty() {
        node.value_text().unwrap_or(text)
    } else {
        node.name().to_owned()
    };
    let mut line = format!("{} {}", role_word(node), quote(&name));
    let mut at = node.parent;
    while let Some(parent) = at {
        if parent != 0 && !nodes[parent].name().is_empty() {
            line.push_str(&format!(
                " in {} {}",
                role_word(&nodes[parent]),
                quote(nodes[parent].name())
            ));
            break;
        }
        at = nodes[parent].parent;
    }
    line
}

/// The most alike elements in a row that an outline shows when it has no room for all.
const RUN: usize = 8;

/// Shortens long runs of alike elements, such as the tabs of a browser or the paragraphs of a
/// page, so that what comes after them still fits. The elements in use stay, and when a part of
/// the run is scrolled out of view, the part in view stands for it.
fn shorten_runs(lines: Vec<(String, bool)>) -> Vec<(String, bool)> {
    let kind = |line: &str| {
        let indent = line.len() - line.trim_start().len();
        (
            indent,
            line.trim_start()
                .split(' ')
                .next()
                .unwrap_or_default()
                .to_owned(),
        )
    };
    let mut out = Vec::new();
    let mut at = 0;
    while at < lines.len() {
        let this = kind(&lines[at].0);
        let end = at
            + lines[at..]
                .iter()
                .take_while(|(line, _)| kind(line) == this)
                .count();
        let run = &lines[at..end];
        let in_use =
            |line: &(String, bool)| line.0.ends_with("[selected]") || line.0.ends_with("[focused]");
        let in_view = run.iter().any(|(_, seen)| *seen);
        // A run that goes beyond the part in view shows all of that part, which is a screenful.
        let most = if in_view && run.iter().any(|(_, seen)| !*seen) {
            run.len()
        } else {
            RUN
        };
        let first: Vec<usize> = (0..run.len())
            .filter(|&index| run[index].1 || !in_view)
            .take(most)
            .collect();
        let stays = |index: usize| first.contains(&index) || in_use(&run[index]);
        let left_out: Vec<usize> = (0..run.len()).filter(|&index| !stays(index)).collect();
        if left_out.len() < 2 || this.1.starts_with('…') {
            out.extend_from_slice(run);
        } else {
            out.extend(
                (0..run.len())
                    .filter(|&index| stays(index))
                    .map(|index| run[index].clone()),
            );
            let how = if left_out.iter().any(|&index| !run[index].1) {
                "scroll, then read, to see them"
            } else {
                "name one to use it"
            };
            out.push((
                format!(
                    "{:indent$}… {} more of kind {}; {how}",
                    "",
                    left_out.len(),
                    this.1,
                    indent = this.0
                ),
                lines[at].1 || in_view,
            ));
        }
        at = end;
    }
    out
}

fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    let count = text.chars().count();
    for c in text.chars().take(LONGEST_VALUE) {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    if count > LONGEST_VALUE {
        out.push_str(&format!("… {} more characters", count - LONGEST_VALUE));
    }
    out.push('"');
    out
}

impl Writer<'_> {
    fn child_indices(&self, index: usize) -> Vec<usize> {
        let mut children = Vec::new();
        let mut at = index + 1;
        while at < self.nodes[index].end {
            children.push(at);
            at = self.nodes[at].end;
        }
        children
    }

    fn children(&mut self, index: usize, depth: usize) {
        for child in self.child_indices(index) {
            self.element(child, depth);
        }
        let hidden = self.nodes[index].hidden_rows;
        if hidden > 0 {
            self.lines.push(Line::note(
                depth,
                format!("… {hidden} more rows, scroll to see them"),
            ));
        }
    }

    /// True when an element holds nothing but texts, pictures and unnamed layout.
    fn only_text(&self, index: usize) -> bool {
        self.nodes[index + 1..self.nodes[index].end]
            .iter()
            .all(|node| {
                matches!(node.role.as_str(), "AXStaticText" | "AXImage" | "AXCell")
                    || matches!(node.role.as_str(), "AXGroup" | "AXUnknown")
                        && node.name().is_empty()
            })
    }

    fn element(&mut self, index: usize, depth: usize) {
        let nodes = self.nodes;
        let node = &nodes[index];
        match node.role.as_str() {
            "AXMenu" => return self.children(index, depth),
            _ if matches!(
                node.subrole.as_str(),
                "AXCloseButton" | "AXMinimizeButton" | "AXZoomButton" | "AXFullScreenButton"
            ) =>
            {
                return;
            }
            // A heading around a link is that link.
            "AXHeading" if !self.only_text(index) => return self.children(index, depth),
            "AXStaticText" | "AXHeading" => {
                let text = node
                    .value_text()
                    .filter(|text| !text.trim().is_empty())
                    .unwrap_or_else(|| node.name().to_owned());
                let text = if text.trim().is_empty() {
                    inner_text(nodes, index, " ")
                } else {
                    text
                };
                let repeats_parent = node
                    .parent
                    .is_some_and(|parent| nodes[parent].name() == text);
                if !text.trim().is_empty() && !repeats_parent && !self.captions_next(index, &text) {
                    self.line(index, depth, text.trim(), None);
                }
                return;
            }
            "AXRow" | "AXCell" => {
                let text = inner_text(nodes, index, ", ");
                let text = if text.is_empty() {
                    node.name().to_owned()
                } else {
                    text
                };
                if self.only_text(index) {
                    if !text.is_empty() {
                        self.line(index, depth, &text, None);
                    }
                } else if nodes[index].is("AXCell")
                    && node.parent.is_some_and(|parent| nodes[parent].is("AXRow"))
                {
                    self.children(index, depth);
                } else {
                    self.line(index, depth, "", None);
                    self.children(index, depth + 1);
                }
                return;
            }
            "AXImage" if node.name().is_empty() => return,
            _ => {}
        }
        let control = matches!(
            node.role.as_str(),
            "AXButton"
                | "AXCheckBox"
                | "AXToggle"
                | "AXRadioButton"
                | "AXPopUpButton"
                | "AXMenuButton"
                | "AXMenuItem"
                | "AXLink"
                | "AXTextField"
                | "AXTextArea"
                | "AXComboBox"
                | "AXSlider"
                | "AXIncrementor"
                | "AXDisclosureTriangle"
                | "AXImage"
        );
        if control {
            let name = if node.name().is_empty() {
                inner_text(nodes, index, " ")
            } else {
                node.name().to_owned()
            };
            let value = if node.is_secure() {
                None
            } else {
                node.value_text()
            }
            .filter(|value| !value.is_empty() && *value != name);
            if !name.is_empty()
                || value.is_some()
                || self.shown_id(index, "").is_some()
                || role_word(node) == "field"
            {
                self.line(index, depth, &name, value);
            }
            // The items of a menu that is open.
            for child in self
                .child_indices(index)
                .into_iter()
                .filter(|&child| nodes[child].is("AXMenu"))
            {
                self.children(child, depth + 1);
            }
            return;
        }
        if node.name().is_empty() {
            return self.children(index, depth);
        }
        let name = node.name().to_owned();
        let text = inner_text(nodes, index, " ");
        if !text.is_empty() && self.only_text(index) && !node.is("AXWindow") {
            self.line(index, depth, &name, Some(text));
        } else {
            self.line(index, depth, &name, None);
            self.children(index, depth + 1);
        }
    }

    fn shown_id(&self, index: usize, name: &str) -> Option<&str> {
        let nodes = self.nodes;
        // A row takes the identifier of the one text it holds.
        let owner = if nodes[index].id.is_empty()
            && matches!(nodes[index].role.as_str(), "AXRow" | "AXCell")
            && self.only_text(index)
        {
            let mut inside = (index + 1..nodes[index].end).filter(|&i| !nodes[i].id.is_empty());
            let first = inside.next()?;
            if inside.next().is_some() {
                return None;
            }
            first
        } else {
            index
        };
        if self.shared[owner] {
            return None;
        }
        short_id(&nodes[owner].id).filter(|id| !id.eq_ignore_ascii_case(name))
    }

    /// Whether a text is the caption of the control right after it, which shows the same name.
    fn captions_next(&self, index: usize, text: &str) -> bool {
        let after = &self.nodes[self.nodes[index].end..];
        let next = after.iter().take(3).find(|next| {
            !(matches!(next.role.as_str(), "AXGroup" | "AXUnknown") && next.name().is_empty())
        });
        next.is_some_and(|next| takes_caption(next) && next.name().trim() == text.trim())
    }

    fn line(&mut self, index: usize, depth: usize, name: &str, value: Option<String>) {
        let node = &self.nodes[index];
        let mut rest = String::new();
        if let Some(value) = value {
            rest.push_str(&format!(" = {}", quote(&value)));
        }
        if !node.options.is_empty() {
            let shown: Vec<String> = node
                .options
                .iter()
                .take(SHOWN_OPTIONS)
                .map(|option| quote(option))
                .collect();
            let more = node.option_count.saturating_sub(shown.len());
            rest.push_str(&format!(" of {}", shown.join(" ")));
            if more > 0 {
                rest.push_str(&format!(" … {more} more"));
            }
        }
        if let Some(id) = self.shown_id(index, name) {
            rest.push_str(&format!(" id={id}"));
        }
        for (flag, word) in [
            (!node.enabled, "disabled"),
            (node.selected, "selected"),
            (node.focused, "focused"),
        ] {
            if flag {
                rest.push_str(&format!(" [{word}]"));
            }
        }
        let control = !matches!(
            node.role.as_str(),
            "AXStaticText" | "AXHeading" | "AXGroup" | "AXRow" | "AXCell" | "AXImage"
        );
        self.lines.push(Line {
            depth,
            role: role_word(node),
            name: name.to_owned(),
            rest,
            control,
            seen: node.on_screen,
            place: None,
        });
    }
}

fn takes_caption(node: &Node) -> bool {
    matches!(
        node.role.as_str(),
        "AXTextField"
            | "AXTextArea"
            | "AXComboBox"
            | "AXPopUpButton"
            | "AXCheckBox"
            | "AXRadioButton"
            | "AXSlider"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::macos::tree::Value;

    fn node(role: &str, end: usize, parent: Option<usize>) -> Node {
        Node {
            role: role.into(),
            enabled: true,
            on_screen: true,
            end,
            parent,
            ..Node::default()
        }
    }

    #[test]
    fn flattens_layout_and_joins_text() {
        let text = |value: &str, id: &str, at: usize, parent: usize| Node {
            value: Some(Value::Text(value.into())),
            id: id.into(),
            ..node("AXStaticText", at + 1, Some(parent))
        };
        let nodes = vec![
            Node {
                title: "计算器".into(),
                ..node("AXWindow", 12, None)
            },
            node("AXGroup", 11, Some(0)),
            Node {
                description: "编辑字段".into(),
                id: "StandardInputView".into(),
                ..node("AXScrollArea", 4, Some(1))
            },
            text("46", "", 3, 2),
            Node {
                description: "全部清除".into(),
                id: "AllClear".into(),
                ..node("AXButton", 5, Some(1))
            },
            Node {
                description: "7".into(),
                id: "Seven".into(),
                enabled: false,
                ..node("AXButton", 6, Some(1))
            },
            Node {
                selected: true,
                ..node("AXRow", 9, Some(1))
            },
            node("AXCell", 9, Some(6)),
            text("外观", "com.apple.Appearance-Settings.extension", 8, 7),
            Node {
                value: Some(Value::Number(1.0)),
                title: "Wi-Fi".into(),
                id: "_NS:34".into(),
                ..node("AXCheckBox", 10, Some(1))
            },
            node("AXImage", 11, Some(1)),
            Node {
                subrole: "AXCloseButton".into(),
                ..node("AXButton", 12, Some(0))
            },
        ];
        let wanted = "app \"Calculator\" window \"计算器\"\n \
            area \"编辑字段\" = \"46\" id=StandardInputView\n \
            button \"全部清除\" id=AllClear\n \
            button \"7\" id=Seven [disabled]\n \
            row \"外观\" id=Appearance-Settings [selected]\n \
            checkbox \"Wi-Fi\" = \"on\"";
        assert_eq!(
            render(
                "Calculator",
                &nodes,
                &Limits {
                    tokens: 1000,
                    lines: 100
                }
            ),
            wanted
        );
        let cut = render(
            "Calculator",
            &nodes,
            &Limits {
                tokens: 1000,
                lines: 2,
            },
        );
        assert!(
            cut.ends_with("id=AllClear\n … 3 more elements not shown"),
            "{cut}"
        );
    }

    #[test]
    fn long_runs_give_way_to_what_comes_after() {
        let mut lines: Vec<(String, bool)> =
            (1..=20).map(|n| (format!(" tab \"{n}\""), true)).collect();
        lines[14].0.push_str(" [selected]");
        lines.push((" field \"Address\"".into(), true));
        let short: Vec<String> = shorten_runs(lines)
            .into_iter()
            .map(|(line, _)| line)
            .collect();
        assert_eq!(short.len(), RUN + 3);
        assert_eq!(short[RUN], " tab \"15\" [selected]");
        assert_eq!(short[RUN + 1], " … 11 more of kind tab; name one to use it");
        assert_eq!(short[RUN + 2], " field \"Address\"");
    }

    #[test]
    fn a_long_run_shows_the_part_in_view() {
        let line = |at: usize, seen: bool| (format!("   text \"{at}\""), seen);
        let lines: Vec<(String, bool)> =
            (0..40).map(|at| line(at, (20..23).contains(&at))).collect();
        let shown: Vec<String> = shorten_runs(lines)
            .into_iter()
            .map(|(line, _)| line)
            .collect();
        assert_eq!(
            shown,
            [
                "   text \"20\"",
                "   text \"21\"",
                "   text \"22\"",
                "   … 37 more of kind text; scroll, then read, to see them"
            ]
        );
    }

    #[test]
    fn a_password_never_shows_its_value() {
        let nodes = vec![
            Node {
                title: "Log in".into(),
                ..node("AXWindow", 2, None)
            },
            Node {
                title: "Password".into(),
                subrole: "AXSecureTextField".into(),
                value: Some(Value::Text("hunter2".into())),
                ..node("AXTextField", 2, Some(0))
            },
        ];
        assert!(
            !render(
                "App",
                &nodes,
                &Limits {
                    tokens: 1000,
                    lines: 100
                }
            )
            .contains("hunter2")
        );
    }
}
