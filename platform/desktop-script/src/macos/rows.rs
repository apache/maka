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

//! The rows of an app's lists: which one a line writes into. Each row of a list of files has a
//! field of one name, and a text written into the field of another row renames another file.

use super::tree::Node;

fn text_of(node: &Node) -> Option<String> {
    let shows = node.takes_text() || matches!(node.role.as_str(), "AXStaticText" | "AXHeading");
    node.value_text()
        .filter(|text| shows && !text.trim().is_empty())
        .map(|text| text.trim().to_owned())
}

/// The row of an app's table or outline that holds an element.
pub fn around(nodes: &[Node], index: usize) -> Option<usize> {
    let mut at = Some(index);
    while let Some(here) = at {
        match nodes[here].role.as_str() {
            "AXRow" => return Some(here),
            "AXWindow" | "AXWebArea" => return None,
            _ => at = nodes[here].parent,
        }
    }
    None
}

/// What a row is called: the first text in it.
pub fn name(nodes: &[Node], row: usize) -> Option<String> {
    nodes[row..nodes[row].end].iter().find_map(text_of)
}

pub fn names(nodes: &[Node]) -> Vec<String> {
    (0..nodes.len())
        .filter(|&at| nodes[at].is("AXRow"))
        .filter_map(|row| name(nodes, row))
        .collect()
}

pub fn fields(nodes: &[Node], row: usize) -> Vec<usize> {
    (row..nodes[row].end)
        .filter(|&at| nodes[at].takes_text())
        .collect()
}

/// The row that was made since the rows were called `before`: it is selected, and no row had its name.
pub fn made_since(nodes: &[Node], before: &[String]) -> Option<usize> {
    let is_new = |row: usize| {
        name(nodes, row).is_some_and(|name| !before.contains(&name))
            && !fields(nodes, row).is_empty()
    };
    let mut made =
        (0..nodes.len()).filter(|&at| nodes[at].is("AXRow") && nodes[at].selected && is_new(at));
    made.next().filter(|_| made.next().is_none())
}

/// Whether several rows have such a field, so that the name of the field does not tell the row.
pub fn has_fellows(nodes: &[Node], row: usize) -> bool {
    let list = nodes[row].parent;
    (0..nodes.len())
        .filter(|&at| {
            nodes[at].is("AXRow") && nodes[at].parent == list && !fields(nodes, at).is_empty()
        })
        .nth(1)
        .is_some()
}

/// A file name without its ending, and the ending with its dot.
pub fn stem(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot)
            if dot > 0
                && (2..=6).contains(&(name.len() - dot))
                && name[dot + 1..].bytes().all(|b| b.is_ascii_alphanumeric()) =>
        {
            name.split_at(dot)
        }
        _ => (name, ""),
    }
}

/// Whether the person's words name the row, or count to its place in the list.
pub fn asked_for(goal: &str, nodes: &[Node], row: usize) -> bool {
    let goal = goal.to_lowercase();
    let Some(name) = name(nodes, row).map(|name| name.to_lowercase()) else {
        return true;
    };
    if goal.contains(&name) || stem(&name).0.chars().count() >= 3 && goal.contains(stem(&name).0) {
        return true;
    }
    let list = nodes[row].parent;
    let all: Vec<usize> = (0..nodes.len())
        .filter(|&at| {
            nodes[at].is("AXRow") && nodes[at].parent == list && !fields(nodes, at).is_empty()
        })
        .collect();
    let place = all.iter().position(|&at| at == row);
    const PLACES: &[&[&str]] = &[
        &["first", "1st", "第一", "第1"],
        &["second", "2nd", "第二", "第2"],
        &["third", "3rd", "第三", "第3"],
        &["fourth", "4th", "第四", "第4"],
        &["fifth", "5th", "第五", "第5"],
    ];
    let said = |words: &[&str]| words.iter().any(|word| goal.contains(word));
    place.is_some_and(|at| {
        PLACES.get(at).is_some_and(|words| said(words))
            || at + 1 == all.len() && said(&["last ", "最后"])
    })
}

/// How a line names the row that it writes into.
pub fn how_to_name(field: &str, name: &str) -> String {
    format!("type field {field:?} in {name:?} \"text\"")
}

#[cfg(test)]
mod tests {
    use super::super::tree::Value;
    use super::*;

    fn list(files: &[(&str, bool)]) -> Vec<Node> {
        let node = |role: &str, text: &str, parent: usize, end: usize| Node {
            role: role.into(),
            value: (!text.is_empty()).then(|| Value::Text(text.into())),
            parent: Some(parent),
            end,
            enabled: true,
            ..Node::default()
        };
        let mut nodes = vec![
            Node {
                parent: None,
                ..node("AXWindow", "", 0, 2 + 3 * files.len())
            },
            node("AXOutline", "", 0, 2 + 3 * files.len()),
        ];
        for &(name, selected) in files {
            let row = nodes.len();
            nodes.push(Node {
                selected,
                ..node("AXRow", "", 1, row + 3)
            });
            nodes.push(node("AXTextField", name, row, row + 2));
            nodes.push(node("AXStaticText", "文件夹", row, row + 3));
        }
        nodes
    }

    #[test]
    fn the_row_that_was_made_is_the_selected_one_with_a_new_name() {
        let before = names(&list(&[("dump", true), ("config.json", false)]));
        assert_eq!(before, ["dump", "config.json"]);
        assert_eq!(
            made_since(&list(&[("dump", true), ("config.json", false)]), &before),
            None
        );
        assert_eq!(
            made_since(
                &list(&[
                    ("dump", false),
                    ("config.json", false),
                    ("未命名文件夹", true)
                ]),
                &before
            ),
            Some(8)
        );
    }

    #[test]
    fn a_row_is_asked_for_by_its_name_or_its_place_and_not_by_its_kind() {
        let nodes = list(&[("dump", false), ("config.json", false), ("Notes", false)]);
        assert!(!asked_for(
            "新建一个文件夹，命名为 bakadive-demo",
            &nodes,
            2
        ));
        assert!(asked_for("rename config to settings", &nodes, 5));
        assert!(
            asked_for("把第二个文件改名", &nodes, 5) && !asked_for("把第二个文件改名", &nodes, 2)
        );
        assert_eq!(around(&nodes, 6), Some(5));
        assert!(has_fellows(&nodes, 2) && !has_fellows(&list(&[("dump", false)]), 2));
    }

    #[test]
    fn the_ending_of_a_file_name_is_no_part_of_its_stem() {
        assert_eq!(stem("config-2026.json"), ("config-2026", ".json"));
        assert_eq!(
            stem("Recording at 19.38.10 today"),
            ("Recording at 19.38.10 today", "")
        );
        assert_eq!(stem(".DS"), (".DS", ""));
    }
}
