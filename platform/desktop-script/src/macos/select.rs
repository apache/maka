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

//! Finds the element a selector means.

use std::collections::HashMap;

use objc2_core_foundation::CGRect;

use crate::script::Selector;

use super::tree::Node;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    Click,
    Read,
    Type,
    Scroll,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found {
    Nothing,
    /// `control` is false when a click would land on something that is not a control. Such a match
    /// may be a leftover or a caption, so the caller makes sure the window has settled first.
    One {
        index: usize,
        control: bool,
    },
    Many(Vec<usize>),
}

/// The word an outline shows for an element's role, and that selectors accept.
pub fn role_word(node: &Node) -> String {
    match (node.role.as_str(), node.subrole.as_str()) {
        (_, "AXTabButton") => "tab",
        (_, "AXSecureTextField") => "password",
        (_, "AXApplicationDialog" | "AXApplicationAlertDialog") => "dialog",
        ("AXButton", _) => "button",
        ("AXCheckBox" | "AXToggle", _) => "checkbox",
        ("AXRadioButton", _) => "radio",
        ("AXMenuItem" | "AXMenuBarItem" | "AXMenuButton", _) => "menu",
        ("AXPopUpButton", _) => "popup",
        ("AXTextField" | "AXTextArea" | "AXComboBox", _) => "field",
        ("AXStaticText", _) => "text",
        ("AXOutline" | "AXTable" | "AXList" | "AXGrid", _) => "list",
        ("AXScrollArea", _) => "area",
        ("AXTabGroup", _) => "tabs",
        ("AXDisclosureTriangle", _) => "disclosure",
        ("AXIncrementor", _) => "stepper",
        (role, _) => return role.strip_prefix("AX").unwrap_or(role).to_lowercase(),
    }
    .to_owned()
}

fn has_role(node: &Node, role: &str) -> bool {
    let raw = |name: &str| {
        name.strip_prefix("AX")
            .is_some_and(|name| name.eq_ignore_ascii_case(role))
    };
    role_word(node) == role
        || raw(&node.role)
        || raw(&node.subrole)
        || match role {
            "button" => matches!(
                node.role.as_str(),
                "AXMenuButton" | "AXPopUpButton" | "AXDisclosureTriangle"
            ),
            "field" => node.is_secure(),
            "text" => node.is("AXHeading"),
            "row" => node.is("AXCell"),
            "tab" => node.is("AXRadioButton"),
            "popup" => matches!(node.role.as_str(), "AXMenuButton" | "AXComboBox"),
            "switch" | "toggle" => node.is("AXCheckBox"),
            "list" => node.is("AXCollection"),
            _ => false,
        }
}

/// Lowercase, without surrounding space and without the ellipsis or colon that labels end in.
fn fold(text: &str) -> String {
    text.trim()
        .trim_end_matches(['…', '.', ':', '：'])
        .trim_end()
        .to_lowercase()
}

/// Letters and digits only, so that "All Clear" finds the identifier `AllClear`.
fn squash(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// The texts of an element that a person can see.
fn visible_texts(node: &Node) -> impl Iterator<Item = String> {
    let value = matches!(
        node.role.as_str(),
        "AXStaticText" | "AXHeading" | "AXPopUpButton" | "AXLink"
    )
    .then(|| node.value_text())
    .flatten();
    [
        &node.title,
        &node.description,
        &node.label,
        &node.placeholder,
    ]
    .into_iter()
    .cloned()
    .chain(value)
    .chain(window_button(node).map(str::to_owned))
    .filter(|text| !text.is_empty())
}

fn window_button(node: &Node) -> Option<&'static str> {
    Some(match node.subrole.as_str() {
        "AXCloseButton" => "Close",
        "AXMinimizeButton" => "Minimize",
        "AXZoomButton" | "AXFullScreenButton" => "Zoom",
        _ => return None,
    })
}

struct Name {
    folded: String,
    squashed: String,
    /// The name with every number as one zero, when a click may take a control whose number
    /// changed, as the count on a cart or on a like button does after a press.
    numberless: Option<String>,
}

