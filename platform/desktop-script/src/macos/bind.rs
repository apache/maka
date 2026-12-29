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

//! Names the element that shows a text, so that a recipe can read the text again when it has
//! changed. A name is good only if it stays while the text changes and means the same element
//! then, so the text itself, a place in a list and a number among equals are no names.

use crate::desktop::stands_for;
use crate::script::Selector;

use super::outline::short_id;
use super::select::{Found, Purpose, find, read_targets, role_word};
use super::tree::{Node, inner_text};

/// A control whose words say what a press does. They are its name, not something it shows.
fn is_pressed(node: &Node) -> bool {
    matches!(
        node.role.as_str(),
        "AXButton"
            | "AXLink"
            | "AXMenuItem"
            | "AXMenuBarItem"
            | "AXMenuButton"
            | "AXMenu"
            | "AXRadioButton"
            | "AXCheckBox"
            | "AXToggle"
            | "AXDisclosureTriangle"
            | "AXImage"
    )
}

/// What an element shows as so at the moment: the value of a control that holds one, the words of
/// a text, and for anything else the texts inside it.
fn shown(nodes: &[Node], index: usize) -> Option<String> {
    let node = &nodes[index];
    let text = match node.role.as_str() {
        "AXTextField"
        | "AXTextArea"
        | "AXComboBox"
        | "AXPopUpButton"
        | "AXSlider"
        | "AXIncrementor"
        | "AXLevelIndicator"
        | "AXProgressIndicator" => node.value_text()?,
        "AXStaticText" | "AXHeading" => node
            .value_text()
            .filter(|text| !text.trim().is_empty())
            .unwrap_or_else(|| node.name().to_owned()),
        _ => inner_text(nodes, index, " "),
    };
    Some(text.trim().to_owned()).filter(|text| !text.is_empty())
}

/// Whether the element is a row of a list or a table, or inside one. What stands beside a text
/// there is another row's tomorrow.
fn in_list(nodes: &[Node], index: usize) -> bool {
    let mut at = Some(index);
    while let Some(node) = at {
        if matches!(
            nodes[node].role.as_str(),
            "AXRow" | "AXCell" | "AXTable" | "AXOutline" | "AXList" | "AXGrid"
        ) {
            return true;
        }
        at = nodes[node].parent;
    }
    false
}

/// Whether a read by this selector finds `index`, and no second element answers to the name as
/// well: a read takes the first of several without a word.
fn finds(nodes: &[Node], selector: &Selector, index: usize) -> bool {
    matches!(find(nodes, selector, Purpose::Read), Found::One { index: found, .. } if found == index)
        && read_targets(nodes, selector) == [index]
}

/// A name for one element that shows `text`. `members` are the element and what lies around
/// nothing but it, outermost first: each shows the same text.
fn name(nodes: &[Node], members: &[usize], text: &str) -> Result<Selector, String> {
    if members.iter().any(|&member| in_list(nodes, member)) {
        return Err("it stands in a list or a table, where another row can take its place".into());
    }
    let usable =
        |name: &str| !name.trim().is_empty() && !name.to_lowercase().contains(&text.to_lowercase());
    for &member in members
        .iter()
        .filter(|&&member| !is_pressed(&nodes[member]))
    {
        let node = &nodes[member];
        let selector = Selector {
            role: Some(role_word(node)),
            name: node.name().trim().to_owned(),
            index: None,
            within: None,
            at: None,
        };
        if usable(&selector.name) && finds(nodes, &selector, member) {
            return Ok(selector);
        }
    }
    // A caption stands right before what it labels, on the same line.
    for &member in members {
        for caption in (member.saturating_sub(12).max(1)..member).rev() {
            let node = &nodes[caption];
            if !matches!(node.role.as_str(), "AXStaticText" | "AXHeading")
                || in_list(nodes, caption)
            {
                continue;
            }
            let Some(words) = shown(nodes, caption).filter(|words| usable(words)) else {
                continue;
            };
            let selector = Selector {
                role: Some("text".into()),
                name: words,
                index: None,
                within: None,
                at: None,
            };
            if finds(nodes, &selector, member) {
                return Ok(selector);
            }
        }
    }
    // The identifier that the app gave the element, when it is one that the outline shows whole.
    for &member in members {
        let node = &nodes[member];
        let Some(id) = short_id(&node.id).filter(|id| *id == node.id && usable(id)) else {
            continue;
        };
        let selector = Selector {
            role: Some(role_word(node)),
            name: id.to_owned(),
            index: None,
            within: None,
            at: None,
        };
        if finds(nodes, &selector, member) {
            return Ok(selector);
        }
    }
    // The one text area of a window is what the window is for.
    let areas = || nodes.iter().filter(|node| node.is("AXTextArea"));
    if let Some(&member) = members
        .iter()
        .find(|&&member| nodes[member].is("AXTextArea") && areas().count() == 1)
    {
        let selector = Selector {
            role: Some("textarea".into()),
            name: String::new(),
            index: None,
            within: None,
            at: None,
        };
        if finds(nodes, &selector, member) {
            return Ok(selector);
        }
    }
    Err("nothing but its own text names the element that shows it".into())
}

