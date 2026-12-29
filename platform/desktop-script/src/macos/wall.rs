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

//! Tells when a window shows a check that only the person can pass: a CAPTCHA, a slider, a page
//! that asks whether one is human. No line acts on such a check or behind it; the goal waits for
//! the person and goes on when the check is gone.

use super::tree::Node;

/// Words that mean such a check wherever they stand: in the name of a part of a page, in the
/// title of a page, in the text of a page that shows little else.
const SURE: &[&str] = &[
    "captcha",
    "not a robot",
    "robot or human",
    "are you human",
    "are you a human",
    "you are human",
    "you are a human",
    "you're human",
    "you’re human",
    "human verification",
    "verify you",
    "verify yourself",
    "verification challenge",
    "security check",
    "security verification",
    "unusual traffic",
    "slide to verify",
    "press & hold",
    "press and hold",
    "characters you see",
    "滑块",
    "滑動",
    "滑动验证",
    "人机验证",
    "人機驗證",
    "安全验证",
    "安全驗證",
    "验证码拦截",
    "请完成验证",
    "不是机器人",
    "不是機器人",
    "拖动",
    "拖動",
    "ロボットではありません",
    "私はロボット",
    "画像認証",
    "로봇이 아닙니다",
    "보안문자",
    "자동입력 방지",
];
/// Words that mean it in the name of a dialog, a frame or a group of a page.
const IN_A_NAME: &[&str] = &[
    "verify",
    "verification",
    "challenge",
    "验证",
    "驗證",
    "認証",
    "인증",
];

/// A page with less text than this shows nothing but the check, when its words say so.
const SMALL_PAGE: usize = 800;
/// A part of a page that is smaller than this is a badge or a box in a form, not a check that
/// stands in the way.
const LEAST: (f64, f64) = (200.0, 120.0);

/// What the window calls the check, and the page that shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub what: String,
    pub page: String,
}

fn says(text: &str, words: &[&str]) -> bool {
    let text = text.to_lowercase();
    words.iter().any(|word| text.contains(word))
}

fn short(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() > 80 {
        format!("{}…", text.chars().take(80).collect::<String>())
    } else {
        text
    }
}

/// A part of a page that can be a check: a dialog, a frame or a group with a name.
fn is_part(node: &Node) -> bool {
    matches!(node.role.as_str(), "AXGroup" | "AXWebArea" | "AXScrollArea")
        && !node.name().is_empty()
}

fn names_a_check(node: &Node) -> bool {
    is_part(node) && (says(node.name(), SURE) || says(node.name(), IN_A_NAME))
}

fn text_of(node: &Node) -> String {
    if node.is("AXStaticText") {
        node.value_text()
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| node.name().to_owned())
    } else {
        String::new()
    }
}

/// The pages of the window: the web areas that are in no other web area.
fn pages(nodes: &[Node]) -> impl Iterator<Item = usize> + '_ {
    let in_page = |index: usize| {
        let mut at = nodes[index].parent;
        while let Some(parent) = at {
            if nodes[parent].is("AXWebArea") {
                return true;
            }
            at = nodes[parent].parent;
        }
        false
    };
    (0..nodes.len()).filter(move |&index| nodes[index].is("AXWebArea") && !in_page(index))
}

/// The check that stands in the way in this window, if one does: a page that shows little but
/// the check, or a part of a page with the name of one that is large enough to be in the way.
pub fn find(nodes: &[Node]) -> Option<Found> {
    for page in pages(nodes) {
        let title = nodes[page].name().to_owned();
        let inside = page + 1..nodes[page].end;
        let texts: Vec<String> = inside
            .clone()
            .map(|index| text_of(&nodes[index]))
            .filter(|text| !text.trim().is_empty())
            .collect();
        let small = texts.iter().map(|text| text.chars().count()).sum::<usize>() < SMALL_PAGE;
        if small {
            let said = std::iter::once(&title)
                .chain(&texts)
                .find(|text| says(text, SURE));
            if let Some(said) = said {
                return Some(Found {
                    what: short(said),
                    page: title,
                });
            }
        }
        let part = inside.clone().find(|&index| {
            let node = &nodes[index];
            let large = node.frame.size.width >= LEAST.0 && node.frame.size.height >= LEAST.1;
            node.on_screen && large && names_a_check(node)
        });
        if let Some(part) = part {
            return Some(Found {
                what: short(nodes[part].name()),
                page: title,
            });
        }
        // A frame with the name of a check in a page that shows nothing else.
        let frame = inside.clone().find(|&index| names_a_check(&nodes[index]));
        if let Some(frame) = frame.filter(|_| small) {
            return Some(Found {
                what: short(nodes[frame].name()),
                page: title,
            });
        }
    }
    None
}

