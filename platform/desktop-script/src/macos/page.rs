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

//! The main part of a web page, and what stands beside it.
//!
//! A page of a shop or a news site wraps what it is about in navigation, offers, lists of topics
//! and a footer: often ten times as many elements as the part that a goal is about, and among
//! them look-alikes of its buttons. A page that marks its main part (`<main>`, or the role) says
//! itself which part that is.

use super::tree::Node;

/// What a page marks as its own: the main part and the header of the site.
fn is_own(node: &Node) -> bool {
    matches!(
        node.subrole.as_str(),
        "AXLandmarkMain" | "AXLandmarkBanner" | "AXLandmarkSearch"
    )
}

/// What a page shows over its parts, or reports: a dialog, an alert, a status.
fn is_notice(node: &Node) -> bool {
    matches!(node.role.as_str(), "AXSheet" | "AXPopover" | "AXMenu")
        || matches!(
            node.subrole.as_str(),
            "AXApplicationDialog"
                | "AXApplicationAlertDialog"
                | "AXApplicationAlert"
                | "AXApplicationStatus"
                | "AXDialog"
        )
}

/// For each element, whether it stands beside the main part of its page: in a page that marks a
/// main part, and outside that part, the header and every dialog or notice. All false for a
/// window without such a page.
pub fn beside_main(nodes: &[Node]) -> Vec<bool> {
    let mut beside = vec![false; nodes.len()];
    for (page, node) in nodes
        .iter()
        .enumerate()
        .filter(|(_, node)| node.is("AXWebArea"))
    {
        let inside = page + 1..node.end.min(nodes.len());
        if !nodes[inside.clone()]
            .iter()
            .any(|node| node.subrole == "AXLandmarkMain")
        {
            continue;
        }
        let mut at = page + 1;
        while at < inside.end {
            if is_own(&nodes[at]) || is_notice(&nodes[at]) {
                at = nodes[at].end.max(at + 1);
                continue;
            }
            // What holds a part of the page's own is a box around it and no content.
            let holds_own = nodes[at + 1..nodes[at].end.min(nodes.len()).max(at + 1)]
                .iter()
                .any(|inner| is_own(inner) || is_notice(inner));
            beside[at] = !holds_own;
            at += 1;
        }
    }
    beside
}

/// Whether the element is in the main part of a page.
pub fn in_main(nodes: &[Node], index: usize) -> bool {
    std::iter::successors(Some(index), |&at| nodes[at].parent)
        .any(|at| nodes[at].subrole == "AXLandmarkMain")
}

/// Whether the element is in a dialog that the page shows over its parts.
fn in_dialog(nodes: &[Node], index: usize) -> bool {
    let over = |node: &Node| {
        node.is("AXSheet")
            || matches!(
                node.subrole.as_str(),
                "AXApplicationDialog" | "AXApplicationAlertDialog" | "AXDialog"
            )
    };
    std::iter::successors(Some(index), |&at| nodes[at].parent).any(|at| over(&nodes[at]))
}

/// Those of several elements with one name that a line can mean when it does not say which:
/// the ones in a dialog over the page, which keeps the rest from use while it is open; else the
/// ones in the main part of the page; else all. The others are the look-alikes around them.
fn meant<'a>(nodes: &[Node], candidates: &'a [usize]) -> std::borrow::Cow<'a, [usize]> {
    for part in [in_dialog as fn(&[Node], usize) -> bool, in_main] {
        let inside: Vec<usize> = candidates
            .iter()
            .copied()
            .filter(|&index| part(nodes, index))
            .collect();
        if !inside.is_empty() {
            return inside.into();
        }
    }
    candidates.into()
}

/// The one of several elements with one name that a line means when it does not say which: the
/// only one in the dialog over the page, or the only one in its main part.
pub fn only_in_main(nodes: &[Node], candidates: &[usize]) -> Option<usize> {
    match meant(nodes, candidates)[..] {
        [index] if candidates.len() > 1 && (in_dialog(nodes, index) || in_main(nodes, index)) => {
            Some(index)
        }
        _ => None,
    }
}

