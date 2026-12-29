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

impl Item {
    /// The key of the item's shortcut and its modifiers, as the menu counts them.
    pub fn shortcut(&self) -> Option<(&str, i64)> {
        self.shortcut
            .as_ref()
            .map(|(key, modifiers)| (key.as_str(), *modifiers))
    }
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

/// One row of a menu as the rule that tells commands from the person's things reads it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row {
    /// Empty for a separator.
    pub title: String,
    /// It has a key equivalent.
    pub keyed: bool,
    /// What the app does when it is chosen, as the app names it. The items of a list of pages or
    /// of windows all name the same act.
    pub act: String,
}

/// A menu item as the app reports it, with the items of its submenu when the listing opened it
/// and the number of those that it did not read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Read {
    pub row: Row,
    pub enabled: bool,
    pub on: bool,
    pub has_submenu: bool,
    pub inner: Option<(Vec<Read>, usize)>,
}

/// Words in the title of a menu that holds the person's things: the pages they visited, their
/// bookmarks, documents, windows, tabs and profiles. A word of the first list may go on, as
/// "recently" does; one of the second is the whole word; one of the third is a part of a title
/// in a script that puts no spaces between words.
const THINGS_STARTS: &[&str] = &[
    "histor",
    "bookmark",
    "favorit",
    "favourit",
    "favori",
    "recent",
    "profil",
    "verlauf",
    "chronik",
    "lesezeichen",
    "zuletzt",
    "signet",
    "récent",
    "marcador",
    "reciente",
    "perfil",
];
const THINGS_WORDS: &[&str] = &[
    "window",
    "windows",
    "tab",
    "tabs",
    "people",
    "fenster",
    "fenêtre",
    "fenêtres",
    "onglet",
    "onglets",
    "ventana",
    "ventanas",
    "pestaña",
    "pestañas",
    "창",
    "탭",
];
const THINGS_PARTS: &[&str] = &[
    "历史",
    "歷史",
    "书签",
    "書籤",
    "收藏",
    "最近",
    "窗口",
    "視窗",
    "标签页",
    "分頁",
    "个人资料",
    "個人資料",
    "履歴",
    "ブックマーク",
    "お気に入り",
    "ウインドウ",
    "ウィンドウ",
    "タブ",
    "プロファイル",
    "プロフィール",
    "기록",
    "북마크",
    "즐겨찾기",
    "최근",
    "윈도우",
    "프로필",
];

/// Whether the title of a menu says that it holds the person's things.
pub fn names_things(title: &str) -> bool {
    let title = title.to_lowercase();
    let mut words = title
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty());
    words.any(|word| {
        THINGS_WORDS.contains(&word) || THINGS_STARTS.iter().any(|start| word.starts_with(start))
    }) || THINGS_PARTS.iter().any(|part| title.contains(part))
}

/// Whether a menu item has the name of one of the app's windows: the title, or the part of it
/// before what the app adds, as a browser adds its own name to the title of a page.
fn names_window(title: &str, windows: &[String]) -> bool {
    let title = title.trim();
    title.chars().count() >= 2
        && windows.iter().any(|window| {
            window
                .strip_prefix(title)
                .is_some_and(|rest| !rest.starts_with(|c: char| c.is_alphanumeric()))
        })
}

/// Which rows of one menu a listing may name. A model is shown commands, never the person's
/// things, and what cannot be told apart is left out.
///
/// The rows between two separators are one group. A group is named only when one of its rows has
/// a key equivalent: a list of pages, bookmarks, documents, windows or profiles has none. A group
/// without one is named only in a menu whose title does not name the person's things, and only
/// when its rows name an act that a key command of the same menu names. In a group with a key,
/// rows without a key that all name one act, which no row with a key names, are a list
/// all the same and stay out. A row with the name of one of the app's windows stays out. In a menu
/// whose title says that it holds the person's things, nothing after the first group that is left
/// out is named.
///
/// Only the listing is held back: `find` reaches every item that a goal names.
pub fn commands(menu: &str, rows: &[Row], windows: &[String]) -> Vec<bool> {
    let strict = names_things(menu);
    let acts_of_keys: Vec<&str> = rows
        .iter()
        .filter(|row| row.keyed)
        .map(|row| row.act.as_str())
        .collect();
    let one_of_a_list = |row: &Row| {
        !row.keyed
            && !row.act.is_empty()
            && !acts_of_keys.contains(&row.act.as_str())
            && rows
                .iter()
                .filter(|other| !other.keyed && other.act == row.act)
                .count()
                > 1
    };
    let mut shown = vec![false; rows.len()];
    let mut at = 0;
    while at < rows.len() {
        let end = at
            + rows[at..]
                .iter()
                .take_while(|row| !row.title.is_empty())
                .count();
        if rows[at..end].iter().any(|row| row.keyed) {
            for index in at..end {
                shown[index] =
                    !one_of_a_list(&rows[index]) && !names_window(&rows[index].title, windows);
            }
        } else if strict && end > at {
            break;
        } else {
            // Some apps send every item of a menu through one act, System Settings among them:
            // its View menu lists the panes that way, and no pane has a key. Where the rows of a
            // group name the very act that the menu's own key commands name, the act cannot tell
            // a list from commands, and the title has said that the menu is not the person's.
            // A list of the person's things sends every item through one act. A group whose
            // rows each name an act of their own is a group of commands, as a View menu that
            // no key leads into: a menu in a language that the system does not know for the
            // app gets none of the system's own items with keys.
            let mut acts: Vec<&str> = rows[at..end]
                .iter()
                .map(|row| row.act.as_str())
                .filter(|act| !act.is_empty())
                .collect();
            acts.sort_unstable();
            let each_its_own = end - at > 1
                && acts.len() == end - at
                && acts.windows(2).all(|pair| pair[0] != pair[1]);
            for index in at..end {
                let row = &rows[index];
                shown[index] = !row.act.is_empty()
                    && (each_its_own || acts_of_keys.contains(&row.act.as_str()))
                    && !names_window(&row.title, windows);
            }
        }
        at = end + 1;
    }
    shown
}

