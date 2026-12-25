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

//! Walks an app's menu bar without opening it.

use std::time::{Duration, Instant};

use super::apps::App;
use super::ax::{Attributes, Element};
use super::outline;

/// The most items of one menu, and of one submenu, that a listing shows.
const MOST_ITEMS: usize = 48;
const MOST_INNER: usize = 10;
/// Once a listing has taken this long, it opens no further submenu. A warm one takes 3 to 7 ms.
const SUBMENUS: Duration = Duration::from_millis(40);

/// The standard shortcuts, which find a standard command in any language.
const SHORTCUTS: &[(&str, &str, i64)] = &[
    // A menu item's modifiers count shift as 1, option as 2, control as 4 and "no command" as 8.
    ("new", "N", 0),
    ("new window", "N", 0),
    ("open", "O", 0),
    ("close", "W", 0),
    ("close window", "W", 0),
    ("save", "S", 0),
    ("save as", "S", 1),
    ("print", "P", 0),
    ("undo", "Z", 0),
    ("redo", "Z", 1),
    ("cut", "X", 0),
    ("copy", "C", 0),
    ("paste", "V", 0),
    ("select all", "A", 0),
    ("find", "F", 0),
    ("minimize", "M", 0),
    ("quit", "Q", 0),
    ("settings", ",", 0),
    ("preferences", ",", 0),
];

pub struct Wanted {
    name: String,
    translations: Vec<String>,
}

impl Wanted {
    pub fn new(name: &str, translations: Vec<String>) -> Self {
        Self {
            name: name.to_owned(),
            translations,
        }
    }
}

pub struct Item {
    pub element: Element,
    pub title: String,
    pub enabled: bool,
    id: String,
    shortcut: Option<(String, i64)>,
}

/// One command of a menu as a model reads it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    pub title: String,
    pub enabled: bool,
    /// It carries a check mark, or the dash of a mixed state.
    pub on: bool,
    pub has_submenu: bool,
    /// The items of the submenu, when the listing opened it, and how many more it has.
    pub inner: Vec<Entry>,
    pub more: usize,
}

/// One menu of the bar.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Menu {
    pub title: String,
    pub items: Vec<Entry>,
    /// The items past the most that a listing reads.
    pub more: usize,
}

pub struct Missing {
    pub name: String,
    /// The name is there, and is the title of a submenu.
    pub submenu: bool,
    pub siblings: String,
    /// The menu was there and complete, only without such an item.
    pub certain: bool,
}

fn fold(text: &str) -> String {
    text.trim()
        .trim_end_matches(['…', '.'])
        .trim_end()
        .to_lowercase()
}

fn squash(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn pick<'a>(items: &'a [Item], wanted: &Wanted) -> Option<&'a Item> {
    let name = fold(&wanted.name);
    let first = |test: &dyn Fn(&Item) -> bool| items.iter().find(|item| test(item));
    let shortcut = SHORTCUTS.iter().find(|(english, _, _)| *english == name);
    first(&|item| fold(&item.title) == name)
        .or_else(|| {
            first(&|item| {
                wanted
                    .translations
                    .iter()
                    .any(|text| fold(text) == fold(&item.title))
            })
        })
        .or_else(|| {
            let (_, key, modifiers) = shortcut?;
            first(&|item| {
                item.shortcut
                    .as_ref()
                    .is_some_and(|(k, m)| k == key && m == modifiers)
            })
        })
        .or_else(|| first(&|item| fold(&item.title).starts_with(&name)))
        .or_else(|| {
            first(&|item| !item.id.starts_with("_NS:") && squash(&item.id) == squash(&wanted.name))
        })
        .or_else(|| first(&|item| fold(&item.title).contains(&name)))
        .or_else(|| {
            // A name with a word too many, such as "Scientific mode" for "Scientific".
            let mut shorter = items.iter().filter(|item| {
                fold(&item.title).chars().count() >= 2 && name.starts_with(&fold(&item.title))
            });
            shorter.next().filter(|_| shorter.next().is_none())
        })
}

/// Whether a menu item carries a check mark.
pub fn is_on(item: &Element) -> bool {
    item.get("AXMenuItemMarkChar")
        .ok()
        .and_then(|raw| raw.text())
        .is_some_and(|mark| !mark.is_empty())
}