fn numberless(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c.is_ascii_digit() {
            true if out.ends_with('0') => {}
            true => out.push('0'),
            false => out.push(c),
        }
    }
    out
}

/// How well an element matches a name: 0 is best. An identifier that several elements share names
/// a section rather than an element, so it ranks behind every other kind of match.
fn tier(node: &Node, name: &Name, shared: bool) -> Option<u8> {
    let mut best = None::<u8>;
    let mut offer = |tier: u8| best = Some(best.map_or(tier, |b| b.min(tier)));
    for text in visible_texts(node) {
        let text = fold(&text);
        if text == name.folded {
            offer(0);
        } else if name.folded.is_empty() {
            continue;
        } else if text.starts_with(&name.folded) {
            offer(2);
        } else if text.contains(&name.folded) {
            offer(4);
        } else if name
            .numberless
            .as_ref()
            .is_some_and(|wanted| *wanted == numberless(&text))
        {
            offer(9);
        }
    }
    let id = squash(&node.id);
    if !id.is_empty() && !name.squashed.is_empty() && !node.id.starts_with("_NS:") {
        if id == name.squashed {
            offer(if shared { 6 } else { 1 });
        } else if id.starts_with(&name.squashed) {
            offer(if shared { 7 } else { 3 });
        } else if id.contains(&name.squashed) {
            offer(if shared { 8 } else { 5 });
        }
    }
    best
}

/// The element a click on `index` presses: itself when it is a control, else the control or row
/// that contains it.
fn pressed_by_click(nodes: &[Node], index: usize) -> Option<usize> {
    let control = |node: &Node| {
        matches!(
            node.role.as_str(),
            "AXButton"
                | "AXCheckBox"
                | "AXToggle"
                | "AXRadioButton"
                | "AXPopUpButton"
                | "AXMenuButton"
                | "AXMenuItem"
                | "AXMenuBarItem"
                | "AXLink"
                | "AXDisclosureTriangle"
                | "AXTextField"
                | "AXTextArea"
                | "AXComboBox"
                | "AXSlider"
                | "AXIncrementor"
                | "AXRow"
        )
    };
    if control(&nodes[index]) {
        return Some(index);
    }
    let mut cell = nodes[index].is("AXCell").then_some(index);
    let mut at = nodes[index].parent;
    for _ in 0..5 {
        let Some(parent) = at else { break };
        if control(&nodes[parent]) {
            return Some(parent);
        }
        if nodes[parent].is("AXCell") {
            cell = cell.or(Some(parent));
        }
        at = nodes[parent].parent;
    }
    cell
}

/// Elements of the wanted role that have no name of their own but contain the name, as a sidebar
/// row contains its text. An outline shows such an element under that name.
fn named_by_content(
    nodes: &[Node],
    selector: &Selector,
    name: &Name,
    id_uses: &HashMap<&str, usize>,
) -> Vec<(usize, u8)> {
    let Some(role) = &selector.role else {
        return Vec::new();
    };
    let mut found: Vec<(usize, u8)> = Vec::new();
    for node in nodes.iter().skip(1) {
        let Some(tier) = tier(node, name, id_uses[node.id.as_str()] > 1) else {
            continue;
        };
        let mut at = node.parent;
        for _ in 0..5 {
            let Some(parent) = at.filter(|parent| *parent != 0) else {
                break;
            };
            if has_role(&nodes[parent], role) {
                match found.iter_mut().find(|(other, _)| *other == parent) {
                    Some((_, best)) => *best = (*best).min(tier),
                    None => found.push((parent, tier)),
                }
                break;
            }
            at = nodes[parent].parent;
        }
    }
    found
}

