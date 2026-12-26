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

//! Tells apart the controls of a window that carry one name. A page puts the name of its own
//! button on an advertisement and on its offers, and an app has "Save" for two forms: which of
//! them a line means is never decided by their order.
//!
//! The rules, in this order:
//! 1. A control inside a part that says it is an advertisement is not meant, unless the goal
//!    asks for one.
//! 2. When the part around exactly one of them holds a name that the goal says, that one is meant.
//! 3. A control right after a caption, a short text that ends in a colon, is the control of that
//!    caption, as the button in "Pay yearly: [Pay]". When the goal does not say the caption and
//!    another of the controls stands without one, the one with the caption is not meant.
//! 4. A control beside the page, in a part that the page marks as complementary, stands behind
//!    one in the page itself.
//! 5. What is left is one control, or the line fails and lists each with what stands around it.

use super::select::role_word;
use super::tree::Node;

/// What a short text or the name of a part says when the part is an advertisement.
const ADS: &[&str] = &[
    "sponsored",
    "sponsor",
    "ad",
    "ads",
    "advert",
    "advertisement",
    "promoted",
    "广告",
    "推广",
    "赞助",
];

/// The most letters of a text that marks an advertisement: a tag, not a sentence.
const TAG: usize = 24;

/// The most texts of a part that a listing shows.
const SHOWN: usize = 3;

/// The most texts before a control that stand with it when nothing holds them together. A
/// browser leaves the boxes of a page out of what it tells, so a card is then a run of texts
/// that ends in its button: a tag, a name, a line about it, a price.
const BEFORE: usize = 4;

/// What became of the controls that a line may mean.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    One(usize),
    /// The line cannot tell these apart.
    Many(Vec<usize>),
    /// Each of them is inside an advertisement.
    OnlyAds,
}

fn fold(text: &str) -> String {
    text.trim().to_lowercase()
}

/// Whether `text` holds `word` as a word of its own. A word in Chinese needs no space around it.
fn has_word(text: &str, word: &str) -> bool {
    let letter = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric());
    text.match_indices(word).any(|(start, _)| {
        !word.is_ascii()
            || !letter(text[..start].chars().next_back())
                && !letter(text[start + word.len()..].chars().next())
    })
}

fn says_ad(text: &str) -> bool {
    let text = fold(text);
    !text.is_empty() && text.chars().count() <= TAG && ADS.iter().any(|word| has_word(&text, word))
}

/// The text that an element shows: its value when it is a text, else its name.
fn shown(node: &Node) -> String {
    let text = matches!(node.role.as_str(), "AXStaticText" | "AXHeading")
        .then(|| node.value_text())
        .flatten();
    text.filter(|text| !text.trim().is_empty())
        .unwrap_or_else(|| node.name().to_owned())
}

fn is_text(node: &Node) -> bool {
    matches!(
        node.role.as_str(),
        "AXStaticText" | "AXHeading" | "AXLink" | "AXImage"
    )
}

/// The words of an element that only shows words: a text, or a box without a name around a few
/// texts, which is what a browser makes of a line of a page. `None` for a control, and for a
/// box that holds one.
fn words(nodes: &[Node], at: usize) -> Option<String> {
    const MOST: usize = 4;
    let node = &nodes[at];
    if is_text(node) {
        return Some(shown(node).trim().to_owned());
    }
    let inside = at + 1..node.end;
    let wraps = node.is("AXGroup")
        && node.name().is_empty()
        && node.subrole.is_empty()
        && inside.len() <= MOST;
    if !wraps
        || !inside.clone().all(|inner| {
            is_text(&nodes[inner]) || nodes[inner].is("AXGroup") && nodes[inner].name().is_empty()
        })
    {
        return None;
    }
    let texts: Vec<String> = inside
        .filter(|&inner| is_text(&nodes[inner]))
        .map(|inner| shown(&nodes[inner]).trim().to_owned())
        .filter(|text| !text.is_empty())
        .collect();
    Some(texts.join(" "))
}

/// The part of the window that belongs to the control at `index` alone: the largest element
/// around it that holds no other of the controls in `all`. A card, a row or a box is such a part.
pub fn part(nodes: &[Node], index: usize, all: &[usize]) -> usize {
    let mut part = index;
    while let Some(parent) = nodes[part]
        .parent
        .filter(|&parent| parent != 0 && !nodes[parent].is("AXWebArea"))
    {
        if all
            .iter()
            .any(|&other| other != index && (parent..nodes[parent].end).contains(&other))
        {
            break;
        }
        part = parent;
    }
    part
}

