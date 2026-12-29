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

use objc2_core_foundation::CGRect;

use super::select::role_word;
use super::tree::{Node, caption_name, inner_text, stepper_beside, takes_caption};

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
    /// The element that the line shows. A note shows none.
    at: Option<usize>,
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
            at: None,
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
    /// The tabs that are counted and not named.
    unnamed: Vec<bool>,
    /// The rows out of view that the goal names, by the list that holds them.
    named: Vec<(usize, Vec<String>)>,
    lines: Vec<Line>,
}

/// The tabs of the window that an outline counts and does not name: the person's other pages,
/// documents or folders. A row of tabs is the window's own when the title of the window starts
/// with the name of the tab that is selected, as a browser, the Finder and a terminal have it, or
/// when the window holds a web page and the tabs stand outside it. Tabs in a page, a dialog or a
/// sheet are views of that one thing and stay. A tab whose whole name is in the goal stays too.
/// Only the outline holds them back: a line that names a tab still reaches it.
fn other_tabs(nodes: &[Node], goal: &str) -> Vec<bool> {
    let mut unnamed = vec![false; nodes.len()];
    let Some(window) = nodes.first() else {
        return unnamed;
    };
    let has_page = nodes.iter().any(|node| node.is("AXWebArea"));
    let goal = goal.to_lowercase();
    let is_tab = |node: &Node| node.subrole == "AXTabButton";
    let is_on = |node: &Node| node.selected || node.value_text().is_some_and(|value| value == "on");
    let inside = |index: usize| {
        let mut at = nodes[index].parent;
        while let Some(parent) = at {
            let node = &nodes[parent];
            if matches!(node.role.as_str(), "AXWebArea" | "AXSheet" | "AXPopover")
                || matches!(
                    node.subrole.as_str(),
                    "AXApplicationDialog"
                        | "AXApplicationAlertDialog"
                        | "AXDialog"
                        | "AXSystemDialog"
                )
            {
                return true;
            }
            at = node.parent;
        }
        false
    };
    for (index, node) in nodes
        .iter()
        .enumerate()
        .filter(|(_, node)| is_tab(node) && !is_on(node))
    {
        let Some(parent) = node.parent else { continue };
        if inside(index) {
            continue;
        }
        let selected = nodes
            .iter()
            .find(|other| other.parent == Some(parent) && is_tab(other) && is_on(other));
        let titled = selected.is_some_and(|selected| {
            !selected.name().is_empty() && window.name().starts_with(selected.name())
        });
        let named =
            !node.name().trim().is_empty() && goal.contains(&node.name().trim().to_lowercase());
        unnamed[index] = (titled || has_page) && !named;
    }
    unnamed
}

/// Outlines the tree. `app` heads the text with the app's name. When not everything fits, the part
/// that a person sees without scrolling comes first, and a note stands where lines were left out.
#[cfg(test)]
pub fn render(app: &str, nodes: &[Node], limits: &Limits) -> String {
    render_for(app, nodes, limits, "")
}

/// Like `render`, for a goal: a tab that the goal names by its whole name is named.
#[cfg(test)]
pub fn render_for(app: &str, nodes: &[Node], limits: &Limits, goal: &str) -> String {
    render_with(app, nodes, limits, goal, Vec::new())
}

/// The lists of a window that are no part of a row, in their order.
fn lists(nodes: &[Node]) -> Vec<usize> {
    let in_row = |index: usize| {
        std::iter::successors(nodes[index].parent, |&at| nodes[at].parent)
            .any(|at| nodes[at].is("AXRow"))
    };
    (0..nodes.len())
        .filter(|&at| {
            matches!(
                nodes[at].role.as_str(),
                "AXOutline" | "AXTable" | "AXList" | "AXGrid"
            ) && !in_row(at)
        })
        .collect()
}

/// Whether a window has a cut list, and in view a row of another list whose first text the goal
/// names while no row in view of the cut list has that text: a folder in a sidebar, whose row
/// among the files is out of view.
pub fn names_a_row_beside_a_cut_list(nodes: &[Node], goal: &str) -> bool {
    let lists = lists(nodes);
    let first = |row: usize| {
        super::select::row_cells(nodes, row)
            .into_iter()
            .find(|cell| !cell.trim().is_empty())
    };
    let names = |list: usize| -> Vec<String> {
        (list + 1..nodes[list].end)
            .filter(|&at| nodes[at].is("AXRow"))
            .filter_map(first)
            .collect()
    };
    let cut: Vec<String> = lists
        .iter()
        .filter(|&&list| nodes[list].hidden_rows > 0)
        .flat_map(|&list| names(list))
        .collect();
    let beside = lists
        .iter()
        .filter(|&&list| nodes[list].hidden_rows == 0)
        .flat_map(|&list| names(list));
    lists.iter().any(|&list| nodes[list].hidden_rows > 0)
        && beside
            .into_iter()
            .any(|name| !cut.contains(&name) && crate::guard::names(goal, &name))
}

/// The rows that the goal names by their first text and that a long list keeps out of view:
/// for each list of `shown` that is cut, the lines of such rows. `all` is the same window with
/// every row. Without them a model goes looking for a row that a line could name at once.
pub fn named_rows(shown: &[Node], all: &[Node], goal: &str) -> Vec<(usize, Vec<String>)> {
    const MOST: usize = 4;
    let (cut, whole) = (lists(shown), lists(all));
    if cut.len() != whole.len() {
        return Vec::new();
    }
    let rows = |nodes: &[Node], list: usize| -> Vec<Vec<String>> {
        (list + 1..nodes[list].end)
            .filter(|&at| nodes[at].is("AXRow") && nodes[at].parent == Some(list))
            .map(|at| super::select::row_cells(nodes, at))
            .collect()
    };
    let mut named = Vec::new();
    for (&list, &every) in cut
        .iter()
        .zip(&whole)
        .filter(|(list, _)| shown[**list].hidden_rows > 0)
    {
        let in_view = rows(shown, list);
        let lines: Vec<String> = rows(all, every)
            .into_iter()
            .filter(|cells| {
                !in_view.contains(cells)
                    && cells
                        .iter()
                        .find(|cell| !cell.trim().is_empty())
                        .is_some_and(|name| crate::guard::names(goal, name))
            })
            .take(MOST)
            .map(|cells| {
                format!(
                    "row {} (not in view; a line can name it)",
                    quote(&cells.join(", "))
                )
            })
            .collect();
        if !lines.is_empty() {
            named.push((list, lines));
        }
    }
    named
}

/// Like `render_for`, with the lines of `named_rows`.
pub fn render_with(
    app: &str,
    nodes: &[Node],
    limits: &Limits,
    goal: &str,
    named: Vec<(usize, Vec<String>)>,
) -> String {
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
        unnamed: other_tabs(nodes, goal),
        named,
        lines: Vec::new(),
    };
    writer.children(0, 1);
    number_alike(&mut writer.lines);
    let terms = goal_terms(goal);
    let shown = main_part(nodes, std::mem::take(&mut writer.lines), &terms);
    let mut lines: Vec<(String, bool)> =
        shown.iter().map(|line| (line.text(), line.seen)).collect();
    if lines.iter().map(|(line, _)| tokens(line)).sum::<usize>() > limits.tokens {
        lines = shorten_runs(lines);
    }

    let head = format!(
        "app {} {} {}",
        quote(app),
        role_word(root),
        quote(root.name())
    );
    let shown = fitting(&lines, &terms, limits, tokens(&head));
    write_shown(head, &lines, &shown, limits.lines)
}

/// Leaves out what stands beside the main part of a page, when the page marks one: the lists of
/// links, the offers and the footer around it, which are many times what the page is about and
/// hold look-alikes of its buttons. A note says how many elements each gap holds. A line beside
/// the main part stays when it has the keyboard, or says a word of the goal that few such lines
/// say; a word that many of them say tells nothing. Each stays with the line before and after it.
fn main_part(nodes: &[Node], lines: Vec<Line>, terms: &[String]) -> Vec<Line> {
    /// As many lines beside the main part are not worth a note.
    const FEW: usize = 6;
    /// A word of the goal that more lines beside the main part say is a word of the site.
    const SAID_BY: usize = 3;
    let beside = super::page::beside_main(nodes);
    if !beside.iter().any(|beside| *beside) {
        return lines;
    }
    // A note belongs to the lines that it follows.
    let mut outside: Vec<bool> = Vec::with_capacity(lines.len());
    for line in &lines {
        let before = outside.last().copied().unwrap_or(false);
        outside.push(line.at.map_or(before, |at| beside[at]));
    }
    let texts: Vec<String> = lines
        .iter()
        .map(|line| line.text().to_lowercase())
        .collect();
    let said = |term: &String| {
        (0..lines.len())
            .filter(|&at| outside[at] && texts[at].contains(term.as_str()))
            .count()
    };
    let telling: Vec<&String> = terms
        .iter()
        .filter(|term| (1..=SAID_BY).contains(&said(term)))
        .collect();
    let mut stays: Vec<bool> = outside.iter().map(|outside| !outside).collect();
    for at in (0..lines.len()).filter(|&at| outside[at]) {
        let focused = lines[at].at.is_some_and(|node| nodes[node].focused);
        if focused || telling.iter().any(|term| texts[at].contains(term.as_str())) {
            (at.saturating_sub(1)..(at + 2).min(lines.len())).for_each(|near| stays[near] = true);
        }
    }
    if stays.iter().filter(|stays| !**stays).count() <= FEW {
        return lines;
    }
    let mut out: Vec<Line> = Vec::new();
    let mut at = 0;
    while at < lines.len() {
        if stays[at] {
            out.push(lines[at].clone());
            at += 1;
            continue;
        }
        let end = at + stays[at..].iter().take_while(|stays| !**stays).count();
        let depth = lines[at].depth;
        let seen = lines[at..end].iter().any(|line| line.seen);
        let note = format!(
            "… {} more elements beside the main part of the page (navigation, offers, footer); look \"text\" finds one",
            end - at
        );
        out.push(Line {
            seen,
            ..Line::note(depth, note)
        });
        at = end;
    }
    out
}