/// What a caption stands in front of. A text that says the name, or ends with it as "优惠 -¥20
/// 合计" ends with 合计, is a caption: reading it would return the name. The reader wants what it
/// labels, which is the element after it.
fn captioned(nodes: &[Node], index: usize, name: &Name) -> Option<usize> {
    let node = &nodes[index];
    let ends_with_the_name = |text: String| {
        let text = fold(&text);
        !name.folded.is_empty()
            && text
                .trim_end()
                .trim_end_matches([':', '：'])
                .trim_end()
                .ends_with(name.folded.as_str())
    };
    let says_the_name = matches!(node.role.as_str(), "AXStaticText" | "AXHeading")
        && node
            .value_text()
            .or_else(|| Some(node.name().to_owned()))
            .is_some_and(ends_with_the_name);
    if !says_the_name {
        return None;
    }
    let after = &nodes[node.end..];
    let at = after.iter().take(4).position(|next| {
        !matches!(
            next.role.as_str(),
            "AXGroup" | "AXCell" | "AXRow" | "AXUnknown"
        )
    })?;
    let next = &after[at];
    // A value stands on the line of its caption, after it. The text on the next line is another
    // caption, or a value that was asked for by its own text.
    let (caption, value) = (node.frame, next.frame);
    let middle = |frame: CGRect| frame.origin.y + frame.size.height / 2.0;
    let same_line =
        (middle(caption) - middle(value)).abs() <= caption.size.height.max(value.size.height) / 2.0;
    if !same_line || value.origin.x + 1.0 < caption.origin.x + caption.size.width {
        return None;
    }
    // Choices side by side stand for the one that is chosen.
    if matches!(next.role.as_str(), "AXButton" | "AXRadioButton") {
        return chosen(nodes, node.end + at);
    }
    let has_value = match next.role.as_str() {
        "AXStaticText" => next
            .value_text()
            .is_some_and(|text| !text.trim().is_empty()),
        "AXTextField"
        | "AXTextArea"
        | "AXComboBox"
        | "AXPopUpButton"
        | "AXCheckBox"
        | "AXToggle"
        | "AXSlider"
        | "AXIncrementor"
        | "AXLevelIndicator"
        | "AXProgressIndicator" => next.value.is_some(),
        _ => false,
    };
    has_value.then_some(node.end + at)
}

/// The one that is on among the choices that start at `first`: the elements of its kind that
/// follow it under the same parent. `None` unless exactly one is on.
fn chosen(nodes: &[Node], first: usize) -> Option<usize> {
    let (role, parent) = (&nodes[first].role, nodes[first].parent);
    let mut on = Vec::new();
    let mut at = first;
    while at < nodes.len() && nodes[at].role == *role && nodes[at].parent == parent {
        let node = &nodes[at];
        if node.selected || node.is("AXRadioButton") && node.value_text().as_deref() == Some("on") {
            on.push(at);
        }
        at = node.end.max(at + 1);
    }
    match on[..] {
        [only] => Some(only),
        _ => None,
    }
}

pub fn find(nodes: &[Node], selector: &Selector, purpose: Purpose) -> Found {
    let mut targets = targets(nodes, selector, purpose);
    if let Some(position) = selector.index {
        return match targets.get(position as usize - 1) {
            Some(&(index, control)) => Found::One { index, control },
            None => Found::Nothing,
        };
    }
    let rank =
        |&(index, control): &(usize, bool)| (control, nodes[index].enabled, nodes[index].on_screen);
    let top = targets.iter().map(rank).max();
    targets.retain(|target| Some(rank(target)) == top);
    match targets[..] {
        [] => Found::Nothing,
        [(index, control)] => Found::One { index, control },
        [(index, control), ..] if purpose == Purpose::Read || purpose == Purpose::Scroll => {
            Found::One { index, control }
        }
        _ => Found::Many(targets.iter().map(|(index, _)| *index).collect()),
    }
}

/// Every element that a read by this selector may mean. A read takes the first of them without a
/// word, so a name that is to mean one element tomorrow must have one here.
pub fn read_targets(nodes: &[Node], selector: &Selector) -> Vec<usize> {
    targets(nodes, selector, Purpose::Read)
        .into_iter()
        .map(|(index, _)| index)
        .collect()
}