/// What a listing shows of one menu: the commands among its items, and the count of the rest.
///
/// An item that the goal names by its title is shown whatever it is: the person said it. So is
/// every item of a menu that the goal names by its title, unless the title says that the menu
/// holds the person's things: a View menu in a language that the system does not know for the
/// app has no item with a key, and a listing without its items leaves a model to guess them.
pub fn shown(title: &str, items: &[Read], more: usize, windows: &[String], goal: &str) -> Menu {
    let (entries, hidden) = shown_items(title, items, windows, MOST_ITEMS, goal);
    Menu {
        title: title.to_owned(),
        items: entries,
        more: more + hidden,
    }
}

fn shown_items(
    title: &str,
    items: &[Read],
    windows: &[String],
    most: usize,
    goal: &str,
) -> (Vec<Entry>, usize) {
    let rows: Vec<Row> = items.iter().map(|item| item.row.clone()).collect();
    let named = commands(title, &rows, windows);
    let strict = names_things(title);
    let whole = !strict && !goal.is_empty() && crate::guard::names(goal, title);
    let mut entries = Vec::new();
    let mut hidden = 0;
    for (item, named) in items
        .iter()
        .zip(named)
        .filter(|(item, _)| !item.row.title.is_empty())
    {
        let mut entry = Entry {
            title: item.row.title.clone(),
            enabled: item.enabled,
            on: item.on,
            has_submenu: item.has_submenu,
            ..Entry::default()
        };
        if let Some((inner, more)) = item
            .inner
            .as_ref()
            .filter(|_| !names_things(&item.row.title))
        {
            let (inner, left) = shown_items(&item.row.title, inner, windows, MOST_INNER, goal);
            if !inner.is_empty() {
                entry.more = left + more;
            }
            entry.inner = inner;
        }
        // A submenu of commands with keys, such as Font, is a command wherever it stands.
        // The item of a window that the goal names stays out: it is no command, and a document
        // with a mark in the listing reads as something to deal with.
        let said = !goal.is_empty()
            && crate::guard::names(goal, &item.row.title)
            && !names_window(&item.row.title, windows);
        if (named
            || said
            || whole && !names_window(&item.row.title, windows)
            || !strict && !entry.inner.is_empty())
            && entries.len() < most
        {
            entries.push(entry);
        } else {
            hidden += 1;
        }
    }
    (entries, hidden)
}

pub struct Missing {
    pub name: String,
    /// The name is there, and is the title of a submenu.
    pub submenu: bool,
    pub siblings: String,
    /// The menu was there and complete, only without such an item.
    pub certain: bool,
    /// The items of the submenu, when the name is one: also those that a listing does not name.
    pub items: Vec<String>,
}

/// What a line is told when its path ends at a submenu: of the items that a listing holds back
/// as the person's things, those that the person named in the goal, each as the path that
/// chooses it. A goal that says "move it to Archive" names the item "Archive" of "Move To".
pub fn items_that_the_goal_names(path: &[String], items: &[String], goal: &str) -> Option<String> {
    let named: Vec<String> = items
        .iter()
        .filter(|item| crate::guard::names(goal, item))
        .map(|item| format!("menu {:?}", format!("{} > {item}", path.join(" > "))))
        .collect();
    (!named.is_empty()).then(|| format!("the goal names of its items: {}", named.join(", ")))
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

const ROW: [&str; 7] = [
    "AXTitle",
    "AXIdentifier",
    "AXEnabled",
    "AXMenuItemCmdChar",
    "AXMenuItemCmdModifiers",
    "AXMenuItemCmdVirtualKey",
    "AXMenuItemCmdGlyph",
];

/// The titles of the app's windows.
fn window_titles(app: &Element) -> Vec<String> {
    let windows = app
        .get("AXWindows")
        .map(|raw| raw.elements())
        .unwrap_or_default();
    windows
        .iter()
        .filter_map(|window| window.get("AXTitle").ok()?.text())
        .filter(|title| !title.trim().is_empty())
        .collect()
}

/// What a failed line may say that a menu has: its commands, as a listing names them.
fn siblings(menu: &str, rows: &[Row], windows: &[String]) -> String {
    // The titles of the menu bar are the menus themselves.
    let named = if menu.is_empty() {
        vec![true; rows.len()]
    } else {
        commands(menu, rows, windows)
    };
    let titles: Vec<&str> = rows
        .iter()
        .zip(&named)
        .filter(|(row, named)| **named && !row.title.is_empty())
        .map(|(row, _)| row.title.as_str())
        .collect();
    let left = rows.iter().filter(|row| !row.title.is_empty()).count() - titles.len();
    match (titles.is_empty(), left) {
        (true, 0) => String::new(),
        (true, left) => format!("the menu has {left} items that are not commands"),
        (false, 0) => format!("the menu has: {}", titles.join(", ")),
        (false, left) => format!(
            "the menu has: {}, and {left} items that are not commands",
            titles.join(", ")
        ),
    }
}

/// The menus that say one of the names, in their title or in an item, for a model that asks
/// where a text is: a listing of them shows also the items that the usual listing cuts.
pub fn about(menus: &[Menu], names: &[String]) -> Vec<Menu> {
    let names: Vec<String> = names
        .iter()
        .map(|name| fold(name))
        .filter(|name| !name.is_empty())
        .collect();
    let says = |title: &str| names.iter().any(|name| fold(title).contains(name.as_str()));
    fn any(items: &[Entry], says: &dyn Fn(&str) -> bool) -> bool {
        items
            .iter()
            .any(|item| says(&item.title) || any(&item.inner, says))
    }
    menus
        .iter()
        .filter(|menu| says(&menu.title) || any(&menu.items, &says))
        .cloned()
        .collect()
}

/// The one menu of the menu bar that has an item with this very name, for a path that starts
/// below the bar: "Tags > Blue" for "File > Tags > Blue". The first menu is Apple's and is not
/// searched. Two menus with such an item leave the path as unclear as it was.
fn menu_with(menus: &[Vec<String>], wanted: &Wanted) -> Option<usize> {
    let name = fold(&wanted.name);
    let says = |title: &String| {
        fold(title) == name
            || wanted
                .translations
                .iter()
                .any(|text| fold(text) == fold(title))
    };
    let mut with = menus
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(_, titles)| titles.iter().any(says))
        .map(|(at, _)| at);
    with.next().filter(|_| with.next().is_none())
}