/// The texts that stand right before a part, beside it in the same element, in reading order:
/// back to the control before them, to another of the look-alikes, or to a heading, which is
/// the first of them.
fn before(nodes: &[Node], part: usize, all: &[usize]) -> Vec<String> {
    let Some(parent) = nodes[part].parent else {
        return Vec::new();
    };
    let mut siblings = Vec::new();
    let mut at = parent + 1;
    while at < part {
        siblings.push(at);
        at = nodes[at].end.max(at + 1);
    }
    let mut found = Vec::new();
    for &sibling in siblings.iter().rev() {
        let node = &nodes[sibling];
        let Some(text) = words(nodes, sibling).filter(|_| {
            !all.iter()
                .any(|&other| (sibling..node.end).contains(&other))
        }) else {
            break;
        };
        if text.is_empty() {
            continue;
        }
        found.push(text);
        if node.is("AXHeading") || found.len() == BEFORE {
            break;
        }
    }
    found.reverse();
    found
}

/// What stands with the control at `index` and tells it from its look-alikes: the texts before
/// its part, and the texts inside its part.
fn around(nodes: &[Node], index: usize, all: &[usize]) -> (Vec<String>, Vec<String>) {
    let part = part(nodes, index, all);
    let own = fold(&shown(&nodes[index]));
    let apart = |found: Vec<String>| {
        let mut texts: Vec<String> = Vec::new();
        for text in found {
            if !text.is_empty() && fold(&text) != own && !texts.contains(&text) {
                texts.push(text);
            }
        }
        texts
    };
    // What the control itself holds is its own name again.
    let inside = (part..nodes[part].end).filter(|&at| {
        !(index..nodes[index].end).contains(&at)
            && (is_text(&nodes[at]) || at == part && part != index)
    });
    (
        apart(before(nodes, part, all)),
        apart(
            inside
                .map(|at| shown(&nodes[at]).trim().to_owned())
                .collect(),
        ),
    )
}

/// The words that mark the control at `index` as part of an advertisement: a tag that stands
/// with it, or the name of an element around it.
pub fn ad_mark(nodes: &[Node], index: usize, all: &[usize]) -> Option<String> {
    let (before, inside) = around(nodes, index, all);
    let tag = before.into_iter().chain(inside).find(|text| says_ad(text));
    // A heading stands over all that comes after it in the same element, up to the next heading.
    let over = || {
        let part = part(nodes, index, all);
        let parent = nodes[part].parent?;
        let heading = (parent + 1..part)
            .rev()
            .find(|&at| nodes[at].is("AXHeading") && nodes[at].parent == Some(parent))?;
        Some(shown(&nodes[heading])).filter(|text| says_ad(text))
    };
    tag.or_else(over).or_else(|| {
        let mut at = nodes[index].parent;
        while let Some(around) = at.filter(|&around| around != 0) {
            let node = &nodes[around];
            if !node.is("AXWebArea")
                && (says_ad(node.name()) || says_ad(&node.id.replace(['-', '_'], " ")))
            {
                return Some(if node.name().is_empty() {
                    node.id.clone()
                } else {
                    node.name().to_owned()
                });
            }
            at = node.parent;
        }
        None
    })
}

/// The caption that the control at `index` belongs to and that the goal does not say: the text
/// right before it, when that ends in a colon. `None` when the goal says the caption.
pub fn foreign_caption(nodes: &[Node], index: usize, all: &[usize], goal: &str) -> Option<String> {
    let (before, _) = around(nodes, index, all);
    let caption = before
        .last()
        .filter(|text| text.ends_with([':', '：']) && text.chars().count() <= TAG + 16)?;
    let words = caption.trim_end_matches([':', '：']).trim();
    (!words.is_empty() && !said(&fold(goal), words)).then(|| caption.clone())
}

/// Whether the controls all show one name.
pub fn one_name(nodes: &[Node], all: &[usize]) -> bool {
    let mut names = all.iter().map(|&index| fold(&shown(&nodes[index])));
    let first = names.next();
    names.all(|name| Some(&name) == first.as_ref())
}

/// Whether the person's words ask for an advertisement.
pub fn asks_for_ads(goal: &str) -> bool {
    let goal = fold(goal);
    ADS.iter().any(|word| has_word(&goal, word))
}