/// Finds the item at the end of a path such as File, New.
pub fn find(app: &Element, info: &App, path: &[Wanted]) -> Result<Item, Missing> {
    let attributes = Attributes::new(&[
        "AXTitle",
        "AXIdentifier",
        "AXEnabled",
        "AXMenuItemCmdChar",
        "AXMenuItemCmdModifiers",
    ]);
    let children = |element: &Element| {
        element
            .get("AXChildren")
            .map(|raw| raw.elements())
            .unwrap_or_default()
    };
    let mut level = app
        .get("AXMenuBar")
        .ok()
        .and_then(|raw| raw.element())
        .map(|bar| children(&bar))
        .unwrap_or_default();
    let mut found = None;
    for (depth, wanted) in path.iter().enumerate() {
        let mut items: Vec<Item> = level
            .into_iter()
            .filter_map(|element| {
                let values = element
                    .fetch(&attributes)
                    .ok()
                    .filter(|values| values.len() == 5)?;
                let title = values[0].text().unwrap_or_default();
                Some(Item {
                    enabled: values[2].flag().unwrap_or(true),
                    id: values[1].text().unwrap_or_default(),
                    shortcut: values[3]
                        .text()
                        .filter(|key| !key.is_empty())
                        .map(|key| (key, values[4].number().unwrap_or(0.0) as i64)),
                    element,
                    title,
                })
            })
            .filter(|item| !item.title.is_empty())
            .collect();
        // The app's own menu carries its localized name.
        let own = depth == 0 && wanted.name.eq_ignore_ascii_case(&info.name);
        let own = own
            .then(|| items.iter().position(|item| item.title == info.localized))
            .flatten();
        let position = own.or_else(|| {
            let picked = pick(&items, wanted)?;
            items.iter().position(|item| std::ptr::eq(item, picked))
        });
        let Some(position) = position else {
            let titles: Vec<&str> = items.iter().map(|item| item.title.as_str()).collect();
            let siblings = if titles.is_empty() {
                String::new()
            } else {
                format!("the menu has: {}", titles.join(", "))
            };
            return Err(Missing {
                name: wanted.name.clone(),
                submenu: false,
                siblings,
                certain: !items.is_empty(),
            });
        };
        let item = items.swap_remove(position);
        level = children(&item.element).iter().flat_map(&children).collect();
        found = Some(item);
    }
    let item = found.ok_or(Missing {
        name: String::new(),
        submenu: false,
        siblings: String::new(),
        certain: true,
    })?;
    if level.is_empty() {
        return Ok(item);
    }
    // Pressing the title of a submenu opens it on the screen and chooses nothing.
    let titles: Vec<String> = level
        .iter()
        .filter_map(|element| element.get("AXTitle").ok()?.text())
        .filter(|title| !title.is_empty())
        .collect();
    Err(Missing {
        name: item.title,
        submenu: true,
        siblings: format!("the menu has: {}", titles.join(", ")),
        certain: true,
    })
}