/// The element that a read means when the first of several with one name stands beside the main
/// part of a page: the first of them in the main part, if one is there. `targets` are all that
/// the read may mean, in the order of the page.
pub fn read_in_main(nodes: &[Node], first: usize, targets: &[usize]) -> Option<usize> {
    let beside = beside_main(nodes);
    beside[first]
        .then(|| {
            targets
                .iter()
                .copied()
                .find(|&index| !beside[index] && in_main(nodes, index))
        })
        .flatten()
}

/// Whether the element is the one item inside a closed popup: a browser gives the closed
/// popup of a page one child, the option that it shows.
pub fn shown_option(nodes: &[Node], index: usize) -> bool {
    nodes[index].is("AXMenuItem")
        && nodes[index].parent.is_some_and(|popup| {
            nodes[popup].is("AXPopUpButton") && nodes[popup].end == popup + 2 && popup + 1 == index
        })
}

/// The boxes of a page that may be buttons which the page made from a plain element: a box
/// without a name that holds one short text and nothing else. Whether such a box takes a press
/// is for the browser to say; `make_button` then gives it the kind and the name of a button, and
/// the outline, a click and the rules for a press treat it as one.
pub fn button_like(nodes: &[Node]) -> Vec<usize> {
    /// The words on a button are few.
    const LONGEST: usize = 40;
    let mut found = Vec::new();
    for (page, area) in nodes
        .iter()
        .enumerate()
        .filter(|(_, node)| node.is("AXWebArea"))
    {
        for index in page + 1..area.end.min(nodes.len()) {
            let node = &nodes[index];
            let one_text = node.end == index + 2
                && nodes.get(index + 1).is_some_and(|inner| {
                    inner.is("AXStaticText")
                        && inner.value_text().is_some_and(|text| {
                            !text.trim().is_empty() && text.trim().chars().count() <= LONGEST
                        })
                });
            if node.is("AXGroup")
                && node.name().is_empty()
                && !node.subrole.starts_with("AXLandmark")
                && !is_notice(node)
                && one_text
            {
                found.push(index);
            }
        }
    }
    found
}

pub fn make_button(nodes: &mut [Node], index: usize) {
    nodes[index].title = nodes[index + 1]
        .value_text()
        .unwrap_or_default()
        .trim()
        .to_owned();
    nodes[index].role = "AXButton".into();
}

/// Whether a press on this element of a page may be answered by a dialog of the page: it is a
/// button, or a plain element that the page made one from. A control that only chooses a value,
/// a link and a row are not.
pub fn may_ask(node: &Node) -> bool {
    !matches!(
        node.role.as_str(),
        "AXCheckBox"
            | "AXRadioButton"
            | "AXPopUpButton"
            | "AXTextField"
            | "AXTextArea"
            | "AXComboBox"
            | "AXSlider"
            | "AXIncrementor"
            | "AXLink"
            | "AXRow"
            | "AXCell"
            | "AXMenuItem"
            | "AXDisclosureTriangle"
    ) && node.subrole != "AXSwitch"
}

/// Why a press on a control beside the main part of a page is refused when the line asks for it
/// the first time: the goal does not name the control. A site puts offers, links and look-alikes
/// of its own buttons around its content, and what a goal asks for is done in the main part.
/// `described` is the control as the outline shows it.
pub fn beside_refused(goal: &str, name: &str, described: &str) -> Option<String> {
    let (goal, name) = (goal.to_lowercase(), name.trim().to_lowercase());
    if !name.is_empty() && goal.contains(&name) {
        return None;
    }
    Some(format!(
        "{described} stands beside the main part of the page, among the links and offers that a site puts around its content, and the goal does not name it. What the goal asks for is done in the main part of the page: if that is done, write the say line. Write this line again only if the goal means this very control"
    ))
}