/// The modifiers of a shortcut as a menu item counts them: 1 for shift, 2 for option, 4 for
/// control, and 8 for a shortcut without the command key.
pub fn modifiers(command: bool, shift: bool, option: bool, control: bool) -> i64 {
    i64::from(shift) + 2 * i64::from(option) + 4 * i64::from(control) + 8 * i64::from(!command)
}

/// The title of the command that has `key` with `modifiers` for its shortcut, among the items
/// of the menus of the menu bar. One question to each menu and one to each of its items.
pub fn with_shortcut(app: &Element, key: char, modifiers: i64) -> Option<String> {
    let attributes = Attributes::new(&ROW);
    let children = |element: &Element| {
        element
            .get("AXChildren")
            .map(|raw| raw.elements())
            .unwrap_or_default()
    };
    let bar = app.get("AXMenuBar").ok().and_then(|raw| raw.element())?;
    let items = children(&bar)
        .into_iter()
        .skip(1)
        .flat_map(|menu| children(&menu))
        .flat_map(|menu| children(&menu));
    items
        .filter_map(|item| {
            item.fetch(&attributes)
                .ok()
                .filter(|values| values.len() == ROW.len())
        })
        .find_map(|values| {
            let title = values[0].text().filter(|title| !title.is_empty())?;
            let held = values[3].text().filter(|held| !held.is_empty())?;
            (is_shortcut(
                &held,
                values[4].number().unwrap_or(0.0) as i64,
                key,
                modifiers,
            ))
            .then_some(title)
        })
}

/// Whether the shortcut that a menu item holds is this key with these modifiers. A menu writes
/// the letter of a shortcut in upper case, with shift or without.
fn is_shortcut(held: &str, held_modifiers: i64, key: char, modifiers: i64) -> bool {
    held.to_lowercase() == key.to_lowercase().to_string() && held_modifiers == modifiers
}

/// Whether a button of a window does by its name what a command of the menus does: the names
/// are the same but for the dots that a menu adds to a command that asks first.
pub fn same_command(button: &str, item: &str) -> bool {
    let fold = |text: &str| {
        text.trim()
            .trim_end_matches(['…', '.'])
            .trim()
            .to_lowercase()
    };
    !fold(button).is_empty() && fold(button) == fold(item)
}

/// What a listing and a path call an app's icon in the menu bar. The icon has no name of its own.
pub const ICON: &str = "menu bar icon";

/// The app's icons at the right of the menu bar, each with its name for a path.
fn icons(app: &Element) -> Vec<(String, Element)> {
    let bar = app
        .get("AXExtrasMenuBar")
        .ok()
        .and_then(|raw| raw.element());
    let items = bar
        .and_then(|bar| bar.get("AXChildren").ok())
        .map(|raw| raw.elements())
        .unwrap_or_default();
    let is_icon = |element: &Element| {
        element
            .get("AXRole")
            .ok()
            .and_then(|raw| raw.text())
            .is_some_and(|role| role == "AXMenuBarItem")
    };
    let name = |at: usize| {
        if at == 0 {
            ICON.to_owned()
        } else {
            format!("{ICON} {}", at + 1)
        }
    };
    items
        .into_iter()
        .filter(is_icon)
        .enumerate()
        .map(|(at, icon)| (name(at), icon))
        .collect()
}

pub fn has_icon(app: &Element) -> bool {
    first_icon(app).is_some()
}

pub fn first_icon(app: &Element) -> Option<Element> {
    icons(app).into_iter().next().map(|(_, icon)| icon)
}

/// The panel that hangs from an icon of the app in the menu bar. It is none of the app's windows.
pub fn panel(app: &Element) -> Option<Element> {
    let bar = app.get("AXExtrasMenuBar").ok()?.element()?;
    let role = |element: &Element| {
        element
            .get("AXRole")
            .ok()
            .and_then(|raw| raw.text())
            .unwrap_or_default()
    };
    let below = bar.get("AXChildren").ok()?.elements();
    below
        .into_iter()
        .find(|element| role(element) == "AXPopover")
}