/// The app's menus with their items, for a model: what `find` can reach. The Apple menu is left
/// out, because it belongs to the system and names other apps and documents.
pub fn list(app: &Element) -> Vec<Menu> {
    let start = Instant::now();
    let attributes = Attributes::new(&[
        "AXTitle",
        "AXEnabled",
        "AXMenuItemMarkChar",
        "AXChildren",
        "AXMenuItemCmdChar",
        "AXMenuItemCmdModifiers",
    ]);
    let children = |element: &Element| {
        element
            .get("AXChildren")
            .map(|raw| raw.elements())
            .unwrap_or_default()
    };
    // The items of the menu under a title, at most `most` of them, and the number left out.
    let items = |menus: &[Element], most: usize| {
        let mut out: Vec<(Entry, Vec<Element>, bool)> = Vec::new();
        let elements: Vec<Element> = menus.iter().flat_map(&children).collect();
        for (index, element) in elements.iter().enumerate() {
            if out.len() == most {
                // A menu of bookmarks or of pages visited can have thousands of items.
                return (out, elements.len() - index);
            }
            let Some(values) = element
                .fetch(&attributes)
                .ok()
                .filter(|values| values.len() == 6)
            else {
                continue;
            };
            let title = values[0].text().unwrap_or_default();
            if title.is_empty() {
                continue;
            }
            let submenu = values[3].elements();
            let key = values[4].text().unwrap_or_default();
            let plain = values[5].number().unwrap_or(0.0) == 0.0;
            let entry = Entry {
                title,
                enabled: values[1].flag().unwrap_or(true),
                on: values[2].text().is_some_and(|mark| !mark.is_empty()),
                has_submenu: !submenu.is_empty(),
                ..Entry::default()
            };
            out.push((
                entry,
                submenu,
                plain && matches!(key.as_str(), "O" | "S" | "W" | "M"),
            ));
        }
        (out, 0)
    };
    let bar = app
        .get("AXMenuBar")
        .ok()
        .and_then(|raw| raw.element())
        .map(|bar| children(&bar))
        .unwrap_or_default();
    let mut menus = Vec::new();
    for (index, element) in bar.iter().enumerate().skip(1) {
        let title = element
            .get("AXTitle")
            .ok()
            .and_then(|raw| raw.text())
            .unwrap_or_default();
        let (mut entries, more) = items(&children(element), MOST_ITEMS);
        // The system fills the submenus of the app's own menu and of the menus with Open, Save,
        // Close and Minimize when they are first asked for: services, recent documents, sharing.
        // That takes it up to 200 ms.
        let filled_late = index == 1 || entries.iter().any(|(_, _, standard)| *standard);
        for (entry, submenu, _) in &mut entries {
            if filled_late || submenu.is_empty() || start.elapsed() > SUBMENUS {
                continue;
            }
            let (inner, more) = items(submenu, MOST_INNER);
            entry.inner = inner.into_iter().map(|(entry, _, _)| entry).collect();
            entry.more = more;
        }
        menus.push(Menu {
            title,
            items: entries.into_iter().map(|(entry, _, _)| entry).collect(),
            more,
        });
    }
    menus
}

/// Writes a listing, one line a menu. Past `tokens`, a menu shows no further items.
pub fn render(app: &str, menus: &[Menu], tokens: usize) -> String {
    fn entry(item: &Entry) -> String {
        let mut out = item.title.clone();
        if item.on {
            out.push_str(" [on]");
        }
        if !item.enabled {
            out.push_str(" [disabled]");
        }
        if !item.inner.is_empty() {
            let mut names: Vec<String> = item.inner.iter().map(entry).collect();
            names.extend((item.more > 0).then(|| format!("… {} more", item.more)));
            out.push_str(&format!(" > ({})", names.join(", ")));
        } else if item.has_submenu {
            out.push_str(" >");
        }
        out
    }
    let mut out = format!("menus of {app:?}:");
    let mut spent = 0;
    for menu in menus
        .iter()
        .filter(|menu| !menu.title.is_empty() && !menu.items.is_empty())
    {
        let mut names = Vec::new();
        for item in &menu.items {
            let text = entry(item);
            spent += outline::tokens(&text);
            if spent > tokens {
                break;
            }
            names.push(text);
        }
        let left = menu.items.len() - names.len() + menu.more;
        names.extend((left > 0).then(|| format!("… {left} more")));
        out.push_str(&format!("\n {}: {}", menu.title, names.join(", ")));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listing_shows_marks_states_and_submenus() {
        let item = |title: &str| Entry {
            title: title.into(),
            enabled: true,
            ..Entry::default()
        };
        let view = vec![
            Entry {
                on: true,
                ..item("Basic")
            },
            item("Scientific"),
            Entry {
                enabled: false,
                ..item("Enter Full Screen")
            },
            Entry {
                has_submenu: true,
                inner: vec![
                    item("0"),
                    Entry {
                        on: true,
                        ..item("8")
                    },
                ],
                more: 14,
                ..item("Decimal Places")
            },
            Entry {
                has_submenu: true,
                ..item("Share")
            },
        ];
        let menu = |title: &str, items: Vec<Entry>, more: usize| Menu {
            title: title.into(),
            items,
            more,
        };
        let menus = vec![
            menu("View", view, 0),
            menu("Empty", Vec::new(), 0),
            menu("History", vec![item("Back")], 30),
        ];
        assert_eq!(
            render("Calculator", &menus, 12),
            "menus of \"Calculator\":\n View: Basic [on], Scientific, … 3 more\n History: … 31 more"
        );
        assert_eq!(
            render("Calculator", &menus, 1000),
            "menus of \"Calculator\":\n \
             View: Basic [on], Scientific, Enter Full Screen [disabled], Decimal Places > (0, 8 [on], … 14 more), Share >\n \
             History: Back, … 30 more"
        );
    }
}
