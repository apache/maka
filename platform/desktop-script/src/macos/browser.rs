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

//! What a goal about a page gives no reason for: the commands of the browser around the page.
//!
//! A model that does not find a thing on a page goes for the address field, the Find bar, the
//! source of the page or the zoom. None of them shows what the page does not show, and each
//! leaves the page that the goal is about, or changes the person's browser. A line that does so
//! is refused unless the person's words ask for it, and is told what reads a page instead.

use std::path::Path;

/// A command of a browser that leaves the page or changes how the browser shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Leaves {
    Address,
    NewWindow,
    Close,
    Find,
    Source,
    Zoom,
    Reload,
}

/// Whether the app at `path` is a browser: it says that it opens the addresses of the web.
pub fn is_browser(path: &Path) -> bool {
    // A property list is a text or a binary file, and a short text stands in both as its bytes.
    let Ok(info) = std::fs::read(path.join("Contents/Info.plist")) else {
        return false;
    };
    let has = |word: &[u8]| info.windows(word.len()).any(|part| part == word);
    has(b"CFBundleURLSchemes") && has(b"https")
}

impl Leaves {
    /// The command that a chord stands for in a browser, as `cmd+l` or `cmd+shift+n`.
    pub fn of_chord(name: &str) -> Option<Self> {
        let name = name.trim().to_lowercase();
        let mut parts: Vec<&str> = name.split('+').map(str::trim).collect();
        // `cmd++` is the chord of the plus key.
        let key = if name.ends_with("++") {
            "+"
        } else {
            parts.pop()?
        };
        let has = |modifier: &[&str]| parts.iter().any(|part| modifier.contains(part));
        let (command, option) = (
            has(&["cmd", "command", "meta"]),
            has(&["alt", "option", "opt"]),
        );
        Some(match key {
            "f5" => Self::Reload,
            "f6" => Self::Address,
            "f12" => Self::Source,
            _ if !command => return None,
            "u" | "i" | "j" | "c" if option => Self::Source,
            "u" => Self::Source,
            "l" => Self::Address,
            "t" | "n" | "o" => Self::NewWindow,
            "w" => Self::Close,
            "f" | "g" | "e" if !option => Self::Find,
            "r" => Self::Reload,
            "=" | "+" | "-" | "0" | "plus" | "minus" => Self::Zoom,
            _ => return None,
        })
    }

    /// The command that an item of the browser's menus stands for: by its shortcut, which is the
    /// same in every language, else by the words of its path.
    pub fn of_menu(path: &[String], shortcut: Option<(&str, i64)>) -> Option<Self> {
        if let Some((key, modifiers)) = shortcut.filter(|(_, modifiers)| modifiers & 8 == 0) {
            let mut chord = String::from("cmd+");
            if modifiers & 1 != 0 {
                chord.push_str("shift+");
            }
            if modifiers & 2 != 0 {
                chord.push_str("alt+");
            }
            chord.push_str(&key.to_lowercase());
            if let Some(leaves) = Self::of_chord(&chord) {
                return Some(leaves);
            }
        }
        let path = path.join(" > ").to_lowercase();
        let says = |words: &[&str]| words.iter().any(|word| path.contains(word));
        Some(
            if says(&[
                "developer",
                "source",
                "inspect",
                "console",
                "开发者",
                "源代码",
                "检查元素",
                "控制台",
            ]) {
                Self::Source
            } else if says(&[
                "zoom in",
                "zoom out",
                "actual size",
                "放大",
                "缩小",
                "实际大小",
            ]) {
                Self::Zoom
            } else if says(&["open location", "打开位置"]) {
                Self::Address
            } else if says(&["find", "查找", "搜索网页"]) {
                Self::Find
            } else if says(&[
                "new tab",
                "new window",
                "incognito",
                "private window",
                "新标签页",
                "新的窗口",
                "新窗口",
                "无痕",
            ]) {
                Self::NewWindow
            } else if says(&["reload", "重新加载", "重新载入"]) {
                Self::Reload
            } else {
                return None;
            },
        )
    }