/// Finds the item at the end of a path such as File, New.
pub fn find(app: &Element, info: &App, path: &[Wanted]) -> Result<Item, Missing> {
    let attributes = Attributes::new(&ROW);
    let children = |element: &Element| {
        element
            .get("AXChildren")
            .map(|raw| raw.elements())
            .unwrap_or_default()
    };
    let read = |level: Vec<Element>| -> (Vec<Item>, Vec<Row>) {
        let mut rows = Vec::new();
        let mut items = Vec::new();
        for element in level {
            let Some(values) = element
                .fetch(&attributes)
                .ok()
                .filter(|values| values.len() == ROW.len())
            else {
                continue;
            };
            let title = values[0].text().unwrap_or_default();
            let id = values[1].text().unwrap_or_default();
            let key = values[3].text().filter(|key| !key.is_empty());
            let keyed =
                key.is_some() || values[5].number().is_some() || values[6].number().is_some();
            rows.push(Row {
                title: title.clone(),
                keyed,
                act: id.clone(),
            });
            if !title.is_empty() {
                let shortcut = key.map(|key| (key, values[4].number().unwrap_or(0.0) as i64));
                items.push(Item {
                    enabled: values[2].flag().unwrap_or(true),
                    id,
                    shortcut,
                    element,
                    title,
                });
            }
        }
        (items, rows)
    };
    let mut level = app
        .get("AXMenuBar")
        .ok()
        .and_then(|raw| raw.element())
        .map(|bar| children(&bar))
        .unwrap_or_default();
    let icons = icons(app);
    // An app without a Dock icon may have no menu bar of its own.
    let bare = level.is_empty();
    let mut found: Option<Item> = None;
    let mut depth = 0;
    let icon_item = |(title, element): &(String, Element)| Item {
        element: element.clone(),
        title: title.clone(),
        enabled: true,
        id: String::new(),
        shortcut: None,
    };
    if let Some(icon) = path.first().and_then(|wanted| {
        icons
            .iter()
            .find(|(title, _)| fold(title) == fold(&wanted.name))
    }) {
        level = children(&icon.1).iter().flat_map(&children).collect();
        found = Some(icon_item(icon));
        depth = 1;
    }
    while let Some(wanted) = path.get(depth) {
        let (mut items, rows) = read(level);
        // The app's own menu carries its localized name.
        let own = depth == 0 && wanted.name.eq_ignore_ascii_case(&info.name);
        let own = own
            .then(|| items.iter().position(|item| item.title == info.localized))
            .flatten();
        let position = own.or_else(|| {
            let picked = pick(&items, wanted)?;
            items.iter().position(|item| std::ptr::eq(item, picked))
        });
        let below = |item: &Item| -> Vec<Element> {
            children(&item.element).iter().flat_map(&children).collect()
        };
        let Some(position) = position else {
            if depth == 0 && found.is_none() {
                let menus: Vec<Vec<String>> = items
                    .iter()
                    .map(|item| {
                        read(below(item))
                            .0
                            .into_iter()
                            .map(|item| item.title)
                            .collect()
                    })
                    .collect();
                if let Some(at) = menu_with(&menus, wanted) {
                    let menu = items.swap_remove(at);
                    level = below(&menu);
                    found = Some(menu);
                    continue;
                }
                let mut menus: Vec<Vec<String>> = icons
                    .iter()
                    .map(|(_, icon)| {
                        read(children(icon).iter().flat_map(&children).collect())
                            .0
                            .into_iter()
                            .map(|item| item.title)
                            .collect()
                    })
                    .collect();
                // The search leaves out the first menu, which is the system's in the menu bar.
                menus.insert(0, Vec::new());
                if let Some(at) = menu_with(&menus, wanted) {
                    let icon = &icons[at - 1];
                    level = children(&icon.1).iter().flat_map(&children).collect();
                    found = Some(icon_item(icon));
                    continue;
                }
            }
            let menu = found.as_ref().map_or("", |item| item.title.as_str());
            return Err(Missing {
                name: wanted.name.clone(),
                submenu: false,
                siblings: siblings(menu, &rows, &window_titles(app)),
                certain: !items.is_empty() || bare && !icons.is_empty(),
                items: Vec::new(),
            });
        };
        let item = items.swap_remove(position);
        level = below(&item);
        found = Some(item);
        depth += 1;
    }
    let item = found.ok_or(Missing {
        name: String::new(),
        submenu: false,
        siblings: String::new(),
        certain: true,
        items: Vec::new(),
    })?;
    if level.is_empty() {
        return Ok(item);
    }
    // Pressing the title of a submenu opens it on the screen and chooses nothing.
    let (_, rows) = read(level);
    let items = rows
        .iter()
        .filter(|row| !row.title.is_empty())
        .map(|row| row.title.clone())
        .collect();
    Err(Missing {
        siblings: siblings(&item.title, &rows, &window_titles(app)),
        name: item.title,
        submenu: true,
        certain: true,
        items,
    })
}

