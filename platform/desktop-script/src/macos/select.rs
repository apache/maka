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
        (_, "AXSwitch") => "switch",
        ("AXButton", _) => "button",
        ("AXCheckBox" | "AXToggle", _) => "checkbox",
        ("AXRadioButton", _) => "radio",
        ("AXMenuItem" | "AXMenuBarItem" | "AXMenuButton", _) => "menu",
        ("AXPopUpButton", _) => "popup",
        ("AXTextField" | "AXTextArea" | "AXComboBox", _) => "field",
        ("AXStaticText", _) => "text",
        ("AXOutline" | "AXTable" | "AXList" | "AXGrid", _) => "list",
        ("AXScrollArea", _) => "area",
        (super::picture::PANE, _) => "part",
        ("AXTabGroup", _) => "tabs",
        ("AXDisclosureTriangle", _) => "disclosure",
        ("AXIncrementor", _) => "stepper",
        ("AXDateTimeArea", _) => "date",
        ("AXColorWell", _) => "color",
        ("AXLevelIndicator", _) => "level",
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
            "checkbox" => node.is_switch(),
            "combo" | "combobox" => node.is("AXComboBox"),
            "colour" => node.is("AXColorWell"),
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
        if let Some(tier) = tier_of_text(&text, name) {
            offer(tier);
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

/// How well one text says a name: 0 is best.
fn tier_of_text(text: &str, name: &Name) -> Option<u8> {
    let text = fold(text);
    if text == name.folded {
        Some(0)
    } else if name.folded.is_empty() {
        None
    } else if text.starts_with(&name.folded) {
        Some(2)
    } else if text.contains(&name.folded) {
        Some(4)
    } else if name
        .numberless
        .as_ref()
        .is_some_and(|wanted| *wanted == numberless(&text))
    {
        Some(9)
    } else {
        None
    }
}

/// How well the text that a field holds says a name. A field in a list has no name of its own
/// that tells it from the fields of the other rows: a person calls it by what it shows.
fn tier_of_value(node: &Node, name: &Name) -> Option<u8> {
    let value = node
        .value_text()
        .filter(|_| node.takes_text() && !node.is_secure())?;
    tier_of_text(&value, name).filter(|tier| *tier < 9)
}

/// The place of an element among those of its kind, as a line that names the kind alone counts
/// them: `click button #3`.
pub fn place_in_kind(nodes: &[Node], index: usize) -> Option<usize> {
    let selector = Selector {
        role: Some(role_word(&nodes[index])),
        name: String::new(),
        index: None,
        within: None,
        at: None,
    };
    targets(nodes, &selector, Purpose::Click)
        .iter()
        .position(|(at, _)| *at == index)
        .map(|at| at + 1)
}

/// Whether an element is the app's own, and not a part of a web page.
pub fn in_app(nodes: &[Node], index: usize) -> bool {
    std::iter::successors(nodes[index].parent, |&at| nodes[at].parent)
        .all(|at| !nodes[at].is("AXWebArea"))
}

/// Whether an element stands in a row of an app's own table, and not in one of a web page.
fn in_row_of_app(nodes: &[Node], index: usize) -> bool {
    in_app(nodes, index)
        && std::iter::successors(nodes[index].parent, |&at| nodes[at].parent)
            .any(|at| nodes[at].is("AXRow"))
}

/// What a row of a table shows, as the outline writes it in one line: the texts and the values
/// of the fields in its cells, with commas between. A line may name the row by all of it.
fn row_tier(nodes: &[Node], index: usize, name: &Name) -> Option<u8> {
    if !nodes[index].is("AXRow") || !name.folded.contains(", ") {
        return None;
    }
    tier_of_text(&row_cells(nodes, index).join(", "), name).filter(|tier| *tier < 9)
}

/// What the cells of a row show: its texts and the values of its fields, in their order.
pub fn row_cells(nodes: &[Node], row: usize) -> Vec<String> {
    let shown = |node: &Node| match node.role.as_str() {
        "AXStaticText" => node.value_text(),
        "AXTextField" if !node.is_secure() => node.value_text(),
        _ => None,
    };
    nodes[row + 1..nodes[row].end.max(row + 1)]
        .iter()
        .filter_map(shown)
        .filter(|text| !text.trim().is_empty())
        .collect()
}

/// Whether a list still has a row whose cells show exactly these texts.
pub fn shows_row(nodes: &[Node], cells: &[String]) -> bool {
    (1..nodes.len()).any(|at| nodes[at].is("AXRow") && row_cells(nodes, at) == cells)
}

/// The elements that stand in the part of the window that a text names: the row, box, group or
/// section that shows the text. An element is in the smallest such part around it, and of all
/// candidates those in the smallest part are meant: of two boxes "Sync" and "Notifications" in
/// one pane, the checkbox in the box "Sync" is in a smaller part that says "Sync" than the other.
fn scoped(
    nodes: &[Node],
    candidates: Vec<(usize, u8)>,
    part: &str,
    name: &Name,
) -> Vec<(usize, u8)> {
    let folded = fold(part);
    let part = Name {
        numberless: None,
        squashed: squash(part),
        folded,
    };
    if part.folded.is_empty() {
        return candidates;
    }
    let says: Vec<Option<u8>> = nodes
        .iter()
        .enumerate()
        .map(|(index, node)| {
            let named = visible_texts(node)
                .filter_map(|text| tier_of_text(&text, &part))
                .min();
            [
                named,
                tier_of_value(node, &part),
                row_tier(nodes, index, &part),
            ]
            .into_iter()
            .flatten()
            .min()
        })
        .collect();
    // An exact text names a part before one that only starts with the words or holds them.
    for loosest in [0, 4] {
        let mut before = vec![0usize; nodes.len() + 1];
        for (index, tier) in says.iter().enumerate() {
            before[index + 1] =
                before[index] + usize::from(tier.is_some_and(|tier| tier <= loosest));
        }
        let said_in = |from: usize, to: usize| before[to] - before[from];
        let size_of_part = |index: usize| {
            let own = said_in(index, nodes[index].end.max(index + 1));
            // An element that says the text itself is the smallest part that says it. What it
            // holds is in a part of the same size, so a row whose name ends in the words of a
            // text in it does not win over that text.
            // Not so a title: the heading "Delete row" is not the "Delete" in "Delete row". One
            // text gives it the name and names the part, so it stands in the part around it that
            // holds more than the title, as the button below it does.
            let node = &nodes[index];
            let title = !name.folded.is_empty()
                && says[index].is_some_and(|tier| tier <= loosest)
                && tier_of_value(node, &part).is_none()
                && row_tier(nodes, index, &part).is_none()
                && visible_texts(node)
                    .filter(|text| tier_of_text(text, &part).is_some_and(|tier| tier <= loosest))
                    .all(|text| tier_of_text(&text, name).is_some());
            if own > 0 && !title {
                return Some(nodes[index].end.max(index + 1) - index);
            }
            let mut at = nodes[index].parent;
            while let Some(parent) = at {
                let said = said_in(parent, nodes[parent].end);
                let size = nodes[parent].end - parent;
                if if title { said < size } else { said > own } {
                    return Some(size);
                }
                at = nodes[parent].parent;
            }
            None
        };
        let sized: Vec<((usize, u8), usize)> = candidates
            .iter()
            .filter_map(|&candidate| Some((candidate, size_of_part(candidate.0)?)))
            .collect();
        if let Some(smallest) = sized.iter().map(|(_, size)| *size).min() {
            return sized
                .into_iter()
                .filter(|(_, size)| *size == smallest)
                .map(|(candidate, _)| candidate)
                .collect();
        }
    }
    Vec::new()
}

/// What a click finds that names a button or a link when no element of that kind has the name:
/// the element of another kind that has the name whole. A page may make a button from a plain
/// element, which says no kind, and the outline then calls it a text.
pub fn find_of_other_kind(nodes: &[Node], selector: &Selector) -> Found {
    if !matches!(selector.role.as_deref(), Some("button" | "link"))
        || selector.name.trim().is_empty()
    {
        return Found::Nothing;
    }
    let name = fold(&selector.name);
    let whole = |index: usize| {
        (index..nodes[index].end.max(index + 1))
            .any(|at| visible_texts(&nodes[at]).any(|text| fold(&text) == name))
    };
    // A page makes a button from a plain element, not from an option: the option that carries
    // the words of a button beside it, as Buy over a button Buy, is not what the line names.
    let option =
        |index: usize| nodes[index].is("AXRadioButton") && nodes[index].subrole != "AXTabButton";
    let any = find(
        nodes,
        &Selector {
            role: None,
            ..selector.clone()
        },
        Purpose::Click,
    );
    // Of an option and a text with the same words, a search for any kind gives the option.
    let found = match any {
        Found::One { index, .. } if option(index) => find(
            nodes,
            &Selector {
                role: Some("text".into()),
                ..selector.clone()
            },
            Purpose::Click,
        ),
        other => other,
    };
    match found {
        Found::One { index, control } if whole(index) && !option(index) => {
            Found::One { index, control }
        }
        Found::Many(candidates) if candidates.iter().all(|&index| whole(index)) => {
            let rest: Vec<usize> = candidates
                .into_iter()
                .filter(|&index| !option(index))
                .collect();
            match rest[..] {
                [] => Found::Nothing,
                [index] => Found::One {
                    index,
                    control: false,
                },
                _ => Found::Many(rest),
            }
        }
        _ => Found::Nothing,
    }
}

/// What a click means that names a button or a link, when what `found` of that kind has the
/// name only as a part of its own and an element of another kind has it whole: that element. A
/// page makes its button from a text, the outline calls it a text, and a button beside it whose
/// name begins with the same words is not the one that the line names.
pub fn whole_of_other_kind(nodes: &[Node], selector: &Selector, found: &Found) -> Option<Found> {
    let whole = |index: usize| has_whole_name(&nodes[index], &selector.name);
    let partial = match found {
        Found::One { index, .. } => !whole(*index),
        Found::Many(candidates) => !candidates.iter().any(|&index| whole(index)),
        Found::Nothing => false,
    };
    Some(find_of_other_kind(nodes, selector)).filter(|other| partial && *other != Found::Nothing)
}

/// Whether the element is called just `name`, or shows just that.
pub fn has_whole_name(node: &Node, name: &str) -> bool {
    let name = fold(name);
    fold(node.name()) == name || node.value_text().is_some_and(|value| fold(&value) == name)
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
    // A row of a page's table is not a thing to press: the page listens on the cell or on a
    // plain element in it, so the click goes to the very element that was named.
    let native = in_app(nodes, index);
    // A cell of a page is pressed where its one control or its one text is: the middle of the
    // cell may be beside a small button, and a plain element takes the click only on itself.
    if !native && nodes[index].is("AXCell") {
        let inside = index + 1..nodes[index].end.max(index + 1);
        let controls: Vec<usize> = inside.clone().filter(|&at| control(&nodes[at])).collect();
        let leaves: Vec<usize> = inside.filter(|&at| nodes[at].end <= at + 1).collect();
        match (&controls[..], &leaves[..]) {
            (&[only], _) | (&[], &[only]) => return Some(only),
            _ => {}
        }
    }
    let mut cell = nodes[index].is("AXCell").then_some(index);
    let mut at = nodes[index].parent;
    for _ in 0..5 {
        let Some(parent) = at else { break };
        if control(&nodes[parent]) && (native || !nodes[parent].is("AXRow")) {
            return Some(parent);
        }
        if native && nodes[parent].is("AXCell") {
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
        let named = tier(node, name, id_uses[node.id.as_str()] > 1);
        let Some(tier) = [named, tier_of_value(node, name)]
            .into_iter()
            .flatten()
            .min()
        else {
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
    // A term of a page's list of terms names the definition after it, wherever the page draws that.
    let term = Some(index)
        .filter(|_| node.subrole == "AXTerm")
        .or_else(|| {
            node.parent
                .filter(|&parent| nodes[parent].subrole == "AXTerm")
        });
    if let Some(defined) = term
        .map(|term| nodes[term].end)
        .filter(|&next| next < nodes.len() && nodes[next].subrole == "AXDefinition")
        && ends_with_the_name(super::tree::read_value(nodes, index))
    {
        return Some(defined);
    }
    let says_the_name = matches!(node.role.as_str(), "AXStaticText" | "AXHeading")
        && node
            .value_text()
            .or_else(|| Some(node.name().to_owned()))
            .is_some_and(ends_with_the_name);
    // A price or a number is a value and labels nothing: a read by its own text means itself.
    let is_number = name.folded.chars().any(|c| c.is_ascii_digit())
        && !name.folded.chars().any(char::is_alphabetic);
    if !says_the_name || is_number {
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
    // A row of an app's list is selected in view or out of it, so a row in view does not win
    // over one of the same name further down another list.
    let reachable =
        |index: usize| nodes[index].on_screen || nodes[index].is("AXRow") && in_app(nodes, index);
    let rank =
        |&(index, control): &(usize, bool)| (control, nodes[index].enabled, reachable(index));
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

/// The text that a line means in a window that was read from its picture. Such a text is read a
/// little differently each time, as "[47条]" and then "［48条］", or "…" and then "⋯", so the one
/// that is nearly the same is taken, when only one is. A number in it must be the same.
pub fn find_misread(nodes: &[Node], selector: &Selector) -> Found {
    if selector.index.is_some()
        || selector.within.is_some()
        || !matches!(selector.role.as_deref(), None | Some("text"))
    {
        return Found::Nothing;
    }
    let mut near: Vec<usize> = Vec::new();
    for (index, node) in nodes.iter().enumerate() {
        if node.drawn.is_some()
            && node.is("AXStaticText")
            && node
                .value_text()
                .is_some_and(|text| reads_alike(&selector.name, &text))
        {
            near.push(index);
        }
    }
    match near[..] {
        [] => Found::Nothing,
        [index] => Found::One {
            index,
            control: true,
        },
        _ => Found::Many(near),
    }
}

const NUMBERS: &str = "一二三四五六七八九十两甲乙丙丁";

/// The name in a goal that a text is nearly but not quite: a goal for the group 爬山二群 does not
/// mean 爬山群. Only a character inside the name that the text lacks, or another number, makes
/// it another name: a letter may have been misread, and a person may leave out a surname.
pub fn other_name(goal: &str, text: &str) -> Option<String> {
    let is_number = |c: char| c.is_ascii_digit() || NUMBERS.contains(c);
    let is_name = |c: char| c.is_alphanumeric();
    let goal: Vec<char> = goal.chars().filter(|c| !c.is_whitespace()).collect();
    let name: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
    let n = name.len();
    if !(3..=20).contains(&n)
        || !name.iter().all(|&c| is_name(c))
        || goal.windows(n).any(|part| part == name)
    {
        return None;
    }
    let han = name.iter().all(|c| !c.is_ascii());
    let wider = goal.windows(n + 1).find(|part| {
        (1..n).any(|at| {
            let misread = part[..at]
                .iter()
                .chain(&part[at + 1..])
                .zip(&name)
                .filter(|(a, b)| a != b)
                .count();
            is_name(part[at])
                && misread <= usize::from(n >= 5)
                && (is_number(part[at]) || han && n >= 4)
        })
    });
    let renumbered = goal.windows(n).find(|part| {
        let mut others = part.iter().zip(&name).filter(|(a, b)| a != b);
        others
            .next()
            .is_some_and(|(&a, &b)| is_number(a) && is_number(b))
            && others.next().is_none()
    });
    wider.or(renumbered).map(|part| part.iter().collect())
}

/// Whether two texts are one text that was read twice from a picture.
pub fn reads_alike(a: &str, b: &str) -> bool {
    /// Fewer letters than this tell too little: one other letter makes another name, as of two
    /// chats that differ in it, and a message would go to the wrong one.
    const LEAST: usize = 12;
    /// Of so many letters one may differ.
    const ONE_IN: usize = 10;
    const NOT: &[&str] = &[
        "不", "未", "无", "無", "非", "别", "勿", "取消", "not", "don't", "cancel", "dis", "un",
    ];
    // The count of unread messages stands in brackets before the text, and changes by itself.
    fn told(text: &str) -> &str {
        let text = text.trim();
        let counted = text
            .strip_prefix(['[', '［', '【'])
            .and_then(|rest| rest.split_once([']', '］', '】']));
        counted
            .filter(|(count, _)| {
                count.starts_with(|c: char| c.is_ascii_digit()) && count.chars().count() <= 6
            })
            .map_or(text, |(_, rest)| rest)
    }
    let letters = |text: &str| squash(told(text)).chars().collect::<Vec<char>>();
    let digits = |text: &[char]| {
        text.iter()
            .filter(|c| c.is_ascii_alphanumeric() && !c.is_alphabetic() || NUMBERS.contains(**c))
            .copied()
            .collect::<Vec<char>>()
    };
    let turns = |text: &str| {
        NOT.iter()
            .filter(|not| text.to_lowercase().contains(**not))
            .count()
    };
    let same_sense = turns(a) == turns(b);
    let (a, b) = (letters(a), letters(b));
    if a == b {
        return !a.is_empty();
    }
    let longest = a.len().max(b.len());
    if a.len().min(b.len()) < LEAST
        || !same_sense
        || digits(&a) != digits(&b)
        || a.len().abs_diff(b.len()) * ONE_IN > longest
    {
        return false;
    }
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.iter().enumerate() {
        let mut corner = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let change = corner + usize::from(x != y);
            corner = row[j + 1];
            row[j + 1] = change.min(corner + 1).min(row[j] + 1);
        }
    }
    row[b.len()] * ONE_IN <= longest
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
                .or_else(|| row_tier(nodes, index, &name))
                .map(|tier| (index, tier))
        })
        .collect();
    let of_kind = |node: &Node| match &selector.role {
        Some(role) => has_role(node, role),
        None => true,
    };
    // A field that no name finds goes by the text it holds, as the outline shows it.
    let by_value = || {
        nodes
            .iter()
            .enumerate()
            .skip(1)
            .filter(|(_, node)| of_kind(node))
            .filter_map(|(index, node)| Some((index, tier_of_value(node, &name)?)))
            .collect::<Vec<_>>()
    };
    // So does a click, when nothing with the name can be pressed: the name of a file stands in
    // its row as a field, and beside the list as a plain text.
    let unpressable = purpose == Purpose::Click
        && ranked
            .iter()
            .all(|&(index, _)| in_app(nodes, index) && pressed_by_click(nodes, index).is_none());
    let mut ranked = ranked;
    if !name.folded.is_empty() && (ranked.is_empty() || unpressable) {
        let held = by_value();
        if !held.is_empty() {
            ranked = held;
        }
    } else if !name.folded.is_empty() && purpose == Purpose::Click {
        // A folder may stand in a sidebar by its name and in the list of files as a field: both
        // are what the line may mean, and the line must say which.
        for (index, tier) in by_value() {
            if in_row_of_app(nodes, index) && !ranked.iter().any(|(other, _)| *other == index) {
                ranked.push((index, tier));
            }
        }
    }
    let ranked = if ranked.is_empty() {
        named_by_content(nodes, selector, &name, &id_uses)
    } else {
        ranked
    };
    let ranked = match &selector.within {
        Some(part) => scoped(nodes, ranked, part, &name),
        None => ranked,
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

    #[test]
    fn a_text_that_was_read_twice_from_a_picture_is_one_text_and_another_number_is_another() {
        assert!(reads_alike(
            "［47条］ 虎嗅APP：一个时代结束…",
            "[48条]虎嗅APP：一个时代结束⋯"
        ));
        assert!(reads_alike(
            "为什么你的数据库连接池总是不够用",
            "为什么你的数据库连接地总是不够用"
        ));
        assert!(!reads_alike(
            "十年期收益率收在 4.37%",
            "十年期收益率收在 4.31%"
        ));
        assert!(!reads_alike("王师傅", "李师傅"));
        assert!(!reads_alike("周末爬山群东", "周末爬山群西"));
        assert!(!reads_alike(
            "产品研发中心每日站会通知群一组",
            "产品研发中心每日站会通知群二组"
        ));
        assert!(!reads_alike(
            "我已阅读并同意以上全部条款内容",
            "我已阅读并不同意以上全部条款内容"
        ));
        assert!(!reads_alike("Pay the water bill", "Pay the phone bill"));
    }

    #[test]
    fn a_name_that_lacks_a_character_of_the_goals_name_is_another_name() {
        assert_eq!(
            other_name("给周末爬山二群发消息说我不去了", "周末爬山群").as_deref(),
            Some("周末爬山二群")
        );
        // A letter of it may have been misread besides.
        assert_eq!(
            other_name("给周末爬山二群发消息说我不去了", "周未爬山群").as_deref(),
            Some("周末爬山二群")
        );
        assert_eq!(
            other_name("告诉产品三组开会", "产品二组").as_deref(),
            Some("产品三组")
        );
        assert_eq!(
            other_name("Write to Team 3", "Team2").as_deref(),
            Some("Team3")
        );
        for (goal, name) in [
            ("告诉周末爬山群我明天晚到", "周未爬山群"),
            ("告诉周末爬山群我明天晚到", "周末爬山群"),
            ("给小满发消息", "林小满"),
            ("看一下朋友圈", "看一看"),
            ("看看公众号的推文", "订阅号消息"),
            ("Tell Ana and Bob", "Anna"),
        ] {
            assert_eq!(other_name(goal, name), None, "{goal} {name}");
        }
    }

    #[test]
    fn a_row_is_known_again_by_what_its_cells_show() {
        let nodes = tree(&[
            (0, "AXWindow", "Files", ""),
            (1, "AXTable", "Files", ""),
            (2, "AXRow", "", ""),
            (3, "AXCell", "", ""),
            (4, "AXStaticText", "todo.txt", ""),
            (3, "AXCell", "", ""),
            (4, "AXStaticText", "2 KB", ""),
            (2, "AXRow", "", ""),
            (3, "AXCell", "", ""),
            (4, "AXStaticText", "todo copy.txt", ""),
            (3, "AXCell", "", ""),
            (4, "AXStaticText", "2 KB", ""),
        ]);
        assert_eq!(row_cells(&nodes, 2), ["todo.txt", "2 KB"]);
        assert!(shows_row(
            &nodes,
            &["todo.txt".to_owned(), "2 KB".to_owned()]
        ));
        assert!(!shows_row(&nodes, &["todo.txt".to_owned()]));
        assert!(!shows_row(
            &nodes,
            &["notes.md".to_owned(), "2 KB".to_owned()]
        ));
    }

    fn pick(nodes: &[Node], line: &str, purpose: Purpose) -> Found {
        let (role, name) = line
            .split_once('|')
            .map_or((None, line), |(role, name)| (Some(role.to_owned()), name));
        let (name, index) = name
            .split_once('#')
            .map_or((name, None), |(name, n)| (name, n.parse().ok()));
        let (name, within) = name
            .split_once('@')
            .map_or((name, None), |(name, part)| (name, Some(part.to_owned())));
        find(
            nodes,
            &Selector {
                role,
                name: name.into(),
                index,
                within,
                at: None,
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
    fn reading_a_term_of_a_page_gives_its_definition() {
        let mut nodes = tree(&[
            (0, "AXWebArea", "Quote", ""),
            (1, "AXGroup", "52-week low", ""),
            (2, "AXStaticText", "52-week low", ""),
            (1, "AXGroup", "", ""),
            (2, "AXStaticText", "39.55", ""),
            (1, "AXGroup", "52-week high", ""),
            (2, "AXStaticText", "52-week high", ""),
            (1, "AXGroup", "", ""),
            (2, "AXStaticText", "47.55", ""),
        ]);
        for (at, subrole) in [
            (1, "AXTerm"),
            (3, "AXDefinition"),
            (5, "AXTerm"),
            (7, "AXDefinition"),
        ] {
            nodes[at].subrole = subrole.into();
        }
        let read = |role: Option<&str>, name: &str| match find(
            &nodes,
            &Selector {
                role: role.map(str::to_owned),
                name: name.into(),
                index: None,
                within: None,
                at: None,
            },
            Purpose::Read,
        ) {
            Found::One { index, .. } => crate::macos::tree::read_value(&nodes, index),
            other => format!("{other:?}"),
        };
        assert_eq!(read(Some("group"), "52-week low"), "39.55");
        assert_eq!(read(None, "52-week high"), "47.55");
        assert_eq!(read(Some("text"), "52-week low"), "39.55");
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
        // A price is a value: read by its own text, it is itself and not what stands after it.
        let priced = tree(&[
            (0, "AXWindow", "", ""),
            (1, "AXStaticText", "¥708", ""),
            (1, "AXStaticText", "Seller Dou · Bao'an", ""),
        ]);
        assert_eq!(pick(&priced, "¥708", Purpose::Read), one(1));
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
                    index: None,
                    within: None,
                    at: None,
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

    fn form() -> Vec<Node> {
        let mut nodes = tree(&[
            (0, "AXWindow", "Form", ""),
            (1, "AXTable", "", ""),
            (2, "AXRow", "", ""),
            (3, "AXCell", "", ""),
            (4, "AXTextField", "", ""),
            (3, "AXCell", "", ""),
            (4, "AXTextField", "", ""),
            (2, "AXRow", "", ""),
            (3, "AXCell", "", ""),
            (4, "AXTextField", "", ""),
            (3, "AXCell", "", ""),
            (4, "AXTextField", "", ""),
            (1, "AXGroup", "", ""),
            (2, "AXGroup", "", ""),
            (3, "AXStaticText", "Sync", ""),
            (3, "AXCheckBox", "Enable", ""),
            (2, "AXGroup", "", ""),
            (3, "AXStaticText", "Notifications", ""),
            (3, "AXCheckBox", "Enable", ""),
            (1, "AXTextField", "Search", ""),
        ]);
        for (index, label, value) in [
            (4, "Item", "Paper"),
            (6, "Qty", "3"),
            (9, "Item", "Folders"),
            (11, "Qty", "4"),
        ] {
            nodes[index].label = label.into();
            nodes[index].value = Some(Value::Text(value.into()));
        }
        nodes[19].value = Some(Value::Text("Folders".into()));
        nodes
    }

    #[test]
    fn a_field_goes_by_the_text_it_holds_when_no_name_finds_one() {
        let nodes = form();
        assert_eq!(pick(&nodes, "Paper", Purpose::Click), one(4));
        assert_eq!(pick(&nodes, "field|paper", Purpose::Type), one(4));
        // A row goes by what its fields hold, and a click on it presses the row.
        assert_eq!(pick(&nodes, "row|Paper", Purpose::Click), one(2));
        // A name comes before a value: the field "Search" holds "Folders" too.
        assert_eq!(pick(&nodes, "Search", Purpose::Type), one(19));
        assert_eq!(
            pick(&nodes, "Folders", Purpose::Click),
            Found::Many(vec![9, 19])
        );
        assert_eq!(pick(&nodes, "row|Folders", Purpose::Click), one(7));
        // A row of a sidebar with the name of a field in the table: the line must say which.
        let mut with_sidebar = nodes.clone();
        with_sidebar[0].end += 2;
        with_sidebar.push(Node {
            role: "AXRow".into(),
            enabled: true,
            on_screen: true,
            parent: Some(0),
            end: 22,
            ..Node::default()
        });
        with_sidebar.push(Node {
            role: "AXStaticText".into(),
            value: Some(Value::Text("Paper".into())),
            enabled: true,
            on_screen: true,
            parent: Some(20),
            end: 22,
            ..Node::default()
        });
        assert_eq!(
            pick(&with_sidebar, "Paper", Purpose::Click),
            Found::Many(vec![20, 4])
        );
        assert_eq!(
            pick(&with_sidebar, "row|Paper", Purpose::Click),
            Found::Many(vec![2, 20])
        );
        assert_eq!(pick(&with_sidebar, "field|Paper", Purpose::Click), one(4));
        // The row of the table may be out of view: it is as much a row of that name.
        let mut out_of_view = with_sidebar.clone();
        (2..7).for_each(|at| out_of_view[at].on_screen = false);
        assert_eq!(
            pick(&out_of_view, "row|Paper", Purpose::Click),
            Found::Many(vec![2, 20])
        );
        // A plain text that says the name too, as a preview does, cannot be pressed: the field can.
        let mut with_preview = nodes.clone();
        with_preview[0].end += 1;
        with_preview.push(Node {
            role: "AXStaticText".into(),
            value: Some(Value::Text("Paper".into())),
            enabled: true,
            on_screen: true,
            parent: Some(0),
            end: 21,
            ..Node::default()
        });
        assert_eq!(pick(&with_preview, "Paper", Purpose::Click), one(4));
    }

    #[test]
    fn an_element_is_found_in_the_part_of_the_window_that_a_text_names() {
        let nodes = form();
        assert_eq!(
            pick(&nodes, "Enable", Purpose::Click),
            Found::Many(vec![15, 18])
        );
        assert_eq!(pick(&nodes, "Enable@Sync", Purpose::Click), one(15));
        assert_eq!(
            pick(&nodes, "checkbox|Enable@notifications", Purpose::Click),
            one(18)
        );
        assert_eq!(pick(&nodes, "Qty@Folders", Purpose::Type), one(11));
        // The part may be the row as the outline writes it, and so may the name of a row.
        assert_eq!(pick(&nodes, "Qty@Folders, 4", Purpose::Type), one(11));
        assert_eq!(pick(&nodes, "row|Paper, 3", Purpose::Click), one(2));
        assert_eq!(pick(&nodes, "Folders, 4", Purpose::Click), one(7));
        // The part may be the element itself: the field "Item" that holds "Folders".
        assert_eq!(pick(&nodes, "Item@Folders", Purpose::Type), one(9));
        assert_eq!(pick(&nodes, "field|Qty@Paper", Purpose::Type), one(6));
        // A kind alone, in a part.
        assert_eq!(pick(&nodes, "checkbox|@Sync", Purpose::Click), one(15));
        // The whole window is a part too, and the smallest part that says the text wins.
        assert_eq!(pick(&nodes, "Search@Form", Purpose::Type), one(19));
        assert_eq!(
            pick(&nodes, "Enable@Nowhere", Purpose::Click),
            Found::Nothing
        );
        // A part that only starts with the words is taken when none says them exactly.
        assert_eq!(pick(&nodes, "Enable@Notif", Purpose::Click), one(18));
    }

    #[test]
    fn a_click_on_a_button_that_the_page_made_from_a_text_finds_the_text() {
        let nodes = tree(&[
            (0, "AXWindow", "Booking", ""),
            (1, "AXButton", "Back", ""),
            (1, "AXStaticText", "Next", ""),
            (1, "AXStaticText", "Next steps are below", ""),
        ]);
        let button = |name: &str| Selector {
            role: Some("button".into()),
            name: name.into(),
            index: None,
            within: None,
            at: None,
        };
        assert_eq!(
            find(&nodes, &button("Next"), Purpose::Click),
            Found::Nothing
        );
        assert_eq!(
            find_of_other_kind(&nodes, &button("Next")),
            Found::One {
                index: 2,
                control: false
            }
        );
        // An option with the words of the button is not the button: Sell over a button that
        // still says Buy, or beside the text that the page made the button from.
        let ticket = tree(&[
            (0, "AXWindow", "Ticket", ""),
            (1, "AXRadioButton", "Buy", ""),
            (1, "AXRadioButton", "Sell", ""),
            (1, "AXStaticText", "Buy", ""),
        ]);
        assert_eq!(find_of_other_kind(&ticket, &button("Sell")), Found::Nothing);
        assert_eq!(
            find_of_other_kind(&ticket, &button("Buy")),
            Found::One {
                index: 3,
                control: false
            }
        );
        // A button whose name only begins with the words is not the one that the line names.
        let send = tree(&[
            (0, "AXWindow", "Chat", ""),
            (1, "AXButton", "Send a file", ""),
            (1, "AXTextArea", "Message", ""),
            (1, "AXStaticText", "Send", ""),
        ]);
        let found = find(&send, &button("Send"), Purpose::Click);
        assert_eq!(
            found,
            Found::One {
                index: 1,
                control: true
            }
        );
        assert_eq!(
            whole_of_other_kind(&send, &button("Send"), &found),
            Some(Found::One {
                index: 3,
                control: false
            })
        );
        assert!(has_whole_name(&send[3], "send") && !has_whole_name(&send[1], "Send"));
        let found = find(&send, &button("Send a file"), Purpose::Click);
        assert_eq!(
            whole_of_other_kind(&send, &button("Send a file"), &found),
            None
        );
        // Only the whole name counts, and only for a kind that a page fakes.
        assert_eq!(
            find_of_other_kind(&nodes, &button("Next steps")),
            Found::Nothing
        );
        assert_eq!(
            find_of_other_kind(
                &nodes,
                &Selector {
                    role: Some("checkbox".into()),
                    ..button("Next")
                }
            ),
            Found::Nothing
        );
    }

    #[test]
    fn a_click_in_a_table_of_a_page_presses_the_named_element_and_in_a_native_table_the_row() {
        let table = |outer: &'static str| {
            tree(&[
                (0, "AXWindow", "Sheet", ""),
                (1, outer, "", ""),
                (2, "AXTable", "", ""),
                (3, "AXRow", "", ""),
                (4, "AXCell", "", ""),
                (5, "AXStaticText", "R-7", ""),
                (4, "AXCell", "", ""),
                (5, "AXStaticText", "Delete", ""),
            ])
        };
        let mut page = table("AXWebArea");
        // A browser names a row by the names of its cells.
        page[3].title = "R-7 Delete".into();
        let text = |name: &str| Selector {
            role: Some("text".into()),
            name: name.into(),
            index: None,
            within: None,
            at: None,
        };
        assert_eq!(
            find(&page, &text("Delete"), Purpose::Click),
            Found::One {
                index: 7,
                control: false
            }
        );
        assert_eq!(
            find(
                &page,
                &Selector {
                    role: Some("button".into()),
                    within: Some("R-7".into()),
                    ..text("Delete")
                },
                Purpose::Click
            ),
            Found::Nothing
        );
        assert_eq!(
            find_of_other_kind(
                &page,
                &Selector {
                    role: Some("button".into()),
                    within: Some("R-7".into()),
                    ..text("Delete")
                }
            ),
            Found::One {
                index: 7,
                control: false
            }
        );
        // A cell is pressed on the one thing in it.
        assert_eq!(
            find(
                &page,
                &Selector {
                    role: Some("cell".into()),
                    ..text("Delete")
                },
                Purpose::Click
            ),
            Found::One {
                index: 7,
                control: true
            }
        );
        // The title of a dialog is not the button that has a word of it.
        let dialog = tree(&[
            (0, "AXWindow", "Sheet", ""),
            (1, "AXWebArea", "", ""),
            (2, "AXGroup", "Delete row", ""),
            (3, "AXHeading", "Delete row", ""),
            (4, "AXStaticText", "Delete row", ""),
            (3, "AXStaticText", "Delete R-7? This cannot be undone.", ""),
            (3, "AXButton", "Cancel", ""),
            (3, "AXStaticText", "Delete", ""),
        ]);
        let in_dialog = |role: &str| Selector {
            role: Some(role.into()),
            within: Some("Delete row".into()),
            ..text("Delete")
        };
        assert_eq!(
            find(&dialog, &in_dialog("text"), Purpose::Click),
            Found::One {
                index: 7,
                control: false
            }
        );
        assert_eq!(
            find_of_other_kind(&dialog, &in_dialog("button")),
            Found::One {
                index: 7,
                control: false
            }
        );
        let native = table("AXScrollArea");
        assert_eq!(
            find(&native, &text("Delete"), Purpose::Click),
            Found::One {
                index: 3,
                control: true
            }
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