/// Whether a control beside the main part has a twin in it: a control of the same kind that says
/// the same. The one beside is then the look-alike that a site puts around its content, and a
/// goal that does not name it means the twin, however often a line asks for the one beside.
pub fn twin_in_main(nodes: &[Node], index: usize) -> bool {
    let says = |node: &Node| {
        Some(node.name().trim().to_lowercase())
            .filter(|name| !name.is_empty())
            .or_else(|| node.value_text().map(|value| value.trim().to_lowercase()))
    };
    let Some(said) = says(&nodes[index]).filter(|said| !said.is_empty()) else {
        return false;
    };
    let beside = beside_main(nodes);
    beside[index]
        && (1..nodes.len()).any(|at| {
            at != index
                && !beside[at]
                && nodes[at].role == nodes[index].role
                && says(&nodes[at]).as_deref() == Some(said.as_str())
        })
}

/// Whether a read that found `index` by `name` may have come before the page drew what it
/// means: the element stands beside the main part of the page, or it says the name only in what
/// a field inside it holds, which a line of the script may have typed there. A page draws the
/// answer to a search a moment after the search, and until then only these say its words.
pub fn read_too_early(nodes: &[Node], index: usize, name: &str) -> bool {
    let name = name.to_lowercase();
    if name.is_empty() {
        return false;
    }
    let says = |node: &Node| {
        node.name().to_lowercase().contains(&name)
            || node
                .value_text()
                .is_some_and(|value| value.to_lowercase().contains(&name))
    };
    let field = |node: &Node| {
        matches!(
            node.role.as_str(),
            "AXTextField" | "AXTextArea" | "AXComboBox" | "AXSearchField"
        )
    };
    let inside = &nodes[index + 1..nodes[index].end.clamp(index + 1, nodes.len())];
    let only_typed = !nodes[index].name().to_lowercase().contains(&name)
        && inside.iter().any(|node| field(node) && says(node))
        && !inside.iter().any(|node| !field(node) && says(node));
    beside_main(nodes)[index] || only_typed
}

/// The one of several elements with one name that a click means when the line does not say
/// which: the only one that the page lets a person press. A page makes a button from a box with
/// a text in it, and a heading or a caption with the same words takes no press. `takes_press`
/// asks an element, which costs a call to the browser: it is asked for a handful only, and where
/// the page marks a main part, for the elements in it.
pub fn only_pressed(
    nodes: &[Node],
    candidates: &[usize],
    takes_press: &dyn Fn(usize) -> bool,
) -> Option<usize> {
    /// As many look-alikes are told apart this way.
    const MOST: usize = 8;
    let among = meant(nodes, candidates);
    let plain = |index: usize| {
        nodes[index].is("AXStaticText")
            || nodes[index].is("AXHeading")
            || nodes[index].is("AXGroup")
            || nodes[index].is("AXButton")
    };
    if among.len() > MOST || !among.iter().all(|&index| plain(index)) {
        return None;
    }
    // The text of a button stands in the box that takes the press.
    let takes = |index: usize| nodes[index].is("AXButton") || takes_press(index);
    let pressed = |index: usize| {
        takes(index)
            || nodes[index].parent.is_some_and(|parent| {
                nodes[parent].is("AXButton") || nodes[parent].is("AXGroup") && takes_press(parent)
            })
    };
    let mut able = among.iter().copied().filter(|&index| pressed(index));
    able.next().filter(|_| able.next().is_none())
}

/// The place among the buttons of the window of a button of a page that tells nothing of
/// itself: it shows a picture and has no name, as a star in a row or a cross on a banner. A
/// person sees it, and it may be the only control for what a goal asks. `click button #n`
/// presses it. One beside the main part of a page that marks such a part is not shown anyway.
pub fn picture_button(nodes: &[Node], index: usize) -> Option<usize> {
    let node = &nodes[index];
    let bare = node.is("AXButton")
        && node.subrole.is_empty()
        && node.name().is_empty()
        && node
            .value_text()
            .is_none_or(|value| value.trim().is_empty());
    let on_page = std::iter::successors(node.parent, |&at| nodes[at].parent)
        .any(|at| nodes[at].is("AXWebArea"));
    // A button that holds a text or a named picture goes by that.
    let says_nothing = nodes[index + 1..node.end.min(nodes.len()).max(index + 1)]
        .iter()
        .all(|inner| {
            inner.name().is_empty()
                && inner
                    .value_text()
                    .is_none_or(|value| value.trim().is_empty())
        });
    if !(bare && on_page && says_nothing && node.on_screen && node.enabled) {
        return None;
    }
    let selector = crate::script::Selector {
        role: Some("button".into()),
        name: String::new(),
        index: None,
        within: None,
        at: None,
    };
    super::select::read_targets(nodes, &selector)
        .iter()
        .position(|&at| at == index)
        .map(|at| at + 1)
}