/// The elements that match the selector best, each with whether a click on it lands on a control.
fn targets(nodes: &[Node], selector: &Selector, purpose: Purpose) -> Vec<(usize, bool)> {
    let folded = fold(&selector.name);
    let has_number = purpose == Purpose::Click && folded.contains(|c: char| c.is_ascii_digit());
    let name = Name {
        numberless: has_number.then(|| numberless(&folded)),
        squashed: squash(&selector.name),
        folded,
    };
    if name.folded.is_empty() && selector.role.is_none() {
        return Vec::new();
    }
    let mut id_uses: HashMap<&str, usize> = HashMap::new();
    for node in nodes {
        *id_uses.entry(&node.id).or_default() += 1;
    }
    let ranked: Vec<(usize, u8)> = nodes
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(_, node)| match &selector.role {
            Some(role) => has_role(node, role),
            // A field's caption has the same name as the field; only the field takes text.
            None if purpose == Purpose::Type => {
                has_role(node, "field")
                    || matches!(node.role.as_str(), "AXPopUpButton" | "AXIncrementor")
            }
            None => true,
        })
        .filter_map(|(index, node)| {
            // An empty name with a role means any element of that role.
            let any = name.folded.is_empty().then_some(0);
            any.or_else(|| tier(node, &name, id_uses[node.id.as_str()] > 1))
                .map(|tier| (index, tier))
        })
        .collect();
    let ranked = if ranked.is_empty() {
        named_by_content(nodes, selector, &name, &id_uses)
    } else {
        ranked
    };
    let Some(best) = ranked.iter().map(|(_, tier)| *tier).min() else {
        return Vec::new();
    };
    let tied: Vec<usize> = ranked
        .iter()
        .filter(|(_, tier)| *tier == best)
        .map(|(index, _)| *index)
        .collect();

    // For a click, several matches inside one control are one target.
    let mut targets: Vec<(usize, bool)> = Vec::new();
    let mut labelled = Vec::new();
    for index in tied {
        let (target, control) = match purpose {
            Purpose::Click => {
                pressed_by_click(nodes, index).map_or((index, false), |control| (control, true))
            }
            Purpose::Read if selector.index.is_none() => match captioned(nodes, index, &name) {
                Some(value) => {
                    labelled.push(value);
                    (value, true)
                }
                None => (index, true),
            },
            _ => (index, true),
        };
        if !targets.iter().any(|(other, _)| *other == target) {
            targets.push((target, control));
        }
    }
    // A text that only says the name, as the row of a sidebar does, is not what a read by the
    // name of a caption asks for.
    if !labelled.is_empty() {
        targets.retain(|(target, _)| labelled.contains(target));
    }
    targets
}