/// The share of the room that is left after the part in view which goes to what follows the
/// view. The rest goes to the window from its top: the search field and the way to the basket of
/// a page stand there.
const BELOW_SHARE: (usize, usize) = (3, 5);
/// The share of the room for lines out of view that say a word of the goal.
const GOAL_SHARE: (usize, usize) = (1, 4);

/// Which lines stay when not all fit. The part that a person sees without scrolling comes first.
/// Then come the lines out of view that say a word of the goal, each with the line before it and
/// the two after it. Then what follows the view, so that an outline after a scroll shows new
/// things, and then the window from its top.
fn fitting(lines: &[(String, bool)], terms: &[String], limits: &Limits, head: usize) -> Vec<bool> {
    let cost: Vec<usize> = lines.iter().map(|(line, _)| tokens(line)).collect();
    let mut shown = vec![false; lines.len()];
    if head + cost.iter().sum::<usize>() <= limits.tokens && lines.len() <= limits.lines {
        shown.fill(true);
        return shown;
    }
    // The tokens and the lines that are spent.
    let mut used = (head, 0usize);
    // Takes lines in the order given until one does not fit in this share of the room that is left.
    let take = |order: &mut dyn Iterator<Item = usize>,
                share: (usize, usize),
                shown: &mut Vec<bool>,
                used: &mut (usize, usize)| {
        let part = |left: usize| left * share.0 / share.1;
        let tokens = used.0 + part(limits.tokens.saturating_sub(used.0));
        let count = used.1 + part(limits.lines.saturating_sub(used.1));
        for index in order {
            if shown[index] {
                continue;
            }
            if used.1 >= count || used.0 + cost[index] > tokens {
                break;
            }
            used.0 += cost[index];
            used.1 += 1;
            shown[index] = true;
        }
    };
    take(
        &mut (0..lines.len()).filter(|&index| lines[index].1),
        (1, 1),
        &mut shown,
        &mut used,
    );
    let says = |index: usize| {
        let line = lines[index].0.to_lowercase();
        !lines[index].1 && terms.iter().any(|term| line.contains(term.as_str()))
    };
    let near_goal: Vec<usize> = (0..lines.len())
        .filter(|&index| says(index))
        .flat_map(|index| index.saturating_sub(1)..(index + 3).min(lines.len()))
        .collect();
    take(
        &mut near_goal.into_iter(),
        GOAL_SHARE,
        &mut shown,
        &mut used,
    );
    if let Some((_, last)) = view(lines) {
        take(
            &mut (last + 1..lines.len()),
            BELOW_SHARE,
            &mut shown,
            &mut used,
        );
    }
    take(&mut (0..lines.len()), (1, 1), &mut shown, &mut used);
    shown
}

/// The first and the last line of the part of the window that is in view. A page keeps a bar or
/// a banner on the screen that stands at its end or its start in the tree, far from the part
/// that scrolls: the view is the lines in view around the middle one, with no gap wider than
/// `VIEW_GAP` lines among them.
fn view(lines: &[(String, bool)]) -> Option<(usize, usize)> {
    const VIEW_GAP: usize = 40;
    let seen: Vec<usize> = (0..lines.len()).filter(|&index| lines[index].1).collect();
    let middle = seen.len().checked_sub(1)? / 2;
    let mut first = middle;
    while first > 0 && seen[first] - seen[first - 1] <= VIEW_GAP {
        first -= 1;
    }
    let mut last = middle;
    while last + 1 < seen.len() && seen[last + 1] - seen[last] <= VIEW_GAP {
        last += 1;
    }
    Some((seen[first], seen[last]))
}

/// The words of a goal that a line of the outline may say: quoted texts, words of four letters
/// or more, numbers of three digits or more, and each pair of neighbours in a run of Chinese,
/// Japanese or Korean characters. Words that goals use for any app are left out.
pub fn goal_terms(goal: &str) -> Vec<String> {
    const COMMON: &[&str] = &[
        "this", "that", "with", "from", "then", "into", "form", "page", "window", "have", "what",
        "which", "does", "many", "much", "there", "their", "open", "click", "make", "show", "tell",
        "please", "should", "when", "where", "after", "before", "under", "them", "your",
    ];
    let lower = goal.to_lowercase();
    let mut terms: Vec<String> = Vec::new();
    let mut add = |term: &str| {
        if !term.is_empty() && !terms.iter().any(|known| known == term) {
            terms.push(term.to_owned());
        }
    };
    let wide = |c: char| matches!(c, '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}' | '\u{ac00}'..='\u{d7af}');
    let mut word = String::new();
    let mut run: Vec<char> = Vec::new();
    for c in lower.chars().chain([' ']) {
        if wide(c) {
            run.push(c);
        } else {
            for pair in run.windows(2) {
                add(&pair.iter().collect::<String>());
            }
            run.clear();
        }
        if c.is_alphanumeric() && !wide(c) || matches!(c, '.' | '-' | '_' | '@') && !word.is_empty()
        {
            word.push(c);
            continue;
        }
        let whole = word.trim_end_matches(['.', '-', '_', '@']);
        let digits = whole.chars().all(|c| c.is_ascii_digit());
        let long = whole.chars().count() >= if digits { 3 } else { 4 };
        if long && !COMMON.contains(&whole) {
            add(whole);
        }
        word.clear();
    }
    terms
}

/// Writes the lines that stay, and a note in each place where lines were left out: how many,
/// and whether they are above or below the part in view.
fn write_shown(head: String, lines: &[(String, bool)], shown: &[bool], most: usize) -> String {
    let mut out = head;
    let view = view(lines);
    let count = shown.iter().filter(|shown| **shown).count();
    let mut at = 0;
    while at < lines.len() {
        if shown[at] {
            out.push('\n');
            out.push_str(&lines[at].0);
            at += 1;
            continue;
        }
        let end = at + shown[at..].iter().take_while(|shown| !**shown).count();
        let out_of_view = lines[at..end].iter().any(|(_, seen)| !seen) && count < most;
        let place = match view {
            _ if !out_of_view => " not shown",
            Some((first, _)) if end <= first => " above; scroll up, then look, to see them",
            Some((_, last)) if at > last => " below; scroll down, then look, to see them",
            _ => " not shown; scroll, then look, to see them",
        };
        out.push_str(&format!("\n … {} more elements{place}", end - at));
        if out_of_view {
            out.push_str(", or find one with look \"a text of it\"");
        }
        at = end;
    }
    out
}