/// The address that the browser shows for its page: what the field of the window outside the
/// page holds.
pub fn address(nodes: &[Node]) -> Option<String> {
    let mut at = 0;
    while at < nodes.len() {
        if nodes[at].is("AXWebArea") {
            at = nodes[at].end.max(at + 1);
            continue;
        }
        if nodes[at].is("AXTextField") {
            return nodes[at].value_text();
        }
        at += 1;
    }
    None
}

/// Whether a page is on its way to another view: the browser shows another address than
/// `before` the press, and the main part of the page still shows what it showed then. A page
/// that draws its views itself changes the address at once and asks its server for the view;
/// what it shows until the answer is there is the view that the press left.
pub fn turning(before: &[Node], now: &[Node]) -> bool {
    let main = |nodes: &[Node]| -> Option<Vec<(String, String, String, Option<String>)>> {
        let start = nodes
            .iter()
            .position(|node| node.subrole == "AXLandmarkMain")?;
        let shown = |node: &Node| {
            (
                node.role.clone(),
                node.title.clone(),
                node.description.clone(),
                node.value_text(),
            )
        };
        Some(
            nodes[start..nodes[start].end.min(nodes.len())]
                .iter()
                .map(shown)
                .collect(),
        )
    };
    match (address(before), address(now), main(before), main(now)) {
        (Some(was), Some(is), Some(showed), Some(shows)) => was != is && showed == shows,
        _ => false,
    }
}

/// The two things to press beside an element of a page that shows a whole number and takes no
/// text: the one that makes the number less and the one that makes it more, as a page builds a
/// counter of guests or of copies from two buttons and a text. They are the element before it
/// and the element after it under the same parent, each a button or a short text; their words
/// or signs say which is which, else the one before makes it less.
pub fn stepper_buttons(nodes: &[Node], index: usize) -> Option<(usize, usize)> {
    stepper(nodes, index).map(|(less, more, _)| (less, more))
}

/// As `stepper_buttons`, and only when the words or signs of both say what they do: then the
/// outline shows the counter alone, as a thing that takes a number.
pub fn counter_buttons(nodes: &[Node], index: usize) -> Option<(usize, usize)> {
    stepper(nodes, index)
        .filter(|&(.., said)| said)
        .map(|(less, more, _)| (less, more))
}