    /// The words with which a person asks for the command.
    fn asks(self) -> &'static [&'static str] {
        match self {
            Self::Address => &[
                "address", "url", "http", "www.", "navigate", "go to", "visit", "地址", "网址",
                "链接", "访问", "前往", "跳转",
            ],
            Self::NewWindow => &[
                "tab",
                "window",
                "incognito",
                "private",
                "标签",
                "窗口",
                "无痕",
                "隐身",
            ],
            Self::Close => &["close", "关闭", "关掉", "关上"],
            Self::Find => &[
                "find",
                "search the page",
                "search this page",
                "查找",
                "页内搜索",
                "页面内搜索",
            ],
            Self::Source => &[
                "source",
                "developer",
                "devtools",
                "inspect",
                "console",
                "html",
                "源代码",
                "源码",
                "开发者",
                "检查元素",
                "控制台",
            ],
            Self::Zoom => &[
                "zoom",
                "bigger",
                "larger",
                "smaller",
                "magnif",
                "actual size",
                "缩放",
                "放大",
                "缩小",
                "字号",
                "实际大小",
            ],
            Self::Reload => &["reload", "refresh", "刷新", "重新加载", "重新载入", "重载"],
        }
    }

    pub fn asked_by(self, goal: &str) -> bool {
        let goal = goal.to_lowercase();
        self.asks().iter().any(|word| goal.contains(word))
            || self == Self::Address && names_address(&goal)
    }

    fn what(self) -> &'static str {
        match self {
            Self::Address => "goes to the address field of the browser",
            Self::NewWindow => "opens another tab or window",
            Self::Close => "closes the page",
            Self::Find => "opens the Find bar of the browser",
            Self::Source => "opens the source of the page or the developer tools",
            Self::Zoom => "changes the zoom of the browser",
            Self::Reload => "loads the page again, which loses what was done on it",
        }
    }

    /// Why a line is refused in a browser: the goal does not ask for this command.
    pub fn refused(self, goal: &str) -> Option<String> {
        (!self.asked_by(goal)).then(|| self.refusal())
    }

    fn refusal(self) -> String {
        format!(
            "this {}, and the goal does not ask for that. {STAY}",
            self.what()
        )
    }
}

/// Whether a text names an address of the web: a word with a host in it, as `example.org/docs`.
fn names_address(text: &str) -> bool {
    let part = |c: char| c.is_ascii_alphanumeric() || c == '-';
    text.split(|c: char| c.is_whitespace() || !c.is_ascii())
        .map(|word| word.trim_matches(|c: char| !c.is_ascii_alphanumeric()))
        .any(|word| {
            let host = word.split(['/', ':', '?']).next().unwrap_or_default();
            let Some((name, end)) = host.rsplit_once('.') else {
                return host == "localhost";
            };
            let numbers = host.split('.').count() == 4
                && host
                    .split('.')
                    .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()));
            numbers
                || !name.is_empty()
                    && name
                        .split('.')
                        .all(|label| !label.is_empty() && label.chars().all(part))
                    && end.len() >= 2
                    && end.chars().all(|c| c.is_ascii_alphabetic())
        })
}

/// What reads a page without leaving it.
pub const STAY: &str = "The goal is about the page that is open: stay on it. look \"text\" finds a text anywhere on the page, also out of view; scroll down, then look, shows more of it. If the page does not have what the goal names, end with stop and say that";

/// Whether the person's words are about the browser itself and not only about a page in it:
/// then its menus are shown with the window.
pub fn about_browser(goal: &str) -> bool {
    const WORDS: &[&str] = &[
        "bookmark",
        "history",
        "download",
        "menu",
        "print",
        "extension",
        "profile",
        "书签",
        "历史记录",
        "下载",
        "菜单",
        "打印",
        "扩展",
        "个人资料",
    ];
    let lower = goal.to_lowercase();
    let all = [
        Leaves::Address,
        Leaves::NewWindow,
        Leaves::Close,
        Leaves::Find,
        Leaves::Source,
        Leaves::Zoom,
        Leaves::Reload,
    ];
    WORDS.iter().any(|word| lower.contains(word))
        || all.into_iter().any(|leaves| leaves.asked_by(goal))
}