/// Whether a text is on the screen: in a name, a caption or the value of any element.
pub fn shows(nodes: &[Node], text: &str) -> bool {
    let text = fold(text);
    nodes.iter().any(|node| {
        visible_texts(node)
            .chain(node.value_text())
            .any(|shown| fold(&shown).contains(&text))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::macos::tree::Value;

    /// Builds nodes from (depth, role, name, id); the name is the value for a static text.
    fn tree(rows: &[(usize, &str, &str, &str)]) -> Vec<Node> {
        let mut nodes: Vec<Node> = Vec::new();
        let mut path: Vec<usize> = Vec::new();
        for (index, (depth, role, name, id)) in rows.iter().enumerate() {
            path.truncate(*depth);
            let text = *role == "AXStaticText";
            nodes.push(Node {
                role: (*role).into(),
                title: if text { String::new() } else { (*name).into() },
                value: text.then(|| Value::Text((*name).into())),
                id: (*id).into(),
                enabled: true,
                on_screen: true,
                parent: path.last().copied(),
                ..Node::default()
            });
            path.push(index);
        }
        for index in (0..nodes.len()).rev() {
            nodes[index].end = (index + 1..nodes.len())
                .find(|&next| rows[next].0 <= rows[index].0)
                .unwrap_or(nodes.len());
        }
        nodes
    }

    fn pick(nodes: &[Node], line: &str, purpose: Purpose) -> Found {
        let (role, name) = line
            .split_once('|')
            .map_or((None, line), |(role, name)| (Some(role.to_owned()), name));
        let (name, index) = name
            .split_once('#')
            .map_or((name, None), |(name, n)| (name, n.parse().ok()));
        find(
            nodes,
            &Selector {
                role,
                name: name.into(),
                index,
            },
            purpose,
        )
    }

    fn one(index: usize) -> Found {
        Found::One {
            index,
            control: true,
        }
    }

    fn settings() -> Vec<Node> {
        tree(&[
            (0, "AXWindow", "关于本机", "main"),
            (1, "AXOutline", "边栏", ""),
            (2, "AXRow", "", ""),
            (3, "AXCell", "", ""),
            (
                4,
                "AXStaticText",
                "通用",
                "com.apple.systempreferences.GeneralSettings",
            ),
            (2, "AXRow", "", ""),
            (3, "AXCell", "", ""),
            (
                4,
                "AXStaticText",
                "外观",
                "com.apple.Appearance-Settings.extension",
            ),
            (1, "AXStaticText", "Apple M4", "generalSection"),
            (1, "AXButton", "详细信息…", "generalSection"),
            (1, "AXStaticText", "关于本机", ""),
            (1, "AXButton", "Open", ""),
            (1, "AXButton", "Open Recent", ""),
            (1, "AXButton", "Reopen", ""),
        ])
    }

    #[test]
    fn a_click_on_a_text_presses_the_row_around_it() {
        assert_eq!(pick(&settings(), "外观", Purpose::Click), one(5));
        assert_eq!(pick(&settings(), "row|通用", Purpose::Click), one(2));
    }

    #[test]
    fn an_identifier_names_a_localized_control_but_a_shared_one_does_not() {
        // "generalSection" starts with the name, yet it is on two elements.
        assert_eq!(pick(&settings(), "General", Purpose::Click), one(2));
        assert_eq!(
            pick(
                &tree(&[
                    (0, "AXWindow", "", ""),
                    (1, "AXButton", "全部清除", "AllClear")
                ]),
                "All Clear",
                Purpose::Click
            ),
            one(1)
        );
    }

    #[test]
    fn exact_beats_prefix_beats_substring() {
        let nodes = settings();
        assert_eq!(pick(&nodes, "open", Purpose::Click), one(11));
        assert_eq!(pick(&nodes, "open r", Purpose::Click), one(12));
        assert_eq!(pick(&nodes, "详细信息", Purpose::Click), one(9));
        assert_eq!(pick(&nodes, "eope", Purpose::Click), one(13));
    }

    #[test]
    fn a_caption_is_not_a_control() {
        assert_eq!(
            pick(&settings(), "关于本机", Purpose::Click),
            Found::One {
                index: 10,
                control: false
            }
        );
        assert_eq!(
            pick(&settings(), "button|关于本机", Purpose::Click),
            Found::Nothing
        );
    }

    #[test]
    fn reading_a_caption_gives_what_it_labels() {
        let nodes = tree(&[
            (0, "AXWindow", "", ""),
            (1, "AXStaticText", "芯片", ""),
            (1, "AXStaticText", "Apple M4", ""),
            (1, "AXStaticText", "颜色", ""),
            (1, "AXPopUpButton", "颜色", ""),
            (1, "AXStaticText", "保障", ""),
            (1, "AXButton", "详细信息…", ""),
        ]);
        assert_eq!(pick(&nodes, "芯片", Purpose::Read), one(2));
        let mut next_line = tree(&[
            (0, "AXWindow", "", ""),
            (1, "AXStaticText", "Apple M4", ""),
            (1, "AXStaticText", "内存", ""),
        ]);
        next_line[2].frame.origin.y = 30.0;
        assert_eq!(pick(&next_line, "Apple M4", Purpose::Read), one(1));
        assert_eq!(pick(&nodes, "保障", Purpose::Read), one(5));
        let total = tree(&[
            (0, "AXWindow", "", ""),
            (1, "AXStaticText", "优惠 -¥20\u{3000}合计 ", ""),
            (1, "AXStaticText", "¥268", ""),
        ]);
        assert_eq!(pick(&total, "合计", Purpose::Read), one(2));
        assert_eq!(
            pick(&nodes, "芯片", Purpose::Click),
            Found::One {
                index: 1,
                control: false
            }
        );
        let mut nodes = nodes;
        nodes[4].value = Some(Value::Text("自动".into()));
        assert_eq!(pick(&nodes, "颜色", Purpose::Read), one(4));
    }

    #[test]
    fn reading_the_caption_of_choices_gives_the_one_that_is_on() {
        let mut nodes = tree(&[
            (0, "AXWindow", "外观", ""),
            (1, "AXRow", "", ""),
            (2, "AXStaticText", "外观", ""),
            (1, "AXGroup", "", ""),
            (2, "AXStaticText", "外观", ""),
            (2, "AXButton", "自动", ""),
            (2, "AXButton", "浅色", ""),
            (2, "AXButton", "深色", ""),
            (2, "AXStaticText", "颜色", ""),
            (2, "AXButton", "多色", ""),
        ]);
        nodes[6].selected = true;
        nodes[2].frame.origin.y = 100.0;
        // The row of the sidebar says the name too, and has nothing beside it.
        assert_eq!(pick(&nodes, "外观", Purpose::Read), one(6));
        assert_eq!(
            read_targets(
                &nodes,
                &Selector {
                    role: Some("text".into()),
                    name: "外观".into(),
                    index: None
                }
            ),
            [6]
        );
        assert_eq!(pick(&nodes, "颜色", Purpose::Read), one(8));
        nodes[7].selected = true;
        assert_eq!(pick(&nodes, "外观", Purpose::Read), one(2));
        assert_eq!(pick(&nodes, "外观", Purpose::Click), one(1));
    }

    #[test]
    fn equal_matches_are_ambiguous_for_a_click_and_ordered_for_a_read() {
        let nodes = tree(&[
            (0, "AXWindow", "", ""),
            (1, "AXButton", "Add", ""),
            (1, "AXButton", "Add", ""),
        ]);
        assert_eq!(pick(&nodes, "Add", Purpose::Click), Found::Many(vec![1, 2]));
        assert_eq!(pick(&nodes, "Add#2", Purpose::Click), one(2));
        assert_eq!(pick(&nodes, "Add#3", Purpose::Click), Found::Nothing);
        assert_eq!(pick(&nodes, "Add", Purpose::Read), one(1));
        let mut nodes = nodes;
        nodes[1].enabled = false;
        assert_eq!(pick(&nodes, "Add", Purpose::Click), one(2));
    }

    #[test]
    fn a_click_finds_a_control_whose_number_changed() {
        let nodes = tree(&[
            (0, "AXWindow", "", ""),
            (1, "AXLink", "购物车 (2)", ""),
            (1, "AXButton", "赞 12", ""),
            (1, "AXButton", "赞 7", ""),
        ]);
        assert_eq!(pick(&nodes, "购物车 (0)", Purpose::Click), one(1));
        assert_eq!(pick(&nodes, "购物车 (0)", Purpose::Read), Found::Nothing);
        assert_eq!(pick(&nodes, "赞 12", Purpose::Click), one(2));
        assert_eq!(
            pick(&nodes, "赞 13", Purpose::Click),
            Found::Many(vec![2, 3])
        );
    }

    #[test]
    fn typing_picks_the_field_and_not_its_caption() {
        let mut nodes = tree(&[
            (0, "AXWindow", "", ""),
            (1, "AXStaticText", "Name", ""),
            (1, "AXTextField", "", ""),
        ]);
        nodes[2].label = "Name:".into();
        assert_eq!(pick(&nodes, "Name", Purpose::Type), one(2));
        assert_eq!(pick(&nodes, "field|", Purpose::Read), one(2));
    }
}