/// The app's menus with the commands among their items, for a model. The Apple menu is left out,
/// because it belongs to the system and names other apps and documents. What `commands` does
/// not take for a command is counted and not named: `find` reaches it all the same.
pub fn list(app: &Element, goal: &str) -> Vec<Menu> {
    let start = Instant::now();
    let attributes = Attributes::new(&[
        "AXTitle",
        "AXEnabled",
        "AXMenuItemMarkChar",
        "AXChildren",
        "AXMenuItemCmdChar",
        "AXMenuItemCmdModifiers",
        "AXMenuItemCmdVirtualKey",
        "AXMenuItemCmdGlyph",
        "AXIdentifier",
    ]);
    let children = |element: &Element| {
        element
            .get("AXChildren")
            .map(|raw| raw.elements())
            .unwrap_or_default()
    };
    // The rows of the menu under a title, with at most `most` items, and the number left out.
    let items = |menus: &[Element], most: usize| {
        let mut out: Vec<(Read, Vec<Element>, bool)> = Vec::new();
        let elements: Vec<Element> = menus.iter().flat_map(&children).collect();
        let mut titled = 0;
        for (index, element) in elements.iter().enumerate() {
            if titled == most {
                // A menu of bookmarks or of pages visited can have thousands of items.
                return (out, elements.len() - index);
            }
            let Some(values) = element
                .fetch(&attributes)
                .ok()
                .filter(|values| values.len() == 9)
            else {
                continue;
            };
            let title = values[0].text().unwrap_or_default();
            titled += usize::from(!title.is_empty());
            let submenu = values[3].elements();
            let key = values[4].text().unwrap_or_default();
            let plain = values[5].number().unwrap_or(0.0) == 0.0;
            let keyed =
                !key.is_empty() || values[6].number().is_some() || values[7].number().is_some();
            let read = Read {
                row: Row {
                    title,
                    keyed,
                    act: values[8].text().unwrap_or_default(),
                },
                enabled: values[1].flag().unwrap_or(true),
                on: values[2].text().is_some_and(|mark| !mark.is_empty()),
                has_submenu: !submenu.is_empty(),
                inner: None,
            };
            out.push((
                read,
                submenu,
                plain && matches!(key.as_str(), "O" | "S" | "W" | "M"),
            ));
        }
        (out, 0)
    };
    let windows = window_titles(app);
    let bar = app
        .get("AXMenuBar")
        .ok()
        .and_then(|raw| raw.element())
        .map(|bar| children(&bar))
        .unwrap_or_default();
    let mut menus = Vec::new();
    let icons = icons(app);
    let titled = bar.iter().enumerate().skip(1).map(|(index, element)| {
        (
            index,
            element
                .get("AXTitle")
                .ok()
                .and_then(|raw| raw.text())
                .unwrap_or_default(),
            element,
        )
    });
    for (index, title, element) in titled.chain(
        icons
            .iter()
            .map(|(title, element)| (usize::MAX, title.clone(), element)),
    ) {
        if index == usize::MAX && children(element).is_empty() {
            menus.push(Menu {
                items: vec![Entry {
                    title: format!("(opens a panel: menu {title:?})"),
                    enabled: true,
                    ..Entry::default()
                }],
                title,
                more: 0,
            });
            continue;
        }
        let (mut entries, more) = items(&children(element), MOST_ITEMS);
        // The system fills the submenus of the app's own menu and of the menus with Open, Save,
        // Close and Minimize when they are first asked for: services, recent documents, sharing.
        // That takes it up to 200 ms.
        let filled_late = index == 1 || entries.iter().any(|(_, _, standard)| *standard);
        // A submenu of the person's things is never opened.
        let things = names_things(&title);
        for (entry, submenu, _) in &mut entries {
            if filled_late
                || things
                || submenu.is_empty()
                || names_things(&entry.row.title)
                || start.elapsed() > SUBMENUS
            {
                continue;
            }
            let (inner, more) = items(submenu, MOST_ITEMS);
            entry.inner = Some((inner.into_iter().map(|(entry, _, _)| entry).collect(), more));
        }
        let read: Vec<Read> = entries.into_iter().map(|(entry, _, _)| entry).collect();
        menus.push(shown(&title, &read, more, &windows, goal));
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
        .filter(|menu| !menu.title.is_empty() && (!menu.items.is_empty() || menu.more > 0))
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
    fn the_menus_that_say_a_text_are_found_by_their_title_or_by_an_item() {
        let item = |title: &str| Entry {
            title: title.into(),
            enabled: true,
            ..Entry::default()
        };
        let menus = vec![
            Menu {
                title: "File".into(),
                items: vec![
                    item("New"),
                    Entry {
                        has_submenu: true,
                        inner: vec![item("Green")],
                        ..item("Tags")
                    },
                ],
                more: 0,
            },
            Menu {
                title: "View".into(),
                items: vec![Entry {
                    on: true,
                    ..item("Show Preview")
                }],
                more: 0,
            },
        ];
        let titles = |names: &[&str]| {
            about(
                &menus,
                &names
                    .iter()
                    .map(|name| name.to_string())
                    .collect::<Vec<_>>(),
            )
            .into_iter()
            .map(|menu| menu.title)
            .collect::<Vec<_>>()
        };
        assert_eq!(titles(&["view"]), ["View"]);
        assert_eq!(titles(&["preview"]), ["View"]);
        assert_eq!(titles(&["Green"]), ["File"]);
        assert_eq!(titles(&["显示", "View"]), ["View"]);
        assert!(titles(&["Window"]).is_empty());
    }

    #[test]
    fn a_path_may_start_below_the_menu_bar_when_one_menu_alone_has_the_item() {
        let menus: Vec<Vec<String>> = [
            vec!["About This Mac", "Tags"],
            vec!["New", "Tags", "Move To"],
            vec!["Copy", "Delete"],
            vec!["Delete", "Zoom"],
        ]
        .iter()
        .map(|titles| titles.iter().map(|title| title.to_string()).collect())
        .collect();
        let wanted = |name: &str| Wanted::new(name, vec![]);
        assert_eq!(menu_with(&menus, &wanted("Move To")), Some(1));
        // The menu of the system is not searched, so "Tags" is the one of the second menu.
        assert_eq!(menu_with(&menus, &wanted("tags")), Some(1));
        assert_eq!(menu_with(&menus, &wanted("Delete")), None);
        assert_eq!(menu_with(&menus, &wanted("Move")), None);
        assert_eq!(
            menu_with(&menus, &Wanted::new("移到", vec!["Move To".into()])),
            Some(1)
        );
    }

    #[test]
    fn a_path_that_ends_at_a_submenu_is_told_the_items_that_the_goal_names() {
        let path = ["File".to_owned(), "Move To".to_owned()];
        let items = [
            "Sandbox".to_owned(),
            "Archive".to_owned(),
            "Photos".to_owned(),
        ];
        let told = items_that_the_goal_names(
            &path,
            &items,
            "Move todo.txt into the folder Archive with the menus",
        );
        assert_eq!(
            told.as_deref(),
            Some("the goal names of its items: menu \"File > Move To > Archive\"")
        );
        // What the goal does not name stays the person's own: a listing does not give it away.
        assert_eq!(
            items_that_the_goal_names(&path, &items, "Move todo.txt somewhere else"),
            None
        );
    }

    #[test]
    fn a_shortcut_of_a_menu_item_is_known_by_its_key_and_modifiers_and_a_button_by_the_name_of_the_command()
     {
        assert_eq!(modifiers(true, false, false, false), 0);
        assert_eq!(modifiers(true, true, false, false), 1);
        assert_eq!(modifiers(false, false, true, true), 14);
        assert!(is_shortcut("S", 0, 's', 0));
        assert!(!is_shortcut("S", 1, 's', 0));
        assert!(!is_shortcut("W", 0, 's', 0));
        assert!(same_command("Save", "Save…"));
        assert!(same_command("保存", "保存"));
        assert!(!same_command("Save", "Save As…"));
        assert!(!same_command("", "…"));
    }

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
    fn key(title: &str, act: &str) -> Read {
        Read {
            row: Row {
                title: title.into(),
                keyed: true,
                act: act.into(),
            },
            enabled: true,
            ..Read::default()
        }
    }

    fn plain(title: &str, act: &str) -> Read {
        Read {
            row: Row {
                title: title.into(),
                keyed: false,
                act: act.into(),
            },
            enabled: true,
            ..Read::default()
        }
    }

    fn line() -> Read {
        Read::default()
    }

    fn under(title: &str, inner: Vec<Read>) -> Read {
        Read {
            has_submenu: true,
            inner: Some((inner, 0)),
            ..plain(title, "")
        }
    }

    /// The menus of a browser, written by hand: every page, bookmark, profile and window in it is
    /// made up.
    fn browser() -> Vec<(&'static str, Vec<Read>)> {
        const GO: &str = "commandDispatch:";
        let history = vec![
            key("Home", GO),
            key("Back", GO),
            key("Forward", GO),
            line(),
            Read {
                enabled: false,
                ..plain("Recently Closed", "")
            },
            plain("Lakeside Bakery – Opening Hours", "openHistoryMenuItem:"),
            under(
                "3 Tabs",
                vec![
                    plain("Restore Window", "openHistoryMenuItem:"),
                    plain("Night Train Timetable", "openHistoryMenuItem:"),
                ],
            ),
            line(),
            Read {
                enabled: false,
                ..plain("Recently Visited", "")
            },
            plain("Quince Jam Recipe", "openHistoryMenuItem:"),
            plain("Harbour Clinic – Test Results", "openHistoryMenuItem:"),
            line(),
            key("Show Full History", GO),
        ];
        vec![
            (
                "File",
                vec![
                    key("New Tab", GO),
                    key("New Window", GO),
                    under(
                        "Open Recent",
                        vec![
                            plain("letter to Odile.rtf", "openRecent:"),
                            line(),
                            plain("Clear Menu", "clear:"),
                        ],
                    ),
                    line(),
                    key("Close Window", "performClose:"),
                    plain("Rename…", "rename:"),
                    line(),
                    under("Share", vec![plain("Mail to Odile", "share:")]),
                ],
            ),
            (
                "View",
                vec![
                    key("Always Show Bookmarks Bar", GO),
                    plain("Always Show Full URLs", GO),
                    plain("Vertical Tabs", GO),
                    line(),
                    key("Reload This Page", GO),
                ],
            ),
            ("History", history),
            (
                "Bookmarks",
                vec![
                    key("Bookmark Manager", GO),
                    key("Bookmark This Tab…", GO),
                    line(),
                    under(
                        "Tax Papers 2031",
                        vec![plain("Receipt Scanner", "openBookmarkMenuItem:")],
                    ),
                    plain("Dentist Booking", "openBookmarkMenuItem:"),
                ],
            ),
            (
                "Profiles",
                vec![
                    Read {
                        on: true,
                        ..plain("Mira (Work)", "switchToProfileFromMenu:")
                    },
                    plain("Mira (Home)", "switchToProfileFromMenu:"),
                    line(),
                    plain("Edit…", "editProfile:"),
                    line(),
                    plain("Add Profile…", "newProfile:"),
                ],
            ),
            (
                "Tab",
                vec![
                    plain("New Tab to the Right", GO),
                    key("Select Next Tab", GO),
                    plain("Pin Tab", GO),
                    line(),
                    Read {
                        on: true,
                        ..plain("Quince Jam Recipe", "selectTab:")
                    },
                    plain("Night Train Timetable", "selectTab:"),
                ],
            ),
            (
                "Window",
                vec![
                    key("Minimize", "performMiniaturize:"),
                    plain("Zoom", "performZoom:"),
                    line(),
                    plain("Bring All to Front", "arrangeInFront:"),
                    line(),
                    Read {
                        on: true,
                        ..plain("Quince Jam Recipe - Browser", "makeKeyAndOrderFront:")
                    },
                    plain("Downloads", "makeKeyAndOrderFront:"),
                ],
            ),
        ]
    }

    const THINGS: &[&str] = &[
        "Lakeside",
        "Night Train",
        "Restore Window",
        "Quince",
        "Harbour",
        "Odile",
        "Tax Papers",
        "Receipt",
        "Dentist",
        "Mira",
        "Downloads",
        "Recently",
    ];

    fn listing(menus: &[(&str, Vec<Read>)], windows: &[&str]) -> String {
        listing_for(menus, windows, "")
    }

    fn listing_for(menus: &[(&str, Vec<Read>)], windows: &[&str], goal: &str) -> String {
        let windows: Vec<String> = windows.iter().map(|title| (*title).to_owned()).collect();
        let menus: Vec<Menu> = menus
            .iter()
            .map(|(title, items)| shown(title, items, 0, &windows, goal))
            .collect();
        render("Browser", &menus, 10_000)
    }

    #[test]
    fn a_browsers_listing_names_its_commands_and_none_of_the_persons_things() {
        let text = listing(&browser(), &["Quince Jam Recipe - Browser", "Downloads"]);
        for thing in THINGS {
            assert!(!text.contains(thing), "{thing:?} is in\n{text}");
        }
        assert_eq!(
            text,
            "menus of \"Browser\":\n \
             File: New Tab, New Window, Open Recent >, Close Window, Rename…, … 1 more\n \
             View: Always Show Bookmarks Bar, Always Show Full URLs, Vertical Tabs, Reload This Page\n \
             History: Home, Back, Forward, … 7 more\n \
             Bookmarks: Bookmark Manager, Bookmark This Tab…, … 2 more\n \
             Profiles: … 4 more\n \
             Tab: New Tab to the Right, Select Next Tab, Pin Tab, … 2 more\n \
             Window: Minimize, Zoom, … 3 more"
        );
    }

    #[test]
    fn a_menu_in_a_language_that_the_words_do_not_cover_still_hides_its_lists() {
        let mut menus = browser();
        for (title, new) in [
            ("History", "Aikajana"),
            ("Bookmarks", "Kirjanmerkit"),
            ("Profiles", "Henkilöt"),
            ("Tab", "Välilehti"),
            ("Window", "Ikkuna"),
        ] {
            menus.iter_mut().find(|(old, _)| *old == title).unwrap().0 = new;
        }
        let text = listing(&menus, &[]);
        for thing in THINGS {
            assert!(!text.contains(thing), "{thing:?} is in\n{text}");
        }
        // Without the word, a command after the lists is named too.
        assert!(
            text.contains("Aikajana: Home, Back, Forward, Show Full History, … 6 more"),
            "{text}"
        );
    }

    #[test]
    fn a_menu_that_sends_every_item_through_one_act_names_its_groups_without_a_key() {
        const ONE: &str = "menuAction:";
        let view = vec![
            key("Back", ONE),
            key("Forward", ONE),
            key("Search", ONE),
            line(),
            plain("General", ONE),
            plain("About", ONE),
            plain("Appearance", ONE),
        ];
        assert_eq!(
            listing(&[("View", view.clone())], &[]),
            "menus of \"Browser\":\n View: Back, Forward, Search, General, About, Appearance"
        );
        // The title decides first: under a title that names the person's things the group stays out.
        assert_eq!(
            listing(&[("History", view.clone())], &[]),
            "menus of \"Browser\":\n History: Back, Forward, Search, … 3 more"
        );
        // A row with the name of a window stays out, and so does a group whose act no key command names.
        assert_eq!(
            listing(&[("View", view)], &["About"]),
            "menus of \"Browser\":\n View: Back, Forward, Search, General, Appearance, … 1 more"
        );
        let other = vec![
            key("Back", ONE),
            line(),
            plain("Dentist Booking", "openPage:"),
            plain("Quince Jam Recipe", "openPage:"),
        ];
        assert_eq!(
            listing(&[("Go", other)], &[]),
            "menus of \"Browser\":\n Go: Back, … 2 more"
        );
    }

    #[test]
    fn a_group_without_a_key_whose_rows_each_name_an_act_of_their_own_is_a_group_of_commands() {
        let view = vec![
            plain("显示预览", "togglePreview:"),
            plain("显示隐藏文件", "toggleHidden:"),
            plain("排序方式", "submenuAction:"),
        ];
        assert_eq!(
            listing(&[("显示", view)], &[]),
            "menus of \"Browser\":\n 显示: 显示预览, 显示隐藏文件, 排序方式"
        );
        // Two rows of one act may be two of the person's things: the group stays out.
        let mixed = vec![
            plain("Show Preview", "togglePreview:"),
            plain("Dentist Booking", "openPage:"),
            plain("Quince Jam Recipe", "openPage:"),
        ];
        assert_eq!(
            listing(&[("Go", mixed)], &[]),
            "menus of \"Browser\":\n Go: … 3 more"
        );
        let one = vec![plain("Dentist Booking", "openPage:")];
        assert_eq!(
            listing(&[("Go", one)], &[]),
            "menus of \"Browser\":\n Go: … 1 more"
        );
    }

    #[test]
    fn an_item_that_the_goal_names_is_shown_with_its_mark_where_the_app_says_nothing_of_its_act() {
        let view = vec![
            Read {
                on: true,
                ..plain("显示预览", "")
            },
            plain("显示隐藏文件", ""),
            plain("排序方式", ""),
        ];
        assert_eq!(
            listing(&[("视图", view.clone())], &[]),
            "menus of \"Browser\":\n 视图: … 3 more"
        );
        let text = listing_for(
            &[("视图", view.clone())],
            &[],
            "DiveDesk 里“显示预览”有没有打勾？",
        );
        assert_eq!(
            text,
            "menus of \"Browser\":\n 视图: 显示预览 [on], … 2 more"
        );
        // A menu that the goal names is listed whole; a menu of the person's things is not.
        let text = listing_for(&[("视图", view)], &[], "用 DiveDesk 的“视图”菜单把预览关掉");
        assert_eq!(
            text,
            "menus of \"Browser\":\n 视图: 显示预览 [on], 显示隐藏文件, 排序方式"
        );
        let window = vec![
            key("Minimize", "performMiniaturize:"),
            line(),
            Read {
                on: true,
                ..plain("Draft", "makeKeyAndOrderFront:")
            },
        ];
        assert_eq!(
            listing_for(
                &[("Window", window)],
                &["Draft"],
                "Add a line to the document Draft"
            ),
            "menus of \"Browser\":\n Window: Minimize, … 1 more"
        );
        let history = vec![
            plain("Dentist Booking", "openPage:"),
            plain("Quince Jam Recipe", "openPage:"),
        ];
        assert_eq!(
            listing_for(&[("History", history)], &[], "Open the quince jam recipe"),
            "menus of \"Browser\":\n History: Quince Jam Recipe, … 1 more"
        );
    }

    #[test]
    fn a_list_that_follows_commands_without_a_separator_stays_out() {
        let menu = vec![
            key("Bookmark Manager", "commandDispatch:"),
            plain("Import Bookmarks…", "commandDispatch:"),
            plain("Dentist Booking", "openBookmark:"),
            plain("Quince Jam Recipe", "openBookmark:"),
        ];
        assert_eq!(
            listing(&[("Lesezeichen", menu)], &[]),
            "menus of \"Browser\":\n Lesezeichen: Bookmark Manager, Import Bookmarks…, … 2 more"
        );
    }

    #[test]
    fn a_window_that_has_a_key_is_not_named() {
        let menu = vec![
            key("Minimize", "performMiniaturize:"),
            line(),
            key("mira@harbour: ~/letters", "makeKeyAndOrderFront:"),
            key("Downloads", "makeKeyAndOrderFront:"),
        ];
        let text = listing(
            &[("Shell", menu)],
            &["mira@harbour: ~/letters — 80×24", "Downloads"],
        );
        assert_eq!(text, "menus of \"Browser\":\n Shell: Minimize, … 2 more");
    }

    #[test]
    fn a_submenu_of_commands_with_keys_is_named_and_a_set_of_choices_is_not() {
        let format = vec![
            under(
                "Font",
                vec![
                    key("Bold", "bold:"),
                    key("Italic", "italic:"),
                    line(),
                    under("Kern", vec![plain("Tighten", "tighten:")]),
                ],
            ),
            under(
                "Decimal Places",
                (0..16).map(|n| plain(&n.to_string(), "places:")).collect(),
            ),
            line(),
            key("Make Plain Text", "plain:"),
            plain("Prevent Editing", "lock:"),
        ];
        assert_eq!(
            listing(&[("Format", format)], &[]),
            "menus of \"Browser\":\n Format: Font > (Bold, Italic, … 1 more), Make Plain Text, Prevent Editing, … 1 more"
        );
    }

    #[test]
    fn the_words_for_the_persons_things_are_whole_words() {
        for title in [
            "History",
            "Open Recent",
            "Recently Closed",
            "Tab",
            "Window",
            "历史记录",
            "书签",
            "最近使用的文件夹",
            "标签页",
            "窗口",
            "個人資料",
            "履歴",
            "Lesezeichen",
            "Fenêtre",
        ] {
            assert!(names_things(title), "{title}");
        }
        for title in [
            "Table",
            "Format",
            "View",
            "File",
            "Edit",
            "显示",
            "编辑",
            "Windowed Mode Off".split(' ').nth(2).unwrap(),
            "Stable",
        ] {
            assert!(!names_things(title), "{title}");
        }
    }

    #[test]
    fn a_failed_line_is_told_the_commands_of_the_menu_only() {
        let rows: Vec<Row> = browser()
            .into_iter()
            .find(|(title, _)| *title == "History")
            .unwrap()
            .1
            .into_iter()
            .map(|item| item.row)
            .collect();
        assert_eq!(
            siblings("History", &rows, &[]),
            "the menu has: Home, Back, Forward, and 7 items that are not commands"
        );
        assert_eq!(
            siblings("", &rows[..3], &[]),
            "the menu has: Home, Back, Forward"
        );
        assert_eq!(
            siblings(
                "Profiles",
                &[Row {
                    title: "Mira (Work)".into(),
                    ..Row::default()
                }],
                &[]
            ),
            "the menu has 1 items that are not commands"
        );
    }
}