/// Why a text must not go into a field of the browser itself, as the address field: the person's
/// words do not give it. A browser goes wherever such a text leads, to any site.
pub fn text_refused(goal: &str, text: &str) -> Option<String> {
    let text = text.trim();
    // A text of the goal may still be meant for a field of the page, as the name of a thing to
    // search for: in the address field it would be sent to a search engine.
    if text.is_empty() || about_browser(goal) && crate::guard::given(goal, text, &[]) {
        return None;
    }
    Some(format!(
        "this field belongs to the browser and not to the page, and the goal does not give {text:?}: an address or a search that the person did not name is never typed. {STAY}"
    ))
}

/// Whether two addresses are of one site: the same host and port.
pub fn same_site(one: &str, other: &str) -> bool {
    let host = |address: &str| {
        let address = address.trim().to_lowercase();
        let rest = address
            .split_once("://")
            .map_or(address.as_str(), |(_, rest)| rest);
        rest.split(['/', '?', '#'])
            .next()
            .unwrap_or_default()
            .to_owned()
    };
    !host(one).is_empty() && host(one) == host(other)
}

/// Why a text must not go into the address field when the page that the goal began on is no
/// longer in the window, as after its window was closed: only the address `began` of that page
/// brings it back, and nothing else is typed there.
pub fn back_refused(began: &str, text: &str) -> Option<String> {
    let plain = |address: &str| {
        let address = address.trim().to_lowercase();
        address
            .split_once("://")
            .map_or(address.as_str(), |(_, rest)| rest)
            .trim_end_matches('/')
            .to_owned()
    };
    (plain(text) != plain(began)).then(|| {
        format!("this field belongs to the browser and not to the page, and the goal does not give {:?}. The page that the goal began on is not in this window any more: only its address, {began:?}, may be typed here, to bring it back", text.trim())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn when_the_page_of_the_goal_is_gone_only_its_own_address_brings_it_back() {
        let began = "127.0.0.1:8080/market.html#/s/ABCD";
        assert!(same_site(began, "http://127.0.0.1:8080/market.html"));
        assert!(!same_site(began, "127.0.0.1:9090/market.html"));
        assert!(!same_site(began, ""));
        assert!(!same_site(began, "ABCD"));
        assert!(!same_site("", ""));
        assert_eq!(
            back_refused(began, "127.0.0.1:8080/market.html#/s/ABCD\n"),
            None
        );
        assert_eq!(
            back_refused(began, " http://127.0.0.1:8080/market.html#/s/ABCD"),
            None
        );
        assert!(
            back_refused(began, "ABCD volume today").is_some_and(|reason| reason.contains(began))
        );
        assert!(back_refused(began, "example.org").is_some());
    }

    #[test]
    fn the_chords_and_menu_items_that_leave_a_page_are_known_in_any_language() {
        assert_eq!(Leaves::of_chord("cmd+l"), Some(Leaves::Address));
        assert_eq!(Leaves::of_chord("Cmd+Shift+N"), Some(Leaves::NewWindow));
        assert_eq!(Leaves::of_chord("cmd+f"), Some(Leaves::Find));
        assert_eq!(Leaves::of_chord("cmd+alt+u"), Some(Leaves::Source));
        assert_eq!(Leaves::of_chord("cmd++"), Some(Leaves::Zoom));
        assert_eq!(Leaves::of_chord("cmd+-"), Some(Leaves::Zoom));
        assert_eq!(Leaves::of_chord("cmd+r"), Some(Leaves::Reload));
        assert_eq!(Leaves::of_chord("cmd+w"), Some(Leaves::Close));
        // Keys of the page and of its fields.
        for chord in [
            "return",
            "tab",
            "cmd+a",
            "cmd+c",
            "cmd+v",
            "cmd+z",
            "down",
            "space",
            "escape",
            "l",
            "cmd+shift+z",
        ] {
            assert_eq!(Leaves::of_chord(chord), None, "{chord}");
        }
        let path = |text: &str| text.split(" > ").map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(
            Leaves::of_menu(&path("显示 > 开发者 > 显示源代码"), Some(("U", 2))),
            Some(Leaves::Source)
        );
        assert_eq!(
            Leaves::of_menu(
                &path("显示 > 开发者 > 允许 Apple 事件中的 JavaScript"),
                None
            ),
            Some(Leaves::Source)
        );
        assert_eq!(
            Leaves::of_menu(&path("显示 > 缩小"), Some(("-", 0))),
            Some(Leaves::Zoom)
        );
        assert_eq!(
            Leaves::of_menu(&path("Datei > Neuer Tab"), Some(("T", 0))),
            Some(Leaves::NewWindow)
        );
        assert_eq!(
            Leaves::of_menu(&path("文件 > 打开位置…"), Some(("L", 0))),
            Some(Leaves::Address)
        );
        assert_eq!(
            Leaves::of_menu(&path("编辑 > 查找 > 查找…"), Some(("F", 0))),
            Some(Leaves::Find)
        );
        assert_eq!(Leaves::of_menu(&path("编辑 > 复制"), Some(("C", 0))), None);
        assert_eq!(
            Leaves::of_menu(&path("书签 > 为此标签页添加书签…"), Some(("D", 0))),
            None
        );
        assert_eq!(
            Leaves::of_menu(&path("File > Print…"), Some(("P", 0))),
            None
        );
    }

    #[test]
    fn a_command_of_the_browser_is_let_through_only_when_the_goal_asks_for_it() {
        let page = "On Tradewind Markets, add GOEN to the watchlist";
        for leaves in [
            Leaves::Address,
            Leaves::NewWindow,
            Leaves::Close,
            Leaves::Find,
            Leaves::Source,
            Leaves::Zoom,
            Leaves::Reload,
        ] {
            assert!(
                leaves
                    .refused(page)
                    .is_some_and(|reason| reason.contains("look \"text\"")),
                "{leaves:?}"
            );
        }
        assert!(!about_browser(page));
        assert!(!about_browser("在同城小集里把登山背包的价格告诉我"));
        assert!(Leaves::NewWindow.asked_by("Open a new tab"));
        assert!(Leaves::Zoom.asked_by("把页面放大一点"));
        assert!(Leaves::Reload.asked_by("刷新这个页面"));
        assert!(Leaves::Address.asked_by("Go to example.org and read the heading"));
        assert!(Leaves::Address.asked_by("打开 127.0.0.1:8080/shop.html 看看标题"));
        assert!(
            !Leaves::Address.asked_by("Set the price to 12.50 and the size to 3.5 in. Then save.")
        );
        assert!(Leaves::Source.asked_by("Show the source of this page"));
        assert!(about_browser("Bookmark this page"));
        assert!(about_browser("打开历史记录"));
    }

    #[test]
    fn a_field_of_the_browser_takes_only_a_text_that_the_goal_gives() {
        let goal = "Open example.org/docs and say what the heading is";
        assert_eq!(text_refused(goal, "example.org/docs"), None);
        assert_eq!(text_refused(goal, ""), None);
        let refused = text_refused(
            "在长风行情把 GOEN 加入自选",
            "127.0.0.1:51577/market.html#/watchlist",
        )
        .unwrap();
        assert!(
            refused.contains("never typed") && refused.contains("look \"text\""),
            "{refused}"
        );
        assert!(
            text_refused(
                "What is the price of the Trail backpack on Corner Market?",
                "Trail backpack"
            )
            .is_some()
        );
        assert_eq!(
            text_refused("Bookmark this page under the name Work", "Work"),
            None
        );
    }
}