/// Whether the person's words say this text, as a name of its own.
fn said(goal: &str, text: &str) -> bool {
    let text = fold(text);
    let long_enough = if text.is_ascii() {
        text.len() >= 3
    } else {
        text.chars().count() >= 2
    };
    long_enough && text.chars().any(char::is_alphabetic) && has_word(goal, &text)
}

/// Whether the element is beside the page: in a part that the page marks as complementary.
fn is_beside(nodes: &[Node], index: usize) -> bool {
    let mut at = nodes[index].parent;
    while let Some(around) = at {
        if nodes[around].subrole == "AXLandmarkComplementary" {
            return true;
        }
        at = nodes[around].parent;
    }
    false
}

/// Which of `candidates` a line means. `all` are the elements that carry the name, in reading
/// order; `candidates` are those of them that the line can use.
pub fn choose(nodes: &[Node], candidates: &[usize], all: &[usize], goal: &str) -> Choice {
    let mut kept: Vec<usize> = candidates.to_vec();
    if !asks_for_ads(goal) {
        kept.retain(|&index| ad_mark(nodes, index, all).is_none());
        if kept.is_empty() {
            return Choice::OnlyAds;
        }
    }
    if let [only] = kept[..] {
        return Choice::One(only);
    }
    let goal = fold(goal);
    let named: Vec<usize> = kept
        .iter()
        .copied()
        .filter(|&index| {
            let (before, inside) = around(nodes, index, all);
            before
                .iter()
                .chain(&inside)
                .any(|text| said(&goal, text.trim_end_matches([':', '：'])))
        })
        .collect();
    if let [only] = named[..] {
        return Choice::One(only);
    }
    if kept
        .iter()
        .any(|&index| foreign_caption(nodes, index, all, &goal).is_none())
    {
        kept.retain(|&index| foreign_caption(nodes, index, all, &goal).is_none());
    }
    if kept.iter().any(|&index| !is_beside(nodes, index)) {
        kept.retain(|&index| !is_beside(nodes, index));
    }
    match kept[..] {
        [only] => Choice::One(only),
        _ => Choice::Many(kept),
    }
}

fn quote(text: &str) -> String {
    let text: String = text.chars().take(TAG).collect();
    format!("{text:?}")
}