/// The parts of a window that show a text, for a line that asks where it is: each line that says
/// the text, under the lines that it stands in, with what follows it. `None` when no line says it.
pub fn render_about(app: &str, nodes: &[Node], limits: &Limits, text: &str) -> Option<String> {
    /// The lines around a line that says the text.
    const BEFORE: usize = 2;
    const AFTER: usize = 8;
    let root = nodes.first()?;
    let shared = nodes
        .iter()
        .map(|node| {
            !node.id.is_empty() && nodes.iter().filter(|other| other.id == node.id).count() > 1
        })
        .collect();
    let mut writer = Writer {
        nodes,
        shared,
        unnamed: vec![false; nodes.len()],
        named: Vec::new(),
        lines: Vec::new(),
    };
    writer.children(0, 1);
    number_alike(&mut writer.lines);
    let lines: Vec<(usize, String)> = writer
        .lines
        .iter()
        .map(|line| (line.depth, line.text()))
        .collect();
    let wanted = text.trim().to_lowercase();
    let hits: Vec<usize> = (0..lines.len())
        .filter(|&index| !wanted.is_empty() && lines[index].1.to_lowercase().contains(&wanted))
        .collect();
    if hits.is_empty() {
        return None;
    }
    // On a page with a main part, what the main part shows of the text is what was asked
    // for: the look-alikes beside it are counted.
    let beside = super::page::beside_main(nodes);
    let inside: Vec<usize> = hits
        .iter()
        .copied()
        .filter(|&hit| !writer.lines[hit].at.is_some_and(|at| beside[at]))
        .collect();
    let elsewhere = if inside.is_empty() {
        0
    } else {
        hits.len() - inside.len()
    };
    let hits = if elsewhere > 0 { inside } else { hits };
    let left_out =
        |index: usize| elsewhere > 0 && writer.lines[index].at.is_some_and(|at| beside[at]);
    // A field of one line holds what was typed into it, by a line of the script as well: when
    // only such fields say the text, the window says nothing of it, and what it shows instead
    // is the answer. The window is then shown whole.
    let typed = |hit: usize| {
        writer.lines[hit].at.is_some_and(|at| {
            let in_row = std::iter::successors(nodes[at].parent, |&up| nodes[up].parent)
                .any(|up| matches!(nodes[up].role.as_str(), "AXRow" | "AXCell"));
            matches!(nodes[at].role.as_str(), "AXTextField" | "AXComboBox")
                && !in_row
                && !nodes[at].name().to_lowercase().contains(&wanted)
        })
    };
    let only_typed = hits.iter().all(|&hit| typed(hit));
    let mut keep = vec![only_typed; lines.len()];
    for &hit in &hits {
        for near in (hit.saturating_sub(BEFORE)..(hit + AFTER + 1).min(lines.len()))
            .filter(|&near| !left_out(near))
        {
            keep[near] = true;
        }
        // The lines that the hit stands in: the nearest line before it at each smaller depth.
        let mut depth = lines[hit].0;
        for above in (0..hit).rev() {
            if lines[above].0 < depth {
                depth = lines[above].0;
                keep[above] = true;
            }
        }
    }
    let head = match only_typed {
        true => format!(
            "app {} {} {}: only a field holds {}, as it was typed there, and nothing else shows it. The window as it is:",
            quote(app),
            role_word(root),
            quote(root.name()),
            quote(text.trim())
        ),
        false => format!(
            "app {} {} {}: {} lines show {}",
            quote(app),
            role_word(root),
            quote(root.name()),
            hits.len(),
            quote(text.trim())
        ),
    };
    let mut out = head;
    let mut spent = tokens(&out);
    let mut gap = false;
    for (index, (_, line)) in lines.iter().enumerate() {
        if !keep[index] {
            gap = true;
            continue;
        }
        spent += tokens(line) + 1;
        if spent > limits.tokens {
            out.push_str("\n … more places show it: look with more of the text");
            break;
        }
        if gap {
            out.push_str("\n …");
            gap = false;
        }
        out.push('\n');
        out.push_str(line);
    }
    if elsewhere > 0 {
        out.push_str(&format!("\n … {elsewhere} more lines beside the main part of the page say it (navigation, offers, footer): they are not shown"));
    }
    Some(out)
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

/// What the rows of a sidebar are: a model that wants to rename or delete a folder clicks the
/// row that it sees first, and a row of the sidebar only opens the folder.
const SIDEBAR_NOTE: &str = "a click on a row here only opens that place; to rename, move or delete the thing, use its row in the other list";

/// One line about one element, for a list of candidates.
pub fn describe(nodes: &[Node], index: usize) -> String {
    let node = &nodes[index];
    // A row is told from the next by all that it shows: its texts, and what its fields hold.
    let shown = |node: &Node| {
        matches!(node.role.as_str(), "AXStaticText" | "AXTextField")
            .then(|| node.value_text())
            .flatten()
            .filter(|text| !node.is_secure() && !text.trim().is_empty())
    };
    let cells: Vec<String> = if node.is("AXRow") {
        nodes[index + 1..node.end.max(index + 1)]
            .iter()
            .filter_map(shown)
            .collect()
    } else {
        Vec::new()
    };
    let text = if cells.is_empty() {
        inner_text(nodes, index, " ")
    } else {
        cells.join(", ")
    };
    let name = if node.name().is_empty() {
        node.value_text().unwrap_or(text)
    } else {
        node.name().to_owned()
    };
    let mut line = format!("{} {}", role_word(node), quote(&name));
    // Fields of one column have one name: what each holds tells them apart.
    if let Some(value) = node.value_text().filter(|value| {
        node.takes_text() && !node.is_secure() && !value.is_empty() && *value != name
    }) {
        line.push_str(&format!(" = {}", quote(&value)));
    }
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

/// The dialog of a page, or the sheet, that asks a question: it is on the screen, it has a button
/// that can be pressed, and it has no more controls than a question needs. A panel with a form
/// or a list in it is not one. The last such dialog is the one on top.
pub fn question(nodes: &[Node]) -> Option<usize> {
    const MOST_CONTROLS: usize = 6;
    let is_dialog = |node: &Node| {
        node.is("AXSheet")
            || matches!(
                node.subrole.as_str(),
                "AXApplicationDialog" | "AXApplicationAlertDialog"
            )
    };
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
    let is_control = |node: &Node| {
        matches!(
            node.role.as_str(),
            "AXButton"
                | "AXLink"
                | "AXCheckBox"
                | "AXRadioButton"
                | "AXPopUpButton"
                | "AXTextField"
                | "AXTextArea"
                | "AXComboBox"
                | "AXSlider"
                | "AXMenuButton"
        )
    };
    (1..nodes.len()).rev().find(|&index| {
        let inside = &nodes[index + 1..nodes[index].end];
        let buttons = inside
            .iter()
            .filter(|node| node.is("AXButton") && node.enabled && node.on_screen)
            .count();
        is_dialog(&nodes[index])
            && in_page(index)
            && buttons > 0
            && inside.iter().filter(|node| is_control(node)).count() <= MOST_CONTROLS
    })
}

/// A short outline of one part of a window: its own line, then its texts and controls.
pub fn part(nodes: &[Node], index: usize) -> String {
    const MOST_LINES: usize = 14;
    let mut lines = vec![format!(
        "{} {}",
        role_word(&nodes[index]),
        quote(nodes[index].name())
    )];
    let mut at = index + 1;
    while at < nodes[index].end && lines.len() < MOST_LINES {
        let node = &nodes[at];
        let leaf = node.end == at + 1;
        let named =
            !node.name().is_empty() || node.value_text().is_some_and(|value| !value.is_empty());
        if named && (leaf || !matches!(node.role.as_str(), "AXGroup" | "AXScrollArea" | "AXList")) {
            let name = if node.name().is_empty() {
                node.value_text().unwrap_or_default()
            } else {
                node.name().to_owned()
            };
            let off = if node.enabled { "" } else { " [disabled]" };
            lines.push(format!(" {} {}{off}", role_word(node), quote(&name)));
            at = node.end;
        } else {
            at += 1;
        }
    }
    lines.join("\n")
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
                "scroll, then look, to see them"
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

    /// The text of a row of a table whose cells are texts and plain fields: what the cells show,
    /// in one line. A table of files or of records has such rows, and a line for every cell of
    /// every row would leave room for little else. A field with a name of its own, or with the
    /// keyboard, keeps its line.
    fn row_of_cells(&self, index: usize) -> Option<String> {
        let nodes = self.nodes;
        // Only under the titles of the columns can a line name one cell of such a row.
        let titled = nodes[index]
            .parent
            .is_some_and(|table| nodes[table].columns.iter().any(|title| !title.is_empty()));
        if !nodes[index].is("AXRow") || !titled {
            return None;
        }
        let mut texts = Vec::new();
        let mut fields = 0;
        for at in index + 1..nodes[index].end {
            let node = &nodes[at];
            match node.role.as_str() {
                "AXStaticText" => {
                    texts.extend(node.value_text().filter(|text| !text.trim().is_empty()))
                }
                "AXTextField"
                    if node.title.is_empty()
                        && node.description.is_empty()
                        && !node.focused
                        && !node.is_secure()
                        && node.end == at + 1 =>
                {
                    fields += 1;
                    texts.extend(node.value_text().filter(|text| !text.trim().is_empty()));
                }
                "AXImage" | "AXCell" => {}
                "AXGroup" | "AXUnknown" if node.name().is_empty() => {}
                _ => return None,
            }
        }
        (fields > 0 && !texts.is_empty()).then(|| texts.join(", "))
    }

    /// The note that heads the rows of a table whose rows are written as one line each: the
    /// titles of the columns, by which a line names one cell of a row.
    fn columns_note(&self, index: usize) -> Option<String> {
        let table = &self.nodes[index];
        let titles: Vec<String> = table
            .columns
            .iter()
            .filter(|title| !title.is_empty())
            .map(|title| quote(title))
            .collect();
        let first = self
            .child_indices(index)
            .into_iter()
            .find(|&child| self.nodes[child].is("AXRow"))?;
        let example = table.columns.iter().find(|title| !title.is_empty())?;
        // Rows of texts alone are read and not changed: the titles say what each text of a row is.
        if self.row_of_cells(first).is_none() {
            return (titles.len() > 1 && self.only_text(first))
                .then(|| format!("columns {}", titles.join(" ")));
        }
        Some(format!(
            "columns {}; to change a cell: type field {} in \"a text of its row\" \"new text\"",
            titles.join(" "),
            quote(example)
        ))
    }

    fn children(&mut self, index: usize, depth: usize) {
        if let Some(note) = self.columns_note(index) {
            self.lines.push(Line::note(depth, note));
        }
        if self.nodes[index].label == super::tree::SIDEBAR
            && self.nodes[index].title.is_empty()
            && self.nodes[index].description.is_empty()
        {
            self.lines.push(Line::note(depth, SIDEBAR_NOTE.into()));
        }
        if let Some(note) = self.nodes[index].drawn.filter(|_| index == 0) {
            self.lines.push(Line::note(depth, note.into()));
        }
        let mut others = 0;
        for child in self.child_indices(index) {
            if self.unnamed[child] {
                others += 1;
                continue;
            }
            if others > 0 && self.nodes[child].subrole != "AXTabButton" {
                self.lines
                    .push(Line::note(depth, format!("… {others} more tabs")));
                others = 0;
            }
            self.element(child, depth);
        }
        if others > 0 {
            self.lines
                .push(Line::note(depth, format!("… {others} more tabs")));
        }
        let hidden = self.nodes[index].hidden_rows;
        if hidden > 0 {
            self.lines.push(Line::note(
                depth,
                format!(
                    "… {hidden} more rows: name one by its text to use it, or scroll to see them"
                ),
            ));
            let named = self
                .named
                .iter()
                .find(|(list, _)| *list == index)
                .map(|(_, lines)| lines.clone())
                .unwrap_or_default();
            self.lines
                .extend(named.into_iter().map(|line| Line::note(depth, line)));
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

    /// Whether the element is one of the two buttons of a counter that a page built from a
    /// number and two buttons: the line of the counter stands for them.
    fn steps_counter(&self, index: usize) -> bool {
        let nodes = self.nodes;
        let node = &nodes[index];
        if !matches!(node.role.as_str(), "AXButton" | "AXGroup" | "AXStaticText") {
            return false;
        }
        let counts = |counter: usize| {
            counter < nodes.len()
                && nodes[counter].parent == node.parent
                && !nodes[counter].takes_text()
                && !nodes[counter].is("AXButton")
                && super::page::counter_buttons(nodes, counter)
                    .is_some_and(|(less, more)| less == index || more == index)
        };
        let before = (1..index)
            .rev()
            .take(8)
            .find(|&at| nodes[at].end == index && nodes[at].parent == node.parent);
        (counts(node.end) || before.is_some_and(counts))
            && nodes[..index].iter().any(|before| before.is("AXWebArea"))
    }

    fn element(&mut self, index: usize, depth: usize) {
        let nodes = self.nodes;
        let node = &nodes[index];
        if self.steps_counter(index) {
            return;
        }
        match node.role.as_str() {
            "AXMenu" => return self.children(index, depth),
            super::picture::PANE => {
                self.line(index, depth, node.name(), None);
                return self.children(index, depth + 1);
            }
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
                } else if let Some(text) = self.row_of_cells(index) {
                    self.line(index, depth, &text, None);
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
                | "AXDateTimeArea"
                | "AXColorWell"
                | "AXLevelIndicator"
                | "AXDateField"
        );
        // A stepper beside a field is the same control for a person: the field's line tells its range.
        if node.is("AXIncrementor")
            && node.name().is_empty()
            && index > 1
            && (1..index)
                .rev()
                .take(2)
                .any(|field| stepper_beside(nodes, field) == Some(index))
        {
            return;
        }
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
            } else if let Some(place) =
                super::page::picture_button(nodes, index).or_else(|| self.picture_button(index))
            {
                self.line(index, depth, "", None);
                if let Some(line) = self.lines.last_mut() {
                    line.control = false;
                    line.rest
                        .insert_str(0, &format!(" #{place} (shows a picture, has no name)"));
                }
            }
            // The items of a menu that is open, and what a popover that hangs on the control shows.
            for child in self
                .child_indices(index)
                .into_iter()
                .filter(|&child| nodes[child].is("AXMenu") || nodes[child].is("AXPopover"))
            {
                self.children(child, depth + 1);
            }
            return;
        }
        // A term of a page's list of terms and its definition are one line: the name and the value.
        let defined = |term: usize| {
            Some(nodes[term].end).filter(|&next| {
                next < nodes.len()
                    && nodes[term].subrole == "AXTerm"
                    && nodes[next].subrole == "AXDefinition"
                    && self.only_text(next)
            })
        };
        if let Some(definition) = defined(index).filter(|_| self.only_text(index)) {
            let name = if node.name().is_empty() {
                inner_text(nodes, index, " ")
            } else {
                node.name().to_owned()
            };
            return self.line(
                index,
                depth,
                &name,
                Some(inner_text(nodes, definition, " ")),
            );
        }
        if node.subrole == "AXDefinition"
            && (1..index)
                .rev()
                .find(|&before| nodes[before].end == index && nodes[before].parent == node.parent)
                .is_some_and(|term| self.only_text(term) && defined(term).is_some())
        {
            return;
        }
        if node.name().is_empty() {
            return self.children(index, depth);
        }
        let name = node.name().to_owned();
        let text = inner_text(nodes, index, " ");
        // A control that an app draws itself may tell its name and its value and no more.
        if node.end == index + 1
            && let Some(value) = node
                .value_text()
                .filter(|value| !value.is_empty() && *value != name)
        {
            return self.line(index, depth, &name, Some(value));
        }
        if !text.is_empty() && self.only_text(index) && !node.is("AXWindow") {
            self.line(index, depth, &name, Some(text));
        } else {
            self.line(index, depth, &name, None);
            self.children(index, depth + 1);
        }
    }

    /// The place among the buttons of a button of an app that tells nothing of itself: one
    /// that shows a picture and has no name, as in a row of tools. A person sees it, and it may
    /// be the only control for a command. The parts of other controls, such as the arrows of a
    /// scroll bar and the buttons of a window's title bar, are not such buttons.
    fn picture_button(&self, index: usize) -> Option<usize> {
        let nodes = self.nodes;
        let node = &nodes[index];
        let own = node.is("AXButton")
            && node.subrole.is_empty()
            && node.on_screen
            && super::select::in_app(nodes, index);
        let part_of = |role: &str| {
            matches!(
                role,
                "AXScrollBar"
                    | "AXTextField"
                    | "AXComboBox"
                    | "AXIncrementor"
                    | "AXRow"
                    | "AXCell"
                    | "AXMenuBar"
                    | "AXTabGroup"
            )
        };
        let inside = std::iter::successors(node.parent, |&at| nodes[at].parent)
            .any(|at| part_of(&nodes[at].role));
        if !own || inside {
            return None;
        }
        super::select::place_in_kind(nodes, index)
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
        next.is_some_and(|next| {
            takes_caption(next) && caption_name(next.name()) == caption_name(text)
        })
    }

    fn line(&mut self, index: usize, depth: usize, name: &str, value: Option<String>) {
        let node = &self.nodes[index];
        let mut rest = String::new();
        if let Some(value) = value {
            rest.push_str(&format!(" = {}", quote(&value)));
        }
        let range = node.range.or_else(|| {
            stepper_beside(self.nodes, index).and_then(|stepper| self.nodes[stepper].range)
        });
        if let Some((least, most)) = range {
            rest.push_str(&format!(
                " from {} to {}",
                super::tree::plain(least),
                super::tree::plain(most)
            ));
        }
        if node.holds_items {
            rest.push_str(" (a list: type every item, with commas between)");
        }
        // A counter that a page built from a number and two buttons is set as a field is.
        if !node.takes_text()
            && !node.is("AXButton")
            && super::page::counter_buttons(self.nodes, index).is_some()
            && self.nodes[..index]
                .iter()
                .any(|before| before.is("AXWebArea"))
        {
            rest.push_str(" (type sets it to a number)");
        }
        // The date field of a page: its parts are steppers in the order of the person's country.
        if node.is("AXDateField") {
            rest.push_str(" (a date: type it whole, as 2026-07-25)");
        }
        // The popup of a page shows the option that is chosen and no other, until its menu is
        // open on the screen. It is set without that.
        let closed = node.is("AXPopUpButton")
            && node.options.is_empty()
            && node.end == index + 2
            && self.nodes[index + 1].is("AXMenuItem");
        if closed
            && self.nodes[..index]
                .iter()
                .any(|before| before.is("AXWebArea"))
        {
            rest.push_str(" (type sets it to another option, by the name of the option)");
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
        if super::picture::at_right(self.nodes, index) {
            rest.push_str(crate::runner::AT_THE_RIGHT);
        }
        if super::picture::is_small(node) {
            rest.push_str(crate::runner::SMALL_PRINT);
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
            at: Some(index),
        });
    }
}

/// One window of an app, as the line that lists the app's windows names it.
#[derive(Clone, Debug, Default)]
pub struct Pane {
    pub title: String,
    pub frame: CGRect,
    pub minimized: bool,
    /// The window that the outline shows and that lines act on.
    pub front: bool,
}

/// The line that lists the windows of an app that has several: where each is, how large, and
/// which are minimised. The outline shows one window only, and a goal may ask about the others.
pub fn panes(panes: &[Pane]) -> Option<String> {
    if panes.len() < 2 {
        return None;
    }
    let shown: Vec<String> = panes
        .iter()
        .take(MOST_PANES)
        .map(|pane| {
            let frame = pane.frame;
            let mut text = quote(&pane.title);
            if pane.minimized {
                text.push_str(" [minimized]");
            } else {
                let number = |value: f64| super::tree::plain(value.round());
                text.push_str(&format!(
                    " at {} {} size {} {}",
                    number(frame.origin.x),
                    number(frame.origin.y),
                    number(frame.size.width),
                    number(frame.size.height)
                ));
            }
            if pane.front {
                text.push_str(" [shown above]");
            }
            text
        })
        .collect();
    let more = if panes.len() > shown.len() {
        format!("; and {} more", panes.len() - shown.len())
    } else {
        String::new()
    };
    Some(format!(
        "windows ({}): {}{more}",
        panes.len(),
        shown.join("; ")
    ))
}

/// The most windows that the line of windows names.
const MOST_PANES: usize = 12;

/// The window that a title names, among the titles of an app's windows: the whole title, else
/// the one title that starts with the words, else the one that holds them.
pub fn pane_named(titles: &[String], wanted: &str) -> Option<usize> {
    let fold = |text: &str| text.trim().to_lowercase();
    let wanted = fold(wanted);
    if wanted.is_empty() {
        return None;
    }
    let only = |test: &dyn Fn(&str) -> bool| {
        let mut fits = titles
            .iter()
            .enumerate()
            .filter(|(_, title)| test(&fold(title)));
        fits.next()
            .filter(|_| fits.next().is_none())
            .map(|(at, _)| at)
    };
    titles
        .iter()
        .position(|title| fold(title) == wanted)
        .or_else(|| only(&|title| title.starts_with(&wanted)))
        .or_else(|| only(&|title| title.contains(&wanted)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::macos::tree::Value;

    #[test]
    fn a_row_of_texts_and_fields_is_one_line_under_the_titles_of_its_columns() {
        let field = |label: &str, value: &str, end: usize, parent: usize| Node {
            label: label.into(),
            value: Some(Value::Text(value.into())),
            ..node("AXTextField", end, Some(parent))
        };
        let mut nodes = vec![
            Node {
                title: "Form".into(),
                ..node("AXWindow", 14, None)
            },
            Node {
                columns: vec!["Item".into(), "Qty".into()],
                ..node("AXTable", 13, Some(0))
            },
            node("AXRow", 7, Some(1)),
            node("AXCell", 5, Some(2)),
            field("Item", "Paper", 5, 3),
            node("AXCell", 7, Some(2)),
            field("Qty", "3", 7, 5),
            Node {
                selected: true,
                ..node("AXRow", 12, Some(1))
            },
            node("AXCell", 10, Some(7)),
            field("Item", "Pens", 10, 8),
            node("AXCell", 12, Some(7)),
            text_node("10", 12, 10),
            node("AXRow", 13, Some(1)),
            Node {
                title: "Save".into(),
                ..node("AXButton", 14, Some(0))
            },
        ];
        nodes[12].end = 13;
        let wanted = "app \"DiveDesk\" window \"Form\"\n columns \"Item\" \"Qty\"; to change a cell: type field \"Item\" in \"a text of its row\" \"new text\"\n row \"Paper, 3\"\n row \"Pens, 10\" [selected]\n button \"Save\"";
        assert_eq!(
            render(
                "DiveDesk",
                &nodes,
                &Limits {
                    tokens: 500,
                    lines: 50
                }
            ),
            wanted
        );
        // A failed line that lists such rows, or their fields, tells them apart the same way.
        assert_eq!(describe(&nodes, 7), "row \"Pens, 10\"");
        assert_eq!(describe(&nodes, 4), "field \"Item\" = \"Paper\"");
        // A field with the keyboard keeps its line, so that the model sees where it is.
        nodes[6].focused = true;
        let shown = render(
            "DiveDesk",
            &nodes,
            &Limits {
                tokens: 500,
                lines: 50,
            },
        );
        assert!(shown.contains("field \"Qty\" = \"3\" [focused]"), "{shown}");
    }

    #[test]
    fn a_table_of_texts_shows_the_titles_of_its_columns_over_its_rows() {
        let nodes = vec![
            Node {
                title: "Payments".into(),
                ..node("AXWindow", 7, None)
            },
            Node {
                description: "Bills".into(),
                columns: vec!["Payee".into(), "Amount".into()],
                ..node("AXTable", 7, Some(0))
            },
            node("AXRow", 7, Some(1)),
            node("AXCell", 5, Some(2)),
            text_node("Water Works", 5, 3),
            node("AXCell", 7, Some(2)),
            text_node("41.20", 7, 5),
        ];
        let shown = render(
            "DiveDesk",
            &nodes,
            &Limits {
                tokens: 500,
                lines: 50,
            },
        );
        assert_eq!(
            shown,
            "app \"DiveDesk\" window \"Payments\"\n list \"Bills\"\n  columns \"Payee\" \"Amount\"\n  row \"Water Works, 41.20\""
        );
    }

    #[test]
    fn a_row_out_of_view_that_the_goal_names_is_shown_after_the_cut() {
        let table = |rows: &[&str], hidden: usize| {
            let mut nodes = vec![
                Node {
                    title: "Files".into(),
                    ..node("AXWindow", 0, None)
                },
                Node {
                    description: "Files".into(),
                    hidden_rows: hidden,
                    ..node("AXTable", 0, Some(0))
                },
            ];
            for name in rows {
                let row = nodes.len();
                nodes.push(node("AXRow", row + 3, Some(1)));
                nodes.push(text_node(name, row + 2, row));
                nodes.push(text_node("Folder", row + 3, row));
            }
            let end = nodes.len();
            nodes[0].end = end;
            nodes[1].end = end;
            nodes
        };
        let (shown, all) = (
            table(&["Archive", "budget.csv"], 2),
            table(&["Archive", "budget.csv", "Photos", "Reports"], 0),
        );
        let named = named_rows(
            &shown,
            &all,
            "Rename the folder Photos to plans 86, and look at Archive",
        );
        assert_eq!(
            named,
            vec![(
                1,
                vec!["row \"Photos, Folder\" (not in view; a line can name it)".to_owned()]
            )]
        );
        let text = render_with(
            "DiveDesk",
            &shown,
            &Limits {
                tokens: 500,
                lines: 50,
            },
            "",
            named,
        );
        assert!(text.ends_with("more rows: name one by its text to use it, or scroll to see them\n  row \"Photos, Folder\" (not in view; a line can name it)"), "{text}");
        assert!(named_rows(&shown, &all, "Count the folders").is_empty());
        // The copy with every row is made only when a row beside the cut list has the name.
        let mut beside = shown.clone();
        let at = beside.len();
        beside.push(node("AXOutline", at + 3, Some(0)));
        beside.push(node("AXRow", at + 3, Some(at)));
        beside.push(text_node("Photos", at + 3, at + 1));
        beside[0].end = at + 3;
        assert!(names_a_row_beside_a_cut_list(
            &beside,
            "Rename the folder Photos to plans 86"
        ));
        assert!(!names_a_row_beside_a_cut_list(
            &beside,
            "Rename the folder Archive to plans 86"
        ));
        assert!(!names_a_row_beside_a_cut_list(
            &shown,
            "Rename the folder Photos to plans 86"
        ));
    }

    #[test]
    fn the_rows_of_a_sidebar_are_said_to_open_places() {
        let nodes = vec![
            Node {
                title: "Files".into(),
                ..node("AXWindow", 4, None)
            },
            Node {
                label: crate::macos::tree::SIDEBAR.into(),
                ..node("AXOutline", 4, Some(0))
            },
            node("AXRow", 4, Some(1)),
            text_node("Photos", 4, 2),
        ];
        let shown = render(
            "DiveDesk",
            &nodes,
            &Limits {
                tokens: 500,
                lines: 50,
            },
        );
        assert_eq!(
            shown,
            format!(
                "app \"DiveDesk\" window \"Files\"\n list \"sidebar\"\n  {SIDEBAR_NOTE}\n  row \"Photos\""
            )
        );
    }

    #[test]
    fn a_button_that_shows_only_a_picture_has_a_line_with_the_number_that_presses_it() {
        let named = |title: &str, end: usize| Node {
            title: title.into(),
            ..node("AXButton", end, Some(0))
        };
        let nodes = vec![
            Node {
                title: "Files".into(),
                ..node("AXWindow", 9, None)
            },
            node("AXButton", 2, Some(0)),
            named("Rename", 3),
            Node {
                title: "Tags".into(),
                ..node("AXMenuButton", 4, Some(0))
            },
            node("AXButton", 5, Some(0)),
            named("Delete", 6),
            node("AXScrollBar", 8, Some(0)),
            Node {
                subrole: "AXIncrementArrow".into(),
                ..node("AXButton", 8, Some(6))
            },
            Node {
                subrole: "AXCloseButton".into(),
                ..node("AXButton", 9, Some(0))
            },
        ];
        let shown = render(
            "DiveDesk",
            &nodes,
            &Limits {
                tokens: 500,
                lines: 50,
            },
        );
        let wanted = "app \"DiveDesk\" window \"Files\"\n button #1 (shows a picture, has no name)\n button \"Rename\"\n menu \"Tags\"\n button #4 (shows a picture, has no name)\n button \"Delete\"";
        assert_eq!(shown, wanted);
        // The number is the one that a line with the kind alone counts.
        let line = |place| crate::script::Selector {
            role: Some("button".into()),
            name: String::new(),
            index: Some(place),
            within: None,
            at: None,
        };
        assert!(matches!(
            crate::macos::select::find(&nodes, &line(4), crate::macos::select::Purpose::Click),
            crate::macos::select::Found::One { index: 4, .. }
        ));
        assert!(matches!(
            crate::macos::select::find(&nodes, &line(1), crate::macos::select::Purpose::Click),
            crate::macos::select::Found::One { index: 1, .. }
        ));
    }

    fn page(rows: usize, seen: std::ops::Range<usize>) -> Vec<Node> {
        // Links and buttons take turns, as the cards of a shop do: no long run of one kind.
        let mut nodes = vec![Node {
            title: "Shop".into(),
            ..node("AXWindow", rows + 2, None)
        }];
        nodes.push(Node {
            title: "Search".into(),
            on_screen: seen.start == 0,
            ..node("AXTextField", 2, Some(0))
        });
        for row in 0..rows {
            let words = if row == 70 {
                "Walnut desk lamp".to_owned()
            } else {
                format!("Product number {row}")
            };
            let role = if row % 2 == 0 { "AXLink" } else { "AXButton" };
            nodes.push(Node {
                title: words,
                on_screen: seen.contains(&row),
                ..node(role, row + 3, Some(0))
            });
        }
        nodes
    }

    #[test]
    fn a_long_page_shows_the_view_then_what_follows_it_then_its_top() {
        let limits = Limits {
            tokens: 260,
            lines: 400,
        };
        let shown = render_for("Browser", &page(100, 40..46), &limits, "");
        // The part in view, and more of what follows it than of the top of the page.
        for row in 40..46 {
            assert!(
                shown.contains(&format!("\"Product number {row}\"")),
                "{shown}"
            );
        }
        assert!(shown.contains("field \"Search\""), "{shown}");
        assert!(
            shown.contains("\"Product number 50\"") && !shown.contains("\"Product number 30\""),
            "{shown}"
        );
        assert!(shown.contains("more elements above; scroll up, then look, to see them, or find one with look \"a text of it\""), "{shown}");
        assert!(shown.ends_with("more elements below; scroll down, then look, to see them, or find one with look \"a text of it\""), "{shown}");
        // A banner that stays on the screen at the end of the page is not the end of the view.
        let mut with_banner = page(100, 40..46);
        with_banner[0].end += 1;
        with_banner.push(Node {
            title: "Accept all".into(),
            ..node("AXButton", 103, Some(0))
        });
        let shown = render_for("Browser", &with_banner, &limits, "");
        assert!(
            shown.contains("\"Product number 50\"")
                && shown.contains("more elements below; scroll down")
                && shown.ends_with("button \"Accept all\""),
            "{shown}"
        );
        // What the goal names is shown where it is, although it is far from the view.
        let shown = render_for(
            "Browser",
            &page(100, 40..46),
            &limits,
            "Put the walnut lamp in the basket",
        );
        assert!(
            shown.contains("link \"Walnut desk lamp\"") && shown.contains("\"Product number 71\""),
            "{shown}"
        );
        // A page that fits is shown whole, with no note.
        let whole = render_for(
            "Browser",
            &page(100, 40..46),
            &Limits {
                tokens: 3000,
                lines: 400,
            },
            "",
        );
        assert!(
            !whole.contains("more elements") && whole.lines().count() == 102,
            "{whole}"
        );
    }

    #[test]
    fn the_words_of_a_goal_that_a_line_may_say() {
        assert_eq!(
            goal_terms("Set the quantity of Paper to 77, then save the form."),
            ["quantity", "paper", "save"]
        );
        assert_eq!(
            goal_terms("把 notes.md 移到归档"),
            ["notes.md", "移到", "到归", "归档"]
        );
        assert_eq!(
            goal_terms("Pay invoice 2041 to anna@example.com"),
            ["invoice", "2041", "anna@example.com"]
        );
    }

    #[test]
    fn a_look_for_a_text_shows_the_places_that_say_it() {
        let nodes = page(100, 0..6);
        let limits = Limits {
            tokens: 400,
            lines: 400,
        };
        let found = render_about("Browser", &nodes, &limits, "walnut").unwrap();
        assert!(found.starts_with("app \"Browser\" window \"Shop\": 1 lines show \"walnut\"\n …\n link \"Product number 68\""), "{found}");
        assert!(
            found.contains("link \"Walnut desk lamp\"")
                && found.contains("\"Product number 78\"")
                && !found.contains("\"Product number 79\""),
            "{found}"
        );
        assert_eq!(render_about("Browser", &nodes, &limits, "oak"), None);
    }

    #[test]
    fn a_look_for_a_text_that_only_a_field_holds_shows_the_window_whole() {
        // A window with a search field, a list of twelve files and a count.
        let mut nodes = vec![Node {
            title: "Files".into(),
            end: 28,
            ..node("AXWindow", 0, None)
        }];
        nodes.push(Node {
            title: "Search".into(),
            value: Some(Value::Text("tmp-".into())),
            ..node("AXTextField", 2, Some(0))
        });
        nodes.push(Node {
            title: "Files".into(),
            ..node("AXTable", 27, Some(0))
        });
        for row in 0..12 {
            let at = nodes.len();
            nodes.push(node("AXRow", at + 2, Some(2)));
            nodes.push(Node {
                value: Some(Value::Text(format!("report-{row}.txt"))),
                ..node("AXTextField", at + 2, Some(at))
            });
        }
        nodes.push(Node {
            value: Some(Value::Text("12 items".into())),
            ..node("AXStaticText", 28, Some(0))
        });
        let limits = Limits {
            tokens: 800,
            lines: 400,
        };
        let found = render_about("Desk", &nodes, &limits, "tmp-").unwrap();
        assert!(
            found.starts_with(
                "app \"Desk\" window \"Files\": only a field holds \"tmp-\", as it was typed there"
            ),
            "{found}"
        );
        assert!(
            found.contains("report-11.txt") && found.contains("12 items") && !found.contains(" …"),
            "{found}"
        );
        // A row that says the text is a place that shows it: the look stays about that place.
        let found = render_about("Desk", &nodes, &limits, "report-0").unwrap();
        assert!(
            found.contains("1 lines show \"report-0\"") && !found.contains("12 items"),
            "{found}"
        );
    }

    #[test]
    fn a_look_for_a_text_on_a_page_shows_the_main_part_and_counts_the_places_beside_it() {
        let nodes = crate::macos::page::tests::shop();
        let limits = Limits {
            tokens: 400,
            lines: 400,
        };
        let found = render_about("Browser", &nodes, &limits, "next").unwrap();
        assert!(
            found.starts_with(
                "app \"Browser\" window \"Corner Market - Browser\": 1 lines show \"next\""
            ),
            "{found}"
        );
        assert_eq!(found.matches("\"Next\"").count(), 1, "{found}");
        assert!(found.ends_with("… 2 more lines beside the main part of the page say it (navigation, offers, footer): they are not shown"), "{found}");
        // A text that only stands beside the main part is shown where it stands.
        let found = render_about("Browser", &nodes, &limits, "garden").unwrap();
        assert!(
            found.contains("link \"Garden\"") && !found.contains("beside the main part"),
            "{found}"
        );
    }

    #[test]
    fn a_field_with_a_stepper_beside_it_is_one_line_with_the_range_and_other_kinds_show_their_values()
     {
        let place = |x: f64| {
            CGRect::new(
                objc2_core_foundation::CGPoint::new(x, 10.0),
                objc2_core_foundation::CGSize::new(50.0, 24.0),
            )
        };
        let nodes = vec![
            Node {
                title: "Form".into(),
                ..node("AXWindow", 7, None)
            },
            Node {
                label: "Copies".into(),
                value: Some(Value::Text("3".into())),
                frame: place(100.0),
                ..node("AXTextField", 2, Some(0))
            },
            Node {
                value: Some(Value::Number(3.0)),
                range: Some((1.0, 20.0)),
                frame: place(154.0),
                ..node("AXIncrementor", 3, Some(0))
            },
            Node {
                label: "Airplane mode".into(),
                subrole: "AXSwitch".into(),
                value: Some(Value::Number(0.0)),
                ..node("AXButton", 4, Some(0))
            },
            Node {
                label: "Start date".into(),
                value: Some(Value::Text("2026-03-01".into())),
                ..node("AXDateTimeArea", 5, Some(0))
            },
            Node {
                label: "Recipients".into(),
                value: Some(Value::Text("anna@example.com".into())),
                holds_items: true,
                ..node("AXTextField", 6, Some(0))
            },
            Node {
                description: "Priority".into(),
                value: Some(Value::Text("Low".into())),
                ..node("AXGroup", 7, Some(0))
            },
        ];
        assert_eq!(stepper_beside(&nodes, 1), Some(2));
        let wanted = [
            "app \"DiveDesk\" window \"Form\"",
            " field \"Copies\" = \"3\" from 1 to 20",
            " switch \"Airplane mode\" = \"off\"",
            " date \"Start date\" = \"2026-03-01\"",
            " field \"Recipients\" = \"anna@example.com\" (a list: type every item, with commas between)",
            " group \"Priority\" = \"Low\"",
        ];
        assert_eq!(
            render(
                "DiveDesk",
                &nodes,
                &Limits {
                    tokens: 500,
                    lines: 50
                }
            ),
            wanted.join("\n")
        );
    }

    #[test]
    fn the_windows_of_an_app_are_listed_when_it_has_several() {
        let pane = |title: &str, x: f64, minimized: bool, front: bool| Pane {
            title: title.into(),
            frame: CGRect::new(
                objc2_core_foundation::CGPoint::new(x, 80.0),
                objc2_core_foundation::CGSize::new(700.4, 520.0),
            ),
            minimized,
            front,
        };
        assert_eq!(panes(&[pane("Form", 10.0, false, true)]), None);
        let list = [
            pane("Form", 10.0, false, true),
            pane("Payments", 300.0, false, false),
            pane("Messages", 0.0, true, false),
        ];
        assert_eq!(
            panes(&list).as_deref(),
            Some(
                "windows (3): \"Form\" at 10 80 size 700 520 [shown above]; \"Payments\" at 300 80 size 700 520; \"Messages\" [minimized]"
            )
        );
        let titles: Vec<String> = ["Files — Sandbox", "Files — Archive", "Payments"]
            .iter()
            .map(|title| (*title).to_owned())
            .collect();
        assert_eq!(pane_named(&titles, "payments"), Some(2));
        assert_eq!(pane_named(&titles, "Pay"), Some(2));
        assert_eq!(pane_named(&titles, "Archive"), Some(1));
        assert_eq!(pane_named(&titles, "Files"), None);
        assert_eq!(pane_named(&titles, "Notes"), None);
    }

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
    fn a_term_of_a_page_and_its_definition_are_one_line() {
        let nodes = vec![
            Node {
                title: "Quote".into(),
                ..node("AXWindow", 5, None)
            },
            Node {
                title: "P/E".into(),
                subrole: "AXTerm".into(),
                ..node("AXGroup", 3, Some(0))
            },
            text_node("P/E", 3, 1),
            Node {
                subrole: "AXDefinition".into(),
                ..node("AXGroup", 5, Some(0))
            },
            text_node("42.7", 5, 3),
        ];
        let shown = render(
            "Browser",
            &nodes,
            &Limits {
                tokens: usize::MAX,
                lines: usize::MAX,
            },
        );
        assert_eq!(
            shown,
            "app \"Browser\" window \"Quote\"\n group \"P/E\" = \"42.7\""
        );
    }

    #[test]
    fn the_popup_of_a_page_says_that_a_typed_option_sets_it() {
        let nodes = vec![
            Node {
                title: "Ticket".into(),
                ..node("AXWindow", 4, None)
            },
            node("AXWebArea", 4, Some(0)),
            Node {
                title: "Order type".into(),
                value: Some(Value::Text("Limit".into())),
                ..node("AXPopUpButton", 4, Some(1))
            },
            Node {
                title: "Limit".into(),
                ..node("AXMenuItem", 4, Some(2))
            },
        ];
        let shown = render(
            "Browser",
            &nodes,
            &Limits {
                tokens: usize::MAX,
                lines: usize::MAX,
            },
        );
        assert_eq!(
            shown,
            "app \"Browser\" window \"Ticket\"\n popup \"Order type\" = \"Limit\" (type sets it to another option, by the name of the option)"
        );
    }

    #[test]
    fn a_counter_of_a_page_is_one_line_that_says_that_a_number_is_typed() {
        let nodes = vec![
            Node {
                title: "Booking".into(),
                ..node("AXWindow", 7, None)
            },
            node("AXWebArea", 7, Some(0)),
            Node {
                title: "－".into(),
                ..node("AXButton", 3, Some(1))
            },
            Node {
                title: "Guests".into(),
                value: Some(Value::Text("2".into())),
                ..node("AXGroup", 4, Some(1))
            },
            Node {
                title: "Add a guest".into(),
                ..node("AXButton", 5, Some(1))
            },
            Node {
                title: "Next".into(),
                ..node("AXButton", 6, Some(1))
            },
            Node {
                value: Some(Value::Text("7".into())),
                ..node("AXStaticText", 7, Some(1))
            },
        ];
        let shown = render(
            "Browser",
            &nodes,
            &Limits {
                tokens: usize::MAX,
                lines: usize::MAX,
            },
        );
        assert_eq!(
            shown,
            "app \"Browser\" window \"Booking\"\n group \"Guests\" = \"2\" (type sets it to a number)\n button \"Next\"\n text \"7\""
        );
        // The number of a page between two buttons that say nothing of more or less is no counter.
        let mut pages = nodes.clone();
        pages[2].title = "Previous".into();
        pages[4].title = "Following".into();
        let shown = render(
            "Browser",
            &pages,
            &Limits {
                tokens: usize::MAX,
                lines: usize::MAX,
            },
        );
        assert!(
            shown.contains("button \"Previous\"") && !shown.contains("type sets it"),
            "{shown}"
        );
    }

    #[test]
    fn the_date_field_of_a_page_is_one_line_that_says_how_a_date_is_typed() {
        let nodes = vec![
            Node {
                title: "Settings".into(),
                ..node("AXWindow", 5, None)
            },
            node("AXWebArea", 5, Some(0)),
            Node {
                title: "Pause until".into(),
                value: Some(Value::Text(String::new())),
                ..node("AXDateField", 5, Some(1))
            },
            Node {
                title: "Year Pause until".into(),
                value: Some(Value::Number(0.0)),
                range: Some((2026.0, 2027.0)),
                ..node("AXIncrementor", 4, Some(2))
            },
            Node {
                title: "Show the date picker".into(),
                ..node("AXPopUpButton", 5, Some(2))
            },
        ];
        let shown = render(
            "Browser",
            &nodes,
            &Limits {
                tokens: usize::MAX,
                lines: usize::MAX,
            },
        );
        assert_eq!(
            shown,
            "app \"Browser\" window \"Settings\"\n datefield \"Pause until\" (a date: type it whole, as 2026-07-25)"
        );
    }

    #[test]
    fn what_stands_beside_the_main_part_of_a_page_is_counted_and_not_shown() {
        // A shop's page with a long list of links before its main part.
        let mut nodes = crate::macos::page::tests::shop();
        let links: Vec<Node> = (0..20)
            .map(|at| Node {
                title: format!("Topic {at}"),
                ..node("AXLink", 0, Some(1))
            })
            .collect();
        let count = links.len();
        nodes.splice(2..2, links);
        for (at, node) in nodes.iter_mut().enumerate() {
            node.end = if at < 2 {
                node.end + count
            } else if at < 2 + count {
                at + 1
            } else {
                node.end + count
            };
            node.parent = node.parent.map(|parent| {
                if parent >= 2 && at >= 2 + count {
                    parent + count
                } else {
                    parent
                }
            });
        }
        let limits = Limits {
            tokens: usize::MAX,
            lines: usize::MAX,
        };
        let shown = render_for(
            "Browser",
            &nodes,
            &limits,
            "Type Mill Lane 4 into Street and go on",
        );
        let wanted = "app \"Browser\" window \"Corner Market - Browser\"\n webarea \"Corner Market\"\n  … 26 more elements beside the main part of the page (navigation, offers, footer); look \"text\" finds one\n  link \"Basket\"\n  heading \"Delivery\"\n  field \"Street\"\n  text \"Next\"\n  text \"Next\"\n  link \"Street food guide\"\n  dialog \"Leave the page?\"\n   button \"Stay\"";
        assert_eq!(shown, wanted);
        // A word that many lines beside the main part say brings none of them back.
        let shown = render_for("Browser", &nodes, &limits, "Open the topic list");
        assert!(
            !shown.contains("Topic 3") && shown.contains("field \"Street\""),
            "{shown}"
        );
    }

    fn text_node(words: &str, end: usize, parent: usize) -> Node {
        Node {
            value: Some(Value::Text(words.into())),
            ..node("AXStaticText", end, Some(parent))
        }
    }

    #[test]
    fn a_popover_that_hangs_on_a_button_shows_under_the_button() {
        let nodes = vec![
            Node {
                title: "Calculator".into(),
                ..node("AXWindow", 6, None)
            },
            Node {
                description: "unit".into(),
                ..node("AXButton", 5, Some(0))
            },
            node("AXPopover", 5, Some(1)),
            Node {
                description: "search".into(),
                ..node("AXTextField", 4, Some(2))
            },
            Node {
                description: "Length".into(),
                ..node("AXButton", 5, Some(2))
            },
            Node {
                description: "clear".into(),
                ..node("AXButton", 6, Some(0))
            },
        ];
        let wanted = "app \"Calculator\" window \"Calculator\"\n button \"unit\"\n  field \"search\"\n  button \"Length\"\n button \"clear\"";
        assert_eq!(
            render(
                "Calculator",
                &nodes,
                &Limits {
                    tokens: usize::MAX,
                    lines: usize::MAX
                }
            ),
            wanted
        );
    }

    #[test]
    fn a_slider_shows_the_range_of_its_number() {
        let nodes = vec![
            Node {
                title: "Font Book".into(),
                ..node("AXWindow", 3, None)
            },
            Node {
                description: "size".into(),
                value: Some(Value::Number(3.4)),
                range: Some((1.0, 5.545177)),
                ..node("AXSlider", 2, Some(0))
            },
            Node {
                value: Some(Value::Text("15 min".into())),
                ..node("AXSlider", 3, Some(0))
            },
        ];
        let wanted = "app \"Font Book\" window \"Font Book\"\n slider \"size\" = \"3.4\" from 1 to 5.545\n slider = \"15 min\"";
        assert_eq!(
            render(
                "Font Book",
                &nodes,
                &Limits {
                    tokens: usize::MAX,
                    lines: usize::MAX
                }
            ),
            wanted
        );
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
                "   … 37 more of kind text; scroll, then look, to see them"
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

    /// A browser window, written by hand: every page in it is made up.
    fn browser() -> Vec<Node> {
        let tab = |title: &str, on: bool, parent: usize, at: usize| Node {
            title: title.into(),
            subrole: "AXTabButton".into(),
            value: Some(Value::Number(if on { 1.0 } else { 0.0 })),
            ..node("AXRadioButton", at + 1, Some(parent))
        };
        vec![
            Node {
                title: "Quince Jam Recipe - Browser".into(),
                ..node("AXWindow", 11, None)
            },
            node("AXTabGroup", 5, Some(0)),
            tab("Harbour Clinic – Test Results", false, 1, 2),
            tab("Quince Jam Recipe", true, 1, 3),
            tab("Night Train Timetable", false, 1, 4),
            Node {
                title: "Translate this page?".into(),
                subrole: "AXApplicationDialog".into(),
                ..node("AXGroup", 9, Some(0))
            },
            node("AXTabGroup", 9, Some(5)),
            tab("German", true, 6, 7),
            tab("English", false, 6, 8),
            Node {
                title: "Quince Jam Recipe".into(),
                ..node("AXWebArea", 11, Some(0))
            },
            Node {
                title: "Add to cart".into(),
                ..node("AXButton", 11, Some(9))
            },
        ]
    }

    #[test]
    fn a_browsers_outline_names_the_tab_in_use_and_counts_the_others() {
        let limits = Limits {
            tokens: 1000,
            lines: 100,
        };
        let text = render("Browser", &browser(), &limits);
        let wanted = [
            "app \"Browser\" window \"Quince Jam Recipe - Browser\"",
            " tab \"Quince Jam Recipe\" = \"on\"",
            " … 2 more tabs",
            " dialog \"Translate this page?\"",
            "  tab \"German\" = \"on\"",
            "  tab \"English\" = \"off\"",
            " webarea \"Quince Jam Recipe\"",
            "  button \"Add to cart\"",
        ];
        assert_eq!(text, wanted.join("\n"));
        // A tab that the goal names by its whole name is named.
        let text = render_for(
            "Browser",
            &browser(),
            &limits,
            "Switch to the tab night train timetable",
        );
        assert!(
            text.contains("tab \"Night Train Timetable\" = \"off\"\n … 1 more tabs")
                && !text.contains("Harbour"),
            "{text}"
        );
    }

    #[test]
    fn the_tabs_of_a_folder_window_are_counted_and_the_tabs_of_a_pane_are_named() {
        let tab = |title: &str, on: bool, parent: usize, at: usize| Node {
            title: title.into(),
            subrole: "AXTabButton".into(),
            selected: on,
            ..node("AXRadioButton", at + 1, Some(parent))
        };
        let folders = vec![
            Node {
                title: "Letters".into(),
                ..node("AXWindow", 4, None)
            },
            node("AXTabGroup", 4, Some(0)),
            tab("Letters", true, 1, 2),
            tab("Tax Papers 2031", false, 1, 3),
        ];
        let limits = Limits {
            tokens: 1000,
            lines: 100,
        };
        assert_eq!(
            render("Finder", &folders, &limits),
            "app \"Finder\" window \"Letters\"\n tab \"Letters\" [selected]\n … 1 more tabs"
        );
        let pane = vec![
            Node {
                title: "Battery".into(),
                ..node("AXWindow", 4, None)
            },
            node("AXTabGroup", 4, Some(0)),
            tab("Usage", true, 1, 2),
            tab("Power Adapter", false, 1, 3),
        ];
        assert!(render("System Settings", &pane, &limits).contains("tab \"Power Adapter\""));
    }

    #[test]
    fn a_dialog_of_a_page_that_asks_a_question_is_found_and_a_panel_is_not() {
        let named = |role: &str, name: &str, end: usize, parent: usize| Node {
            title: name.into(),
            ..node(role, end, Some(parent))
        };
        let dialog = |name: &str, end: usize| Node {
            title: name.into(),
            subrole: "AXApplicationDialog".into(),
            ..node("AXGroup", end, Some(1))
        };
        let page = |extra: Vec<Node>| {
            let mut nodes = vec![
                node("AXWindow", 3 + extra.len(), None),
                node("AXWebArea", 3 + extra.len(), Some(0)),
                named("AXButton", "Place order", 3, 1),
            ];
            nodes.extend(extra);
            nodes
        };
        let asks = page(vec![
            dialog("Confirm order", 7),
            text_node("Buy 2 shares of ACME?", 5, 3),
            named("AXButton", "Cancel", 6, 3),
            named("AXButton", "Confirm", 7, 3),
        ]);
        assert_eq!(question(&asks), Some(3));
        assert_eq!(
            part(&asks, 3),
            "dialog \"Confirm order\"\n text \"Buy 2 shares of ACME?\"\n button \"Cancel\"\n button \"Confirm\""
        );
        // A panel with many controls, and a dialog with nothing to press, ask nothing.
        let mut panel = vec![dialog("Your cart", 11)];
        panel.extend((0..8).map(|n| named("AXLink", &format!("Item {n}"), 5 + n, 3)));
        assert_eq!(question(&page(panel)), None);
        assert_eq!(
            question(&page(vec![
                dialog("Loading", 5),
                text_node("Please wait", 5, 3)
            ])),
            None
        );
        // A bubble of the browser is outside the page.
        let mut bubble = page(Vec::new());
        bubble.push(Node {
            title: "Translate this page?".into(),
            subrole: "AXApplicationDialog".into(),
            ..node("AXGroup", 5, Some(0))
        });
        bubble.push(named("AXButton", "Close", 5, 3));
        bubble[0].end = 5;
        assert_eq!(question(&bubble), None);
    }
}