/// The selector by which a read finds the one element that shows `text`: exactly it, or, when no
/// element does and the text is a number, the number with words around it. Of several such
/// elements, the one whose name the goal has.
pub fn name_of(nodes: &[Node], text: &str, goal: &str) -> Result<Selector, String> {
    among(nodes, text.trim(), goal, true)
}

fn among(nodes: &[Node], text: &str, goal: &str, exact: bool) -> Result<Selector, String> {
    let mut showing = Vec::new();
    let mut at = 1;
    while at < nodes.len() {
        if is_pressed(&nodes[at]) {
            // The one of several choices that is on shows what is chosen.
            if nodes[at].selected && exact && nodes[at].name().trim() == text {
                showing.push(at);
            }
            at = nodes[at].end.max(at + 1);
            continue;
        }
        if shown(nodes, at).is_some_and(|shown| {
            if exact {
                shown == text
            } else {
                stands_for(&shown, text)
            }
        }) {
            showing.push(at);
        }
        at += 1;
    }
    if showing.is_empty() && exact {
        return among(nodes, text, goal, false);
    }
    let inside = |inner: usize, outer: usize| outer < inner && inner < nodes[outer].end;
    let outermost: Vec<usize> = showing
        .iter()
        .copied()
        .filter(|&index| !showing.iter().any(|&outer| inside(index, outer)))
        .collect();
    let members = |outer: usize| -> Vec<usize> {
        showing
            .iter()
            .copied()
            .filter(|&index| index == outer || inside(index, outer))
            .collect()
    };
    match outermost[..] {
        [] => Err("no element shows it as its value or its text".into()),
        [only] => name(nodes, &members(only), text),
        _ => {
            let goal = goal.to_lowercase();
            let named: Vec<Selector> = outermost
                .iter()
                .filter_map(|&outer| name(nodes, &members(outer), text).ok())
                .filter(|selector| {
                    !selector.name.is_empty() && goal.contains(&selector.name.to_lowercase())
                })
                .collect();
            match &named[..] {
                [only] => Ok(only.clone()),
                _ => Err(format!(
                    "{} elements show it, and the goal names none of them alone",
                    outermost.len()
                )),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::macos::tree::Value;
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};

    /// Builds nodes from (depth, role, name, value); each node stands on a line of its own unless
    /// its value starts with `=`, which puts it on the line of the node before it.
    fn tree(rows: &[(usize, &str, &str, &str)]) -> Vec<Node> {
        let mut nodes: Vec<Node> = Vec::new();
        let mut path: Vec<usize> = Vec::new();
        let mut line = 0.0;
        for (index, (depth, role, name, value)) in rows.iter().enumerate() {
            path.truncate(*depth);
            let beside = value.starts_with('=');
            let value = value.trim_start_matches('=');
            if !beside {
                line += 30.0;
            }
            let x = if beside { 200.0 } else { 0.0 };
            nodes.push(Node {
                role: (*role).into(),
                title: (*name).into(),
                value: (!value.is_empty()).then(|| Value::Text(value.into())),
                enabled: true,
                on_screen: true,
                frame: CGRect::new(CGPoint::new(x, line), CGSize::new(100.0, 20.0)),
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

    fn named(nodes: &[Node], text: &str, goal: &str) -> Result<String, String> {
        name_of(nodes, text, goal)
            .map(|selector| format!("{} {:?}", selector.role.unwrap_or_default(), selector.name))
    }

    #[test]
    fn an_element_goes_by_its_own_name_or_by_the_caption_beside_it() {
        let nodes = tree(&[
            (0, "AXWindow", "关于本机", ""),
            (1, "AXScrollArea", "编辑字段", ""),
            (2, "AXStaticText", "", "90"),
            (1, "AXButton", "9", ""),
            (1, "AXStaticText", "", "芯片"),
            (1, "AXStaticText", "", "=Apple M4"),
            (1, "AXPopUpButton", "所在城市", "上海"),
            (1, "AXStaticText", "", "MacBook Pro"),
            (1, "AXStaticText", "", "14 英寸"),
            (1, "AXTextArea", "", "river lamp 500"),
        ]);
        assert_eq!(named(&nodes, "90", "").unwrap(), "area \"编辑字段\"");
        assert_eq!(named(&nodes, "Apple M4", "").unwrap(), "text \"芯片\"");
        assert_eq!(named(&nodes, "上海", "").unwrap(), "popup \"所在城市\"");
        assert_eq!(
            named(&nodes, "river lamp 500", "").unwrap(),
            "textarea \"\""
        );
        // A text without a name or a caption goes by the identifier that the app gave it, unless
        // the identifier is made of numbers or belongs to two.
        let mut nodes = nodes;
        assert!(named(&nodes, "14 英寸", "").is_err());
        nodes[8].id = "size".into();
        assert_eq!(named(&nodes, "14 英寸", "").unwrap(), "text \"size\"");
        nodes[8].id = "el-4821".into();
        assert!(named(&nodes, "14 英寸", "").is_err());
        nodes[8].id = "size".into();
        nodes[7].id = "size".into();
        assert!(named(&nodes, "14 英寸", "").is_err());
        // The words of a button are its name, and a text below another text has no caption.
        assert!(
            named(&nodes, "9", "")
                .unwrap_err()
                .starts_with("no element shows")
        );
        assert!(
            named(&nodes, "14 英寸", "")
                .unwrap_err()
                .starts_with("nothing but its own text")
        );
        assert!(named(&nodes, "芯片", "").is_err());
    }

    #[test]
    fn a_number_goes_by_the_element_that_shows_it_with_words_around_it() {
        let nodes = tree(&[
            (0, "AXWindow", "关于本机", ""),
            (1, "AXStaticText", "", "macOS Tahoe"),
            (1, "AXStaticText", "", "=版本26.6.2"),
            (1, "AXStaticText", "", "内存"),
            (1, "AXStaticText", "", "=24 GB"),
            (1, "AXStaticText", "", "24"),
        ]);
        assert_eq!(named(&nodes, "26.6.2", "").unwrap(), "text \"macOS Tahoe\"");
        // An element that shows the number alone comes before one that shows it among words.
        assert!(
            named(&nodes, "24", "")
                .unwrap_err()
                .starts_with("nothing but its own text")
        );
        assert!(
            named(&nodes, "26.6", "")
                .unwrap_err()
                .starts_with("no element shows")
        );
    }

    #[test]
    fn the_choice_that_is_on_goes_by_the_caption_of_the_choices() {
        let mut nodes = tree(&[
            (0, "AXWindow", "外观", ""),
            (1, "AXOutline", "边栏", ""),
            (2, "AXRow", "", ""),
            (3, "AXStaticText", "", "外观"),
            (1, "AXGroup", "", ""),
            (2, "AXStaticText", "", "外观"),
            (2, "AXButton", "自动", "="),
            (2, "AXButton", "浅色", "="),
            (1, "AXPopUpButton", "文件夹颜色", "自动"),
        ]);
        nodes[6].selected = true;
        assert_eq!(
            named(&nodes, "自动", "外观现在选的是哪个").unwrap(),
            "text \"外观\""
        );
        assert!(
            named(&nodes, "自动", "which one is it?")
                .unwrap_err()
                .starts_with("2 elements show it")
        );
        // A choice that is not on shows nothing, whatever its name.
        assert!(
            named(&nodes, "浅色", "")
                .unwrap_err()
                .starts_with("no element shows")
        );
    }

    #[test]
    fn a_name_that_two_elements_answer_to_is_no_name() {
        let nodes = tree(&[
            (0, "AXWindow", "外观", ""),
            (1, "AXStaticText", "", "合计"),
            (1, "AXStaticText", "", "=¥288"),
            (1, "AXStaticText", "", "合计"),
            (1, "AXStaticText", "", "=¥30"),
            (1, "AXTextArea", "", "one"),
            (1, "AXTextArea", "", "two"),
        ]);
        assert!(named(&nodes, "¥288", "").is_err());
        assert!(named(&nodes, "one", "").is_err());
    }

    #[test]
    fn of_several_elements_with_the_text_the_goal_names_one_or_there_is_none() {
        let nodes = tree(&[
            (0, "AXWindow", "购物车", ""),
            (1, "AXTable", "", ""),
            (2, "AXRow", "", ""),
            (3, "AXCell", "", ""),
            (4, "AXStaticText", "", "颜色：黑色"),
            (3, "AXCell", "", ""),
            (4, "AXStaticText", "", "=¥199"),
            (1, "AXStaticText", "", "小计"),
            (1, "AXStaticText", "", "=¥199"),
            (1, "AXStaticText", "", "合计"),
            (1, "AXStaticText", "", "=¥199"),
        ]);
        assert_eq!(
            named(&nodes, "¥199", "购物车合计多少钱？").unwrap(),
            "text \"合计\""
        );
        assert!(
            named(&nodes, "¥199", "蓝牙耳机多少钱？")
                .unwrap_err()
                .starts_with("3 elements show it")
        );
        assert!(named(&nodes, "¥199", "小计和合计各是多少？").is_err());
        // Alone, the price in the row still has no name: the cell before it is another row's tomorrow.
        assert!(
            named(&nodes[..7], "¥199", "")
                .unwrap_err()
                .starts_with("it stands in a list")
        );
    }
}