/// One line for each control that a line may mean, with the number that picks it and what
/// stands around it, so that a choice among them is made on what the window shows.
pub fn listing(nodes: &[Node], kept: &[usize], all: &[usize]) -> String {
    let lines = kept.iter().take(12).map(|&index| {
        let number = all
            .iter()
            .position(|&other| other == index)
            .map_or_else(String::new, |at| format!("#{} ", at + 1));
        let mut line = format!(
            "{number}{} {}",
            role_word(&nodes[index]),
            quote(&shown(&nodes[index]))
        );
        let (before, inside) = around(nodes, index, all);
        let quoted = |texts: &[String]| {
            texts
                .iter()
                .map(|text| quote(text))
                .collect::<Vec<_>>()
                .join(" ")
        };
        if !before.is_empty() {
            line.push_str(&format!(
                " after {}",
                quoted(&before[before.len().saturating_sub(SHOWN)..])
            ));
        }
        if !inside.is_empty() {
            line.push_str(&format!(
                " beside {}",
                quoted(&inside[..inside.len().min(SHOWN)])
            ));
        }
        if is_beside(nodes, index) {
            line.push_str(" (beside the page)");
        }
        if !nodes[index].enabled {
            line.push_str(" [disabled]");
        }
        line
    });
    lines.collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::super::tree::Value;
    use super::*;

    /// Builds a tree from lines of "depth role name": a text has its words as its value.
    fn tree(lines: &[(usize, &str, &str)]) -> Vec<Node> {
        let mut nodes: Vec<Node> = Vec::new();
        let mut open: Vec<usize> = Vec::new();
        for &(depth, role, name) in lines {
            open.truncate(depth);
            let (role, subrole) = role.split_once('/').unwrap_or((role, ""));
            let mut node = Node {
                role: role.into(),
                subrole: subrole.into(),
                parent: open.last().copied(),
                enabled: true,
                on_screen: true,
                ..Node::default()
            };
            match role {
                "AXStaticText" => node.value = Some(Value::Text(name.into())),
                _ => node.title = name.into(),
            }
            open.push(nodes.len());
            nodes.push(node);
        }
        for index in (0..nodes.len()).rev() {
            nodes[index].end = nodes[index].end.max(index + 1);
            if let Some(parent) = nodes[index].parent {
                nodes[parent].end = nodes[parent].end.max(nodes[index].end);
            }
        }
        nodes
    }

    fn named(nodes: &[Node], name: &str) -> Vec<usize> {
        (0..nodes.len())
            .filter(|&index| shown(&nodes[index]) == name && nodes[index].end == index + 1)
            .collect()
    }

    /// A product page as a shop shows it: an advertisement above, the product, offers beside it.
    fn shop() -> Vec<Node> {
        tree(&[
            (0, "AXWindow", "Shop"),
            (1, "AXWebArea", "Headphones - Shop"),
            (2, "AXGroup", ""),
            (3, "AXGroup", ""),
            (4, "AXStaticText", "Sponsored"),
            (4, "AXStaticText", "Headphones Pro"),
            (4, "AXStaticText", "$62"),
            (4, "AXStaticText", "Add to cart"),
            (3, "AXGroup", ""),
            (4, "AXStaticText", "广告"),
            (4, "AXStaticText", "New Headphones"),
            (4, "AXStaticText", "Add to cart"),
            (2, "AXGroup", ""),
            (3, "AXGroup", ""),
            (4, "AXHeading", "Headphones"),
            (4, "AXStaticText", "$199"),
            (4, "AXStaticText", "Add to cart"),
            (4, "AXStaticText", "Buy now"),
            (3, "AXGroup/AXLandmarkComplementary", ""),
            (4, "AXHeading", "You may also like"),
            (4, "AXGroup", ""),
            (5, "AXStaticText", "Garden deals"),
            (5, "AXStaticText", "Add to cart"),
            (4, "AXGroup", ""),
            (5, "AXStaticText", "Tools picks"),
            (5, "AXStaticText", "Add to cart"),
        ])
    }

    #[test]
    fn a_control_after_a_caption_that_the_goal_does_not_say_is_not_meant() {
        let nodes = tree(&[
            (0, "AXWindow", "Payments"),
            (1, "AXCheckBox", "Express processing"),
            (1, "AXStaticText", "Pay yearly:"),
            (1, "AXButton", "Pay"),
            (1, "AXStaticText", ""),
            (1, "AXButton", "Pay"),
        ]);
        let all = named(&nodes, "Pay");
        assert_eq!(all, [3, 5]);
        assert_eq!(
            choose(
                &nodes,
                &all,
                &all,
                "In the Payments window, pay the City Power bill."
            ),
            Choice::One(5)
        );
        assert_eq!(
            foreign_caption(&nodes, 3, &all, "pay the City Power bill").as_deref(),
            Some("Pay yearly:")
        );
        assert_eq!(
            foreign_caption(&nodes, 5, &all, "pay the City Power bill"),
            None
        );
        // A goal that says the caption means the control after it.
        assert_eq!(
            choose(&nodes, &all, &all, "Take the offer to pay yearly"),
            Choice::One(3)
        );
        assert_eq!(
            foreign_caption(&nodes, 3, &all, "Take the offer to pay yearly"),
            None
        );
        // Two controls that each have a caption stay two.
        let both = tree(&[
            (0, "AXWindow", "Paths"),
            (1, "AXStaticText", "Input:"),
            (1, "AXButton", "Browse"),
            (1, "AXStaticText", "Output:"),
            (1, "AXButton", "Browse"),
        ]);
        let all = named(&both, "Browse");
        assert_eq!(
            choose(&both, &all, &all, "Set the folders"),
            Choice::Many(all.clone())
        );
    }

    #[test]
    fn a_control_inside_an_advertisement_is_not_meant() {
        let nodes = shop();
        let all = named(&nodes, "Add to cart");
        assert_eq!(all.len(), 5);
        assert_eq!(ad_mark(&nodes, all[0], &all).as_deref(), Some("Sponsored"));
        assert_eq!(ad_mark(&nodes, all[1], &all).as_deref(), Some("广告"));
        assert_eq!(ad_mark(&nodes, all[2], &all), None);
        assert_eq!(ad_mark(&nodes, all[3], &all), None);
        // The goal names no product: the control of the page itself stands before the offers beside it.
        assert_eq!(
            choose(&nodes, &all, &all, "add it to the cart"),
            Choice::One(all[2])
        );
        // Only the advertisements are in view.
        assert_eq!(
            choose(&nodes, &all[..2], &all, "add it to the cart"),
            Choice::OnlyAds
        );
        // The person asks for an advertisement: none is left out, and the one whose tag they say is meant.
        assert_eq!(
            choose(&nodes, &all, &all, "add the sponsored one to the cart"),
            Choice::One(all[0])
        );
        assert_eq!(
            choose(&nodes, &all, &all, "add the one from the ad to the cart"),
            Choice::Many(all[..3].to_vec())
        );
    }

    /// The same page as a browser tells it: no boxes, only the part beside the page is one.
    fn flat_shop() -> Vec<Node> {
        tree(&[
            (0, "AXWindow", "Shop"),
            (1, "AXWebArea", "Cart - Shop"),
            (2, "AXTextField", "Search"),
            (2, "AXStaticText", "Go"),
            (2, "AXStaticText", "Sponsored"),
            (2, "AXStaticText", "Headphones Pro"),
            (2, "AXStaticText", "$62"),
            (2, "AXStaticText", "Apply"),
            (2, "AXButton", ""),
            (2, "AXStaticText", "广告"),
            (2, "AXGroup", ""),
            (3, "AXStaticText", "New Cart"),
            (2, "AXStaticText", "$949"),
            (2, "AXGroup", ""),
            (3, "AXStaticText", "Place order"),
            (2, "AXButton", ""),
            (2, "AXHeading", "Cart"),
            (2, "AXTextField", "Promo code"),
            (2, "AXStaticText", "Apply"),
            (2, "AXStaticText", "Total"),
            (2, "AXStaticText", "$188.00"),
            (2, "AXStaticText", "Place order"),
            (2, "AXGroup/AXLandmarkComplementary", ""),
            (3, "AXHeading", "You may also like"),
            (3, "AXStaticText", "Garden deals"),
            (3, "AXStaticText", "$935"),
            (3, "AXStaticText", "Place order"),
            (3, "AXButton", "Save"),
            (3, "AXStaticText", "Tools picks"),
            (3, "AXStaticText", "$715"),
            (3, "AXStaticText", "Place order"),
        ])
    }

    #[test]
    fn a_tag_right_before_a_control_marks_it_where_a_page_has_no_boxes() {
        let nodes = flat_shop();
        let all = named(&nodes, "Place order");
        assert_eq!(all.len(), 4);
        assert_eq!(ad_mark(&nodes, all[0], &all).as_deref(), Some("广告"));
        // The tags of the cards further up do not reach the button of the page.
        assert_eq!(ad_mark(&nodes, all[1], &all), None);
        assert_eq!(
            choose(
                &nodes,
                &all,
                &all,
                "the cart is filled already: place the order"
            ),
            Choice::One(all[1])
        );
        let applies = named(&nodes, "Apply");
        assert_eq!(
            ad_mark(&nodes, applies[0], &applies).as_deref(),
            Some("Sponsored")
        );
        assert_eq!(
            choose(&nodes, &applies, &applies, "apply the promo code SAVE10"),
            Choice::One(applies[1])
        );
        assert_eq!(
            listing(&nodes, &all[1..], &all),
            "#2 text \"Place order\" after \"Apply\" \"Total\" \"$188.00\"\n\
             #3 text \"Place order\" after \"You may also like\" \"Garden deals\" \"$935\" (beside the page)\n\
             #4 text \"Place order\" after \"Tools picks\" \"$715\" (beside the page)"
        );
    }

    #[test]
    fn an_advertisement_is_told_by_the_name_of_the_part_around_it() {
        let nodes = tree(&[
            (0, "AXWindow", "News"),
            (1, "AXGroup", "Advertisement"),
            (2, "AXGroup", ""),
            (3, "AXButton", "Subscribe"),
            (1, "AXGroup", ""),
            (2, "AXStaticText", "Daily letter"),
            (2, "AXButton", "Subscribe"),
            (1, "AXGroup", "Roadside adventures"),
            (2, "AXButton", "Subscribe"),
            (1, "AXGroup", ""),
            (2, "AXHeading", "Sponsored"),
            (2, "AXGroup", ""),
            (3, "AXStaticText", "Fast letters"),
            (3, "AXButton", "Subscribe"),
            (2, "AXGroup", ""),
            (3, "AXStaticText", "Slow letters"),
            (3, "AXButton", "Subscribe"),
        ]);
        let all = named(&nodes, "Subscribe");
        assert_eq!(
            ad_mark(&nodes, all[0], &all).as_deref(),
            Some("Advertisement")
        );
        // "adventures" holds the letters of "ad" and is no advertisement.
        assert_eq!(ad_mark(&nodes, all[2], &all), None);
        // A heading marks every card under it.
        assert_eq!(ad_mark(&nodes, all[3], &all).as_deref(), Some("Sponsored"));
        assert_eq!(ad_mark(&nodes, all[4], &all).as_deref(), Some("Sponsored"));
        assert_eq!(
            choose(&nodes, &all, &all, "subscribe to the daily letter"),
            Choice::One(all[1])
        );
        assert_eq!(
            choose(&nodes, &all, &all, "subscribe"),
            Choice::Many(vec![all[1], all[2]])
        );
    }

    #[test]
    fn the_control_in_the_part_that_the_goal_names_is_meant() {
        let nodes = tree(&[
            (0, "AXWindow", "Form"),
            (1, "AXGroup", "Sync"),
            (2, "AXCheckBox", "Enable"),
            (1, "AXGroup", "Notifications"),
            (2, "AXCheckBox", "Enable"),
            (1, "AXGroup", ""),
            (2, "AXLink", "Headphones"),
            (2, "AXStaticText", "$199"),
            (2, "AXButton", "Add"),
            (1, "AXGroup", ""),
            (2, "AXLink", "Keyboard"),
            (2, "AXStaticText", "$329"),
            (2, "AXButton", "Add"),
        ]);
        let boxes = named(&nodes, "Enable");
        assert_eq!(
            choose(&nodes, &boxes, &boxes, "turn sync on, then save"),
            Choice::One(boxes[0])
        );
        assert_eq!(
            choose(&nodes, &boxes, &boxes, "Turn Notifications on"),
            Choice::One(boxes[1])
        );
        assert_eq!(
            choose(&nodes, &boxes, &boxes, "turn it on"),
            Choice::Many(boxes.clone())
        );
        let adds = named(&nodes, "Add");
        assert_eq!(
            choose(&nodes, &adds, &adds, "把 Keyboard 加进购物车"),
            Choice::One(adds[1])
        );
        // Both are named: the words do not tell which.
        assert_eq!(
            choose(&nodes, &adds, &adds, "add the Keyboard, not the Headphones"),
            Choice::Many(adds.clone())
        );
        // "Key" is no name of its own in "Keyboard".
        assert_eq!(
            choose(&nodes, &adds, &adds, "add the key"),
            Choice::Many(adds.clone())
        );
        assert!(one_name(&nodes, &adds) && one_name(&nodes, &boxes));
        assert!(!one_name(&nodes, &[boxes[0], adds[0]]));
    }

    #[test]
    fn look_alikes_side_by_side_are_listed_with_their_captions_and_numbers() {
        let nodes = tree(&[
            (0, "AXWindow", "Payments"),
            (1, "AXStaticText", "Pay yearly:"),
            (1, "AXButton", "Pay"),
            (1, "AXStaticText", ""),
            (1, "AXButton", "Pay"),
        ]);
        let all = named(&nodes, "Pay");
        // The one after a caption is the control of that caption, which the goal does not say.
        assert_eq!(
            choose(&nodes, &all, &all, "pay 84.00 to Fiber Net"),
            Choice::One(all[1])
        );
        assert_eq!(
            listing(&nodes, &all, &all),
            "#1 button \"Pay\" after \"Pay yearly:\"\n#2 button \"Pay\""
        );
        assert_eq!(
            choose(&nodes, &all, &all, "pay yearly from now on"),
            Choice::One(all[0])
        );
        // The listing of a page: the numbers are those that a line picks with.
        let nodes = shop();
        let all = named(&nodes, "Add to cart");
        assert_eq!(
            listing(&nodes, &all[2..], &all),
            "#3 text \"Add to cart\" beside \"Headphones\" \"$199\" \"Buy now\"\n\
             #4 text \"Add to cart\" after \"You may also like\" beside \"Garden deals\" (beside the page)\n\
             #5 text \"Add to cart\" beside \"Tools picks\" (beside the page)"
        );
    }
}