/// The check that a control belongs to, however small: the control is in a part of a page with
/// the name of a check, or its own name says that it is one.
pub fn around(nodes: &[Node], index: usize) -> Option<Found> {
    let page = |index: usize| {
        let mut at = Some(index);
        let mut title = String::new();
        while let Some(node) = at {
            if nodes[node].is("AXWebArea") {
                title = nodes[node].name().to_owned();
            }
            at = nodes[node].parent;
        }
        title
    };
    if !nodes[index].name().is_empty() && says(nodes[index].name(), SURE) {
        return Some(Found {
            what: short(nodes[index].name()),
            page: page(index),
        });
    }
    let mut at = nodes[index].parent;
    while let Some(parent) = at {
        if names_a_check(&nodes[parent]) && nodes.iter().any(|node| node.is("AXWebArea")) {
            return Some(Found {
                what: short(nodes[parent].name()),
                page: page(index),
            });
        }
        at = nodes[parent].parent;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::macos::tree::Value;
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};

    fn node(role: &str, name: &str, end: usize, parent: Option<usize>) -> Node {
        let frame = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(340.0, 260.0));
        Node {
            role: role.into(),
            title: name.into(),
            enabled: true,
            on_screen: true,
            end,
            parent,
            frame,
            ..Node::default()
        }
    }

    fn text(words: &str, at: usize, parent: usize) -> Node {
        Node {
            value: Some(Value::Text(words.into())),
            ..node("AXStaticText", "", at + 1, Some(parent))
        }
    }

    fn shop(extra: Vec<Node>) -> Vec<Node> {
        let mut nodes = vec![
            node("AXWindow", "Harbour Shop - Browser", 0, None),
            node("AXWebArea", "Harbour Shop", 0, Some(0)),
        ];
        nodes.extend((0..30).map(|n| text(&format!("Robot vacuum {n}, verified purchase, the best human-sized broom of the year for every room"), 2 + n, 1)));
        nodes.push(Node {
            title: "Add to cart".into(),
            ..node("AXButton", "", 33, Some(1))
        });
        let base = nodes.len();
        for mut one in extra {
            one.end += base;
            one.parent = Some(one.parent.map_or(1, |parent| parent + base));
            nodes.push(one);
        }
        let end = nodes.len();
        nodes[0].end = end;
        nodes[1].end = end;
        nodes
    }

    #[test]
    fn a_page_that_is_only_a_check_is_one() {
        for (title, words) in [
            (
                "Robot or human?",
                "Activate and hold the button to confirm that you’re human.",
            ),
            ("请稍候…", "正在进行安全验证"),
            ("验证码拦截", "亲，请按照说明进行验证哦"),
        ] {
            let nodes = vec![
                node("AXWindow", "w", 3, None),
                node("AXWebArea", title, 3, Some(0)),
                text(words, 2, 1),
            ];
            assert_eq!(
                find(&nodes).map(|found| found.page),
                Some(title.to_owned()),
                "{title}"
            );
        }
    }

    #[test]
    fn a_shop_page_whose_words_only_sound_like_a_check_is_none() {
        assert_eq!(find(&shop(Vec::new())), None);
        // The badge of a check that runs unseen, and the box of one in a form, stand in no one's way.
        let mut badge = node("AXGroup", "reCAPTCHA", 1, None);
        badge.frame.size = CGSize::new(256.0, 60.0);
        assert_eq!(find(&shop(vec![badge])), None);
    }

    #[test]
    fn a_dialog_or_frame_with_the_name_of_a_check_over_a_page_is_one() {
        for name in [
            "Verification challenge",
            "滑块验证",
            "DataDome CAPTCHA",
            "Verify",
        ] {
            let nodes = shop(vec![
                node("AXGroup", name, 2, None),
                Node {
                    title: "Slide".into(),
                    ..node("AXSlider", "", 2, Some(0))
                },
            ]);
            assert_eq!(find(&nodes).map(|found| found.what), Some(name.to_owned()));
            // Its slider is in it, and the button of the page is not.
            let slider = nodes.len() - 1;
            assert!(around(&nodes, slider).is_some());
            assert_eq!(around(&nodes, 32), None);
        }
    }

    #[test]
    fn the_box_of_a_check_in_a_form_is_met_only_by_a_line_that_acts_on_it() {
        let mut frame = node("AXGroup", "reCAPTCHA", 2, None);
        frame.frame.size = CGSize::new(304.0, 78.0);
        let nodes = shop(vec![
            frame,
            Node {
                title: "I'm not a robot".into(),
                ..node("AXCheckBox", "", 2, Some(0))
            },
        ]);
        assert_eq!(find(&nodes), None);
        assert!(around(&nodes, nodes.len() - 1).is_some());
    }
}