fn stepper(nodes: &[Node], index: usize) -> Option<(usize, usize, bool)> {
    const LESS: &[&str] = &[
        "-", "−", "－", "–", "less", "fewer", "decrease", "minus", "reduce", "减",
    ];
    const MORE: &[&str] = &["+", "＋", "more", "increase", "plus", "add", "增", "加"];
    let node = &nodes[index];
    super::tree::read_value(nodes, index)
        .trim()
        .parse::<i64>()
        .ok()?;
    let before = (1..index)
        .rev()
        .find(|&at| nodes[at].end == index && nodes[at].parent == node.parent)?;
    let after = Some(node.end).filter(|&at| at < nodes.len() && nodes[at].parent == node.parent)?;
    let says = |at: usize| {
        let name = nodes[at].name();
        if name.is_empty() {
            super::tree::inner_text(nodes, at, " ")
        } else {
            name.to_owned()
        }
        .trim()
        .to_lowercase()
    };
    let presses = |at: usize| {
        let short = says(at).chars().count() <= 2 && !says(at).is_empty();
        nodes[at].is("AXButton")
            || matches!(nodes[at].role.as_str(), "AXGroup" | "AXStaticText") && short
    };
    if !presses(before) || !presses(after) {
        return None;
    }
    let is = |at: usize, words: &[&str]| words.iter().any(|word| says(at).contains(word));
    let swapped = is(before, MORE) && !is(before, LESS) && is(after, LESS) && !is(after, MORE);
    let (less, more) = if swapped {
        (after, before)
    } else {
        (before, after)
    };
    Some((less, more, is(less, LESS) && is(more, MORE)))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::macos::tree::Value;

    /// A page as a shop serves it: links, an offer with a look-alike button, the main part, more offers.
    pub fn shop() -> Vec<Node> {
        let rows: &[(usize, &str, &str, &str)] = &[
            (0, "AXWindow", "", "Corner Market - Browser"),
            (1, "AXWebArea", "", "Corner Market"),
            (2, "AXLink", "", "Deals"),
            (2, "AXLink", "", "Gift cards"),
            (2, "AXStaticText", "", "Sponsored"),
            (2, "AXStaticText", "", "Next"),
            (2, "AXGroup", "AXLandmarkComplementary", ""),
            (3, "AXLink", "", "Garden"),
            (3, "AXLink", "", "Toys"),
            (2, "AXGroup", "", ""),
            (3, "AXGroup", "AXLandmarkBanner", ""),
            (4, "AXLink", "", "Basket"),
            (3, "AXGroup", "AXLandmarkMain", ""),
            (4, "AXHeading", "", "Delivery"),
            (4, "AXTextField", "", "Street"),
            (4, "AXStaticText", "", "Next"),
            (2, "AXGroup", "AXLandmarkComplementary", ""),
            (3, "AXStaticText", "", "Next"),
            (3, "AXLink", "", "Street food guide"),
            (2, "AXGroup", "AXApplicationDialog", "Leave the page?"),
            (3, "AXButton", "", "Stay"),
        ];
        let mut nodes: Vec<Node> = Vec::new();
        let mut path: Vec<usize> = Vec::new();
        for (index, (depth, role, subrole, name)) in rows.iter().enumerate() {
            path.truncate(*depth);
            let text = *role == "AXStaticText";
            nodes.push(Node {
                role: (*role).into(),
                subrole: (*subrole).into(),
                title: if text { String::new() } else { (*name).into() },
                value: text.then(|| Value::Text((*name).into())),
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
    fn a_control_beside_the_main_part_with_a_twin_in_it_is_the_look_alike() {
        let nodes = shop();
        let all = |name: &str| -> Vec<usize> {
            (0..nodes.len())
                .filter(|&at| {
                    nodes[at].name() == name || nodes[at].value_text().as_deref() == Some(name)
                })
                .collect()
        };
        // "Next" stands in an offer, in the main part and in a second offer.
        let next = all("Next");
        assert_eq!(
            next.iter()
                .map(|&at| twin_in_main(&nodes, at))
                .collect::<Vec<_>>(),
            [true, false, true]
        );
        // A link beside the main part that nothing in it repeats is no look-alike.
        assert!(
            !twin_in_main(&nodes, all("Deals")[0])
                && !twin_in_main(&nodes, all("Street food guide")[0])
        );
    }

    #[test]
    fn the_main_part_the_header_and_a_dialog_are_the_pages_own_and_the_rest_stands_beside() {
        let nodes = shop();
        let beside = beside_main(&nodes);
        let named = |name: &str| {
            nodes
                .iter()
                .position(|node| node.name() == name || node.value_text().as_deref() == Some(name))
                .unwrap()
        };
        for name in [
            "Deals",
            "Gift cards",
            "Sponsored",
            "Garden",
            "Toys",
            "Street food guide",
        ] {
            assert!(beside[named(name)], "{name}");
        }
        for name in [
            "Corner Market",
            "Basket",
            "Delivery",
            "Street",
            "Leave the page?",
            "Stay",
        ] {
            assert!(!beside[named(name)], "{name}");
        }
        // The box around the header and the main part is no content beside them.
        assert!(!beside[9]);
        // A page that marks no main part has nothing beside one.
        let plain: Vec<Node> = nodes
            .iter()
            .cloned()
            .map(|node| Node {
                subrole: String::new(),
                ..node
            })
            .collect();
        assert!(beside_main(&plain).iter().all(|beside| !beside));
    }

    #[test]
    fn a_button_of_a_page_without_a_name_goes_by_its_place_among_the_buttons() {
        let mut nodes = shop();
        // A star in the main part, after the named button of the dialog... which stands later in the tree.
        let star = Node {
            role: "AXButton".into(),
            enabled: true,
            on_screen: true,
            parent: Some(12),
            end: 17,
            ..Node::default()
        };
        nodes.insert(16, star);
        for (at, node) in nodes.iter_mut().enumerate() {
            node.end += usize::from(
                node.end > 16 || at < 16 && node.end == 16 && matches!(at, 0 | 1 | 9 | 12),
            );
            node.parent = node.parent.map(|parent| parent + usize::from(parent >= 16));
        }
        nodes[16].end = 17;
        assert_eq!(picture_button(&nodes, 16), Some(1));
        let outline = crate::macos::outline::render(
            "Browser",
            &nodes,
            &crate::macos::outline::Limits {
                tokens: usize::MAX,
                lines: usize::MAX,
            },
        );
        assert!(
            outline.contains("\n  button #1 (shows a picture, has no name)\n"),
            "{outline}"
        );
        // The named button of the dialog is the second button, and no picture.
        let stay = nodes.iter().position(|node| node.name() == "Stay").unwrap();
        assert_eq!(picture_button(&nodes, stay), None);
        nodes[16].on_screen = false;
        assert_eq!(picture_button(&nodes, 16), None);
    }

    #[test]
    fn a_box_of_a_page_that_holds_one_short_text_may_be_a_button_that_the_page_made() {
        let text = |words: &str, parent: usize| Node {
            role: "AXStaticText".into(),
            value: Some(Value::Text(words.into())),
            parent: Some(parent),
            ..Node::default()
        };
        let boxed = |role: &str, title: &str, parent: Option<usize>| Node {
            role: role.into(),
            title: title.into(),
            parent,
            ..Node::default()
        };
        let mut nodes = vec![
            boxed("AXWindow", "Shop", None),
            boxed("AXGroup", "", Some(0)),
            text("Outside a page", 1),
            boxed("AXWebArea", "Shop", Some(0)),
            boxed("AXGroup", "", Some(3)),
            text("Add to cart", 4),
            boxed("AXGroup", "", Some(3)),
            text("Free delivery", 6),
            text("from 30", 6),
            boxed("AXGroup", "Offers", Some(3)),
            text("Today only", 9),
            boxed("AXGroup", "", Some(3)),
            text(
                "A long note about the delivery of the goods that no button would carry",
                11,
            ),
        ];
        for (at, end) in [
            (0, 13),
            (1, 3),
            (2, 3),
            (3, 13),
            (4, 6),
            (5, 6),
            (6, 9),
            (7, 8),
            (8, 9),
            (9, 11),
            (10, 11),
            (11, 13),
            (12, 13),
        ] {
            nodes[at].end = end;
        }
        assert_eq!(button_like(&nodes), [4]);
        // The one item of a closed popup is what the popup shows; the items of an open one are not.
        let item = |parent: usize| Node {
            role: "AXMenuItem".into(),
            parent: Some(parent),
            ..Node::default()
        };
        let mut popups = vec![
            boxed("AXPopUpButton", "Order type", None),
            item(0),
            boxed("AXPopUpButton", "Unit", None),
            item(2),
            item(2),
        ];
        for (at, end) in [(0, 2), (1, 2), (2, 5), (3, 4), (4, 5)] {
            popups[at].end = end;
        }
        assert!(shown_option(&popups, 1) && !shown_option(&popups, 3) && !shown_option(&popups, 0));
        make_button(&mut nodes, 4);
        assert!(nodes[4].is("AXButton") && nodes[4].name() == "Add to cart");
        assert_eq!(button_like(&nodes), [] as [usize; 0]);
    }

    #[test]
    fn of_several_texts_with_one_name_the_one_in_a_box_that_takes_a_press_is_clicked() {
        let text = |words: &str, parent: usize| Node {
            role: "AXStaticText".into(),
            value: Some(Value::Text(words.into())),
            parent: Some(parent),
            ..Node::default()
        };
        let boxed = |role: &str, subrole: &str, parent: Option<usize>| Node {
            role: role.into(),
            subrole: subrole.into(),
            parent,
            ..Node::default()
        };
        let nodes = vec![
            boxed("AXWebArea", "", None),
            text("Confirm booking", 0),
            boxed("AXGroup", "AXLandmarkMain", Some(0)),
            boxed("AXHeading", "", Some(2)),
            text("Confirm booking", 3),
            boxed("AXGroup", "", Some(2)),
            text("Confirm booking", 5),
        ];
        // The box at 5 takes a press; the heading and the text beside the main part do not count.
        assert_eq!(
            only_pressed(&nodes, &[1, 4, 6], &|index| index == 5),
            Some(6)
        );
        // Two that take a press, or none, stay apart for the model to choose.
        assert_eq!(
            only_pressed(&nodes, &[1, 4, 6], &|index| index == 5 || index == 4),
            None
        );
        assert_eq!(only_pressed(&nodes, &[1, 4, 6], &|_| false), None);
        // A button takes a press by its kind; two buttons stay apart.
        let mut buttons = nodes.clone();
        buttons[6].role = "AXButton".into();
        assert_eq!(only_pressed(&buttons, &[4, 6], &|_| false), Some(6));
        buttons[4].role = "AXButton".into();
        assert_eq!(only_pressed(&buttons, &[4, 6], &|_| false), None);
    }

    #[test]
    fn a_page_with_a_new_address_and_the_old_main_part_is_on_its_way_to_another_view() {
        let view = |address: &str, heading: &str| {
            let mut nodes = vec![
                Node {
                    role: "AXWindow".into(),
                    end: 6,
                    ..Node::default()
                },
                Node {
                    role: "AXTextField".into(),
                    value: Some(Value::Text(address.into())),
                    parent: Some(0),
                    end: 2,
                    ..Node::default()
                },
                Node {
                    role: "AXWebArea".into(),
                    parent: Some(0),
                    end: 6,
                    ..Node::default()
                },
                Node {
                    role: "AXStaticText".into(),
                    value: Some(Value::Text("An offer that changes".into())),
                    parent: Some(2),
                    end: 4,
                    ..Node::default()
                },
                Node {
                    role: "AXGroup".into(),
                    subrole: "AXLandmarkMain".into(),
                    parent: Some(2),
                    end: 6,
                    ..Node::default()
                },
                Node {
                    role: "AXHeading".into(),
                    title: heading.into(),
                    parent: Some(4),
                    end: 6,
                    ..Node::default()
                },
            ];
            nodes[3].value = Some(Value::Text(format!(
                "An offer beside {heading} at {address}"
            )));
            nodes
        };
        let before = view("shop.test/#/day", "Pick a day");
        assert!(turning(&before, &view("shop.test/#/time", "Pick a day")));
        assert!(!turning(&before, &view("shop.test/#/time", "Pick a time")));
        // What changes beside the main part says nothing, and a page without one is not waited for.
        assert!(!turning(&before, &view("shop.test/#/day", "Pick a day")));
        let bare = |address: &str| {
            view(address, "Pick a day")
                .into_iter()
                .map(|node| Node {
                    subrole: String::new(),
                    ..node
                })
                .collect::<Vec<_>>()
        };
        assert!(!turning(
            &bare("shop.test/#/day"),
            &bare("shop.test/#/time")
        ));
    }

    #[test]
    fn a_number_between_two_buttons_is_a_counter_and_their_words_say_which_way_each_goes() {
        let text = |words: &str, parent: usize| Node {
            role: "AXStaticText".into(),
            value: Some(Value::Text(words.into())),
            parent: Some(parent),
            enabled: true,
            ..Node::default()
        };
        let named = |role: &str, name: &str, parent: usize| Node {
            role: role.into(),
            title: name.into(),
            parent: Some(parent),
            enabled: true,
            ..Node::default()
        };
        let mut nodes = vec![
            named("AXWebArea", "Guests", 0),
            named("AXGroup", "", 0),
            text("－", 1),
            named("AXGroup", "Guests", 0),
            text("2", 3),
            named("AXGroup", "", 0),
            text("＋", 5),
            named("AXButton", "More copies", 0),
            named("AXGroup", "Copies", 0),
            text("1", 8),
            named("AXButton", "Fewer copies", 0),
            named("AXGroup", "Total", 0),
            text("12", 11),
            named("AXLink", "Help", 0),
        ];
        nodes[0].parent = None;
        for (at, end) in [
            (0, 14),
            (1, 3),
            (2, 3),
            (3, 5),
            (4, 5),
            (5, 7),
            (6, 7),
            (7, 8),
            (8, 10),
            (9, 10),
            (10, 11),
            (11, 13),
            (12, 13),
            (13, 14),
        ] {
            nodes[at].end = end;
        }
        assert_eq!(stepper_buttons(&nodes, 3), Some((1, 5)));
        // The words of the buttons say that the one before makes it more.
        assert_eq!(stepper_buttons(&nodes, 8), Some((10, 7)));
        // A number beside a link is no counter, and a group without a number is none.
        assert_eq!(stepper_buttons(&nodes, 11), None);
        assert_eq!(stepper_buttons(&nodes, 1), None);
    }

    #[test]
    fn of_several_elements_with_one_name_the_only_one_in_the_main_part_is_meant() {
        let nodes = shop();
        let all: Vec<usize> = (0..nodes.len())
            .filter(|&at| nodes[at].value_text().as_deref() == Some("Next"))
            .collect();
        assert_eq!(all.len(), 3);
        assert_eq!(only_in_main(&nodes, &all), Some(15));
        assert_eq!(only_in_main(&nodes, &[5, 17]), None);
        assert_eq!(only_in_main(&nodes, &[14, 15]), None);
        // A read takes the first match in the main part when the first of all stands beside it.
        assert_eq!(read_in_main(&nodes, 5, &all), Some(15));
        assert_eq!(read_in_main(&nodes, 15, &all), None);
        assert_eq!(read_in_main(&nodes, 5, &[5, 17]), None);
        // A button, real or made from a text, may be answered by a dialog; a link or a field is not.
        assert!(may_ask(&nodes[15]) && !may_ask(&nodes[14]) && !may_ask(&nodes[2]));
        // A press beside the main part needs the goal to name the control.
        assert!(
            beside_refused("Send the parcel to Mill Lane 4", "Next", "text \"Next\"").is_some_and(
                |reason| reason.starts_with("text \"Next\" stands beside the main part")
            )
        );
        assert!(beside_refused("Send the parcel to Mill Lane 4", "", "button #3").is_some());
        assert_eq!(
            beside_refused("Open the Street food guide", "Street food guide", "link"),
            None
        );
        // A read that finds its words only beside the main part, or only in what a field of a
        // box holds, may have come before the page drew what it means.
        assert!(read_too_early(&nodes, 5, "Next"));
        assert!(!read_too_early(&nodes, 15, "Next"));
        let mut typed = shop();
        typed[14].value = Some(Value::Text("Mill Lane".into()));
        assert!(read_too_early(&typed, 12, "mill lane"));
        assert!(!read_too_early(&typed, 12, "Delivery"));
        assert!(!read_too_early(&typed, 14, "Street"));
        // A dialog over the page keeps the main part from use: its button is the one meant.
        let mut asked = shop();
        asked[15] = Node {
            role: "AXButton".into(),
            title: "Stay".into(),
            ..asked[15].clone()
        };
        assert_eq!(only_in_main(&asked, &[15, 20]), Some(20));
    }
}
