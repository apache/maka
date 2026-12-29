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

//! The desktop of a real Mac, driven through Accessibility.

mod alike;
mod apps;
mod ax;
mod bind;
mod browser;
mod chord;
mod input;
mod menu;
mod outline;
mod page;
mod personal;
mod picture;
mod rows;
mod select;
mod translate;
mod tree;
mod wall;
mod watch;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, Write};
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use objc2_core_foundation::{CGPoint, CGRect};
use objc2_core_graphics::CGEventFlags;

use crate::desktop::{Act, Allowed, Answer, Desktop, Gate, Outcome, Permit, Reach, Stopped, Wall};
use crate::guard;
use crate::presence::{self, Person, QUIET, Senses, Way};
use crate::prompt;
use crate::script::{Command, Direction, Frame, Line, Selector, Span};
use crate::sight::Pixels;

use apps::App;
pub use apps::only as only_apps;
use ax::{Attributes, AxFailure, Element};
use input::Input;
use outline::Limits;
pub use picture::glance;
use select::{Found, Purpose, role_word};
use tree::{Node, Reader, Snapshot};
use watch::{Signals, Watcher};

/// How long the first look at a browser waits for its page, and how long a later look that finds
/// no page waits once more.
const FIRST_PAGE: Duration = Duration::from_millis(3000);
const AGAIN_PAGE: Duration = Duration::from_millis(1200);
/// How long a window without a change and without a sign of work is waited for.
const AT_REST: Duration = Duration::from_secs(10);
/// How long a command waits for the element it names.
const PATIENCE: Duration = Duration::from_secs(3);
/// How long a command waits for an element whose name the caller has not been shown. Such a
/// name is a guess at what a new mode or pane holds; when it is wrong, the caller gets what the
/// window has that much sooner, and when it is right but late, one more script finds it.
const GUESS_PATIENCE: Duration = Duration::from_millis(1500);
/// About four lines of text for each step of a scroll, as one notch of a mouse wheel gives.
const STEP: i32 = 80;
/// How long after a goal began a page may still be drawing its first view.
const FIRST_DRAW: Duration = Duration::from_millis(1500);
/// How long an app may take from launch to a readable window.
const LAUNCH: Duration = Duration::from_secs(15);
/// How long one copy of a window may take.
const COPY: Duration = Duration::from_millis(1500);
/// A value counts as final once the app has been silent this long and has answered three times
/// with the same value.
const QUIET_VALUE: Duration = Duration::from_millis(12);
/// The same for a whole window, whose parts arrive one after another.
const QUIET_WINDOW: Duration = Duration::from_millis(30);

/// How long a control may take to show the text that was typed into it. A browser shows the
/// value of a field in a page up to 400 ms after the keys.
const UNCHANGED: Duration = Duration::from_millis(700);

/// How long the marks, names and states of an app's menus may lag behind a change in the app.
const MENU_LAG: Duration = Duration::from_millis(1000);

/// How long a context menu may take to open. One of an app in the background takes about a second.
const CONTEXT_MENU: Duration = Duration::from_millis(3000);
/// How long the first look at a page waits while its title says that it is loading.
const LOADING: Duration = Duration::from_millis(2500);
/// How long a page that shows a new address may take to show the view of that address.
const TURNING: Duration = Duration::from_millis(1500);
const OUTLINE: Limits = Limits {
    tokens: 1450,
    lines: 400,
};
/// A window with a web page gets twice the room: what the goal asks about is in the page's text,
/// a feed of ten posts in Chinese takes 2,400 tokens, and a page that is cut costs a second model
/// reply, which takes longer than reading the extra lines.
const PAGE: Limits = Limits {
    tokens: 3000,
    lines: 400,
};

fn room_for(snapshot: &Snapshot) -> &'static Limits {
    if snapshot.has_page() { &PAGE } else { &OUTLINE }
}
const NEARBY: Limits = Limits {
    tokens: 700,
    lines: 40,
};
/// The most tokens for the items of an app's menus.
const MENUS: usize = 900;

/// Why a command stopped, for the model.
struct Stop {
    reason: String,
    nearby: String,
    /// The goal must go back to the person: no other line may reach the same end.
    for_person: bool,
    /// The line would put in a value, or switch on an extra, that the goal does not give.
    not_given: bool,
    /// The line would commit what the person's own words rule out.
    ruled_out: bool,
}

impl Stop {
    fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            nearby: String::new(),
            for_person: false,
            not_given: false,
            ruled_out: false,
        }
    }

    fn near(reason: impl Into<String>, nearby: String) -> Self {
        Self {
            nearby,
            ..Self::new(reason)
        }
    }

    fn for_person(reason: impl Into<String>) -> Self {
        Self {
            for_person: true,
            ..Self::new(reason)
        }
    }

    fn not_given(reason: impl Into<String>) -> Self {
        Self {
            not_given: true,
            ..Self::new(reason)
        }
    }

    fn ruled_out(reason: impl Into<String>) -> Self {
        Self {
            ruled_out: true,
            ..Self::new(reason)
        }
    }
}

/// A model that is refused a value looks for another way to enter it, round after round, where
/// the goal is one that names the value in other words. The person can name it; the model cannot.
const NAME_IT: &str = "\nThe goal has been refused a value before. Do not look for another way to enter one: do what the goal still allows. If that reaches the goal, say so, and name the value that the person must still give. If the goal is not reached without the value, end with stop and tell the person which value they must name.";

/// The key code of Tab.
const TAB: u16 = 48;

const PASSWORD: &str = "that is a password field, and passwords are neither read nor typed for the person: they must enter it";

struct Target {
    app: App,
    element: Element,
    /// The app was asked to show a window.
    reopened: bool,
    /// The app is a browser of the kind that builds the tree of a page only when asked.
    builds_late: bool,
    /// The app opens the addresses of the web: its windows hold pages, and its commands leave them.
    is_browser: bool,
    translations: HashMap<String, Vec<String>>,
    /// A press did nothing while the app was behind others.
    only_in_front: bool,
}

impl Target {
    /// Whether the app takes itself for the active one: because it is in front, or because of
    /// `rouse`. Then it has a key window, and makes each new window of its own the key one.
    fn believes_active(&self) -> bool {
        self.element
            .get("AXFrontmost")
            .ok()
            .and_then(|raw| raw.flag())
            .unwrap_or(false)
    }
}

/// What a look for `text` is told when nothing shows it. After a look of the same goal that found
/// the text in this window, this is news of what the lines did, and no failure of the look.
fn nothing_says(text: &str, was_found: bool) -> String {
    let nothing = format!(
        "nothing in the window or the menus says {text:?}, and no row of its lists does, in view or out of it"
    );
    if was_found {
        format!(
            "{nothing}. An earlier look of this goal found {text:?} in this window: all that said it has gone from here since, as it does when your lines removed, moved or renamed it. No other spelling of the text and no search is needed to know that"
        )
    } else {
        nothing
    }
}

/// The title of a window, when it has one.
fn title_of(window: &Element) -> Option<String> {
    window
        .get("AXTitle")
        .ok()
        .and_then(|raw| raw.text())
        .map(|title| tree::clean(&title))
        .filter(|title| !title.is_empty())
}

/// Whether a line needs the app's keyboard, or the app's own choice of a window, in the window
/// that the script works in: it types where the keyboard is, sends keys, selects a text, or
/// gives a command of the menus. A press and a scroll go to their element, whichever window has
/// the keyboard, and so does a text for a field that takes its value whole; a field that takes
/// only keys gets the keyboard when the keys are due.
fn needs_keyboard(command: &Command) -> bool {
    match command {
        Command::Type { field: None, .. }
        | Command::Key { .. }
        | Command::Select { .. }
        | Command::Context { .. } => true,
        Command::Menu { path, .. } => !guard::lists_windows(path),
        _ => false,
    }
}

/// A window that a line chose in the Window menu, and the item that tells the app of it.
struct Aside {
    window: Element,
    item: Element,
    permit: Permit,
}

/// Makes an app behave as if it were active, without bringing it to the front. The key window is
/// part of it from the start, so that an app that believes it is active always has one. `again`
/// says that it already does, and the message only holds off App Nap.
fn rouse(pid: i32, window: Option<u32>, again: bool) -> bool {
    input::wake(pid, window.unwrap_or(0))
        && (again || window.is_none_or(|window| input::make_key(pid, window)))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// A press or a new value.
    Change,
    /// Something that usually brings other content: a row, a tab, a link, a menu command.
    Navigation,
    Typing,
    Chord,
}

/// The last action whose effect has not been seen yet.
struct Pending {
    kind: Kind,
    at: Instant,
    /// The window as it was when the action started.
    before: Option<Arc<Snapshot>>,
    /// The last event posted for it, until the app has taken it.
    event: Option<i64>,
    /// How long a control that was there before the action may belong to content about to go away,
    /// as long as the app reports no change.
    doubt: Duration,
    /// The action pressed something in a web page. A browser reports that the pressed element took
    /// the focus and nothing of what the page does next, which shows 200 to 500 ms later: only a
    /// window that differs from `before` shows an effect. None when the action was not in a page.
    page_changed: Option<Cell<bool>>,
    /// The page is on its way to another view since the action: see `page::turning`.
    turning: Cell<bool>,
    /// The action is of a kind that shows what it did, and nothing has shown it yet: a press, or
    /// text for a control whose value cannot be read.
    watched: bool,
}

impl Pending {
    fn new(kind: Kind, at: Instant) -> Self {
        let doubt = Duration::from_millis(if kind == Kind::Navigation { 300 } else { 0 });
        Self {
            kind,
            at,
            before: None,
            event: None,
            doubt,
            page_changed: None,
            turning: Cell::new(false),
            watched: false,
        }
    }

    /// How long to wait for a sign that the app did something, before accepting that the action
    /// changed nothing. System Settings needs up to 450 ms to bring a pane it has not shown yet.
    fn limit(&self) -> Duration {
        Duration::from_millis(if self.kind == Kind::Navigation {
            900
        } else {
            500
        })
    }
}

/// The real person, as far as the target app is concerned.
#[derive(Clone, Copy)]
struct Watch {
    signals: &'static Signals,
    pid: i32,
}

impl Watch {
    /// `span` is how far back it matters which app is in front. Asking costs a message to the
    /// window server, so it is left out while the hardware has been idle for longer.
    fn senses_within(&self, span: Duration) -> Senses {
        let hardware = input::hardware_idle();
        Senses {
            hardware,
            in_front: hardware < span && input::front_pid() == Some(self.pid),
            foreign: self.signals.foreign_ago(),
        }
    }
}

impl Person for Watch {
    fn senses(&mut self) -> Senses {
        self.senses_within(QUIET)
    }

    fn pause(&mut self, time: Duration) {
        std::thread::sleep(time);
    }
}

/// Where the lines of a script have worked so far.
struct Worked {
    /// The last ordinary window a line acted in. A sheet or a dialog over it does not take its place.
    window: Element,
    title: String,
    /// The app's windows at that time.
    windows: Vec<Element>,
    /// The window that took the text of the last line, when that line only put text into a text
    /// control. Such a line opens nothing.
    typed_in: Option<Element>,
}

/// What the app says about its windows in one answer.
struct Front {
    /// The window that commands act on. A sheet or a dialog is the focused window while it is up.
    window: Option<Element>,
    /// False when the app has neither a focused nor a main window, and `window` is only its first.
    has_keyboard: bool,
    windows: Vec<Element>,
    /// The element with the keyboard.
    focused: Option<Element>,
}

pub struct MacDesktop {
    watcher: Watcher,
    signals: &'static Signals,
    input: Input,
    reader: Reader,
    app_state: Attributes,
    pane: Attributes,
    target: Option<Target>,
    pending: Option<Pending>,
    woken: Option<Instant>,
    /// A window that a line chose in the Window menu and that the app has not been told of yet.
    aside: Option<Aside>,
    /// The titles of the windows that the lines of this goal ran in.
    visited: Vec<String>,
    /// The texts that a look of this goal found, each with the title of its window.
    found: Vec<(Option<String>, String)>,
    /// The cells of the row that the last read took.
    read_cells: Vec<String>,
    /// The chords that a line of this goal was told of: the window has a button for their command.
    chords_told: Vec<String>,
    /// When the last command that acts on an app ended.
    acted: Option<Instant>,
    /// What the caller has been shown since it asked for a context: that context, and every
    /// outline that a command returned.
    shown: Option<String>,
    /// When the script last looked at the app or acted in it. What the person did before that
    /// moment is part of what the script knows.
    known: Option<Instant>,
    worked: Option<Worked>,
    held: Option<Duration>,
    halted: Option<String>,
    /// Whether the last copy of the window had a web page. A window without one is not looked at
    /// for what only pages show.
    paged: Cell<bool>,
    /// Whether the last copy of the window was filled from its picture: the app tells nothing of
    /// what happens in it, and only a look shows that something changed.
    drawn: Cell<bool>,
    eyes: picture::Eyes,
    /// The last press at a place of a picture was on what the line calls a password field.
    pressed_a_secret: bool,
    /// The address of the page that the browser showed when the goal began, and the address that
    /// it showed last: none while it shows no page.
    began_at: RefCell<Option<String>>,
    /// When the goal in hand began.
    goal_began: Option<Instant>,
    /// The boxes of pages that were asked whether they take a press, each with the answer.
    made_buttons: RefCell<Vec<(Element, bool)>>,
    /// The button of a page that the last click pressed to send a form, and what the fields of
    /// the form held then.
    sent: Option<(Element, Vec<(String, String)>)>,
    /// When the last click pressed a button of a page: a dialog of the page may answer it.
    button_pressed: Option<Instant>,
    /// The commands that this goal chose in the menu of an icon in the menu bar.
    icon_commands: Vec<String>,
    /// What the rows of the window were called before a line made a new item in it, until a line
    /// has named that item.
    made: Option<Vec<String>>,
    /// The rows that a line of this goal named by their own words.
    rows_named: Vec<String>,
    /// The controls beside the main part of a page that a line of this goal was refused once.
    beside_told: RefCell<Vec<String>>,
    shown_at: RefCell<Option<String>>,
    /// The check that only the person can pass, as the last look at the window found it.
    met: Option<Wall>,
    /// Where the keys of the last line went: the app's process, and the process that took them.
    keys_to: Option<(i32, i32)>,
    /// The window in front when keys last went to the process of a panel.
    keys_front: Option<Element>,
    /// The window that was last searched for a process that draws a part of it, and that process.
    panel: Option<(Element, Option<i32>)>,
    /// One lock file for each app this process works in, held until the goal is over.
    claims: HashMap<i32, File>,
    /// The person's words for the goal in hand. Without them nothing is withheld on their behalf.
    goal: Option<String>,
    /// The popup of a page whose menu the last click opened, and what the popup is called.
    opened: Option<(Element, String)>,
    /// The values that the lines of this goal have read from the screen.
    reads: Vec<String>,
    /// The texts that lines of this goal typed.
    typed: Vec<String>,
    /// The paths that lines of all goals typed and that no one gave them: a panel shows the last
    /// one to the next goal.
    made_up_paths: Vec<String>,
    /// Whether the last read took a field of one line.
    read_field: bool,
    /// How many lines of this goal were refused a value that the goal does not give.
    not_given: u32,
    /// The apps that `prepare` started for the goal in hand, until `context` has waited for them.
    starting: Vec<PathBuf>,
    /// The apps that the host let this goal start.
    allowed: Vec<(PathBuf, Permit)>,
    /// What the host let the line in hand act on.
    host: Allowed,
    /// The last press showed no effect by the time a line read the window after it.
    in_vain: bool,
    /// The names for which a line of this goal was given the list of the controls that carry them.
    listed: RefCell<Vec<String>>,
    /// How the last line that pressed a control named it.
    pressed: Option<Selector>,
    chosen: Chosen,
    /// The row of a list that the command which runs now reached, by what its cells show.
    reached: Option<Vec<String>>,
    /// The last line was a key with Shift that moves through a text: it was to select a part of it.
    selected_by_keys: bool,
}

/// Whether this Mac has nothing at a path. A place that may not be looked into counts as there.
fn is_missing(path: &str) -> bool {
    let whole = path.strip_prefix("~/").map_or_else(
        || PathBuf::from(path),
        |rest| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(rest),
    );
    std::fs::symlink_metadata(whole)
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
}

/// Whether text typed at the keyboard would only choose a row: the keyboard is in a list, which
/// takes letters as the start of a row's name.
fn keys_choose_a_row(role: &str, text: &str) -> bool {
    matches!(
        role,
        "AXTable" | "AXOutline" | "AXList" | "AXRow" | "AXCell" | "AXBrowser"
    ) && text.chars().any(char::is_alphanumeric)
}

/// Why a line that picks a control by its place is refused: the control stands under a caption
/// that the goal does not say, and another of its name stands free. `again` says that the line
/// was told so before.
fn caption_refusal(position: u32, name: &str, caption: &str, again: bool) -> String {
    if again {
        format!(
            "#{position} of {name:?} is still the control of the caption {caption:?}, which the goal does not say: it is not pressed for this goal, however often a line asks for it. The others are listed with what stands around them: pick the one that the goal means with its #n, and never #{position}"
        )
    } else {
        format!(
            "#{position} of {name:?} is the control of the caption {caption:?}, which the goal does not say. The others are listed with what stands around them: pick the one that the goal means with its #n"
        )
    }
}

/// How long a row may stay in its list after the command that removes it.
const GONE: Duration = Duration::from_millis(1500);

/// The rows of lists that the lines of a goal chose and then gave a command for. A goal that
/// asks to delete something is done when its row is gone, and not when a button that says
/// "Delete" was pressed: an app may have two, and one of them empties a field.
#[derive(Default)]
struct Chosen {
    /// The row that the last line which reached one chose.
    last: Option<Vec<String>>,
    /// The rows that a command was given for after they were chosen, and that no answer was
    /// held back for yet.
    acted: Vec<Vec<String>>,
    /// Every row that a command was given for after it was chosen.
    commanded: Vec<Vec<String>>,
}

impl Chosen {
    /// Takes note of a command that ran. `row` is the row that it reached, if it reached one.
    /// A press on a control that is no row, a command of a menu and a key act on the row that
    /// was chosen last; text typed into a field does not.
    fn after(&mut self, command: &Command, row: Option<Vec<String>>) {
        let commands = match command {
            Command::Click { .. } => row.is_none(),
            Command::Context { path, .. } => !path.is_empty(),
            Command::Menu { .. } | Command::Key { .. } => true,
            _ => false,
        };
        if row.is_some() {
            self.last = row;
        }
        if commands && let Some(row) = self.last.clone().filter(|row| !self.acted.contains(row)) {
            self.commanded
                .extend((!self.commanded.contains(&row)).then(|| row.clone()));
            self.acted.push(row);
        }
    }

    /// The row that a command of a menu has nothing to act on any more: the lines chose it, a
    /// command was given for it, and no list of the window has a selected row now. A file that
    /// was moved has left its list, and an app runs a command for the selection without a word
    /// when nothing is selected. `selected` has the count of selected rows of each list.
    fn left(&self, selected: &[usize]) -> Option<&Vec<String>> {
        let row = self.last.as_ref().filter(|row| self.acted.contains(row))?;
        (!selected.is_empty() && selected.iter().all(|&count| count == 0)).then_some(row)
    }
}

impl Default for MacDesktop {
    fn default() -> Self {
        Self::new()
    }
}

impl MacDesktop {
    pub fn new() -> Self {
        Self::marking(input::OWN_MARK)
    }

    /// A desktop whose events carry `mark` in the field for the data of their source. A host
    /// that listens to all input of the session, as for a key that stops everything, tells by it
    /// which events are its own process's and not the person's.
    pub fn marking(mark: i64) -> Self {
        input::warm_up();
        picture::warm_up();
        ax::set_default_timeout(1.5);
        let watcher = Watcher::new(mark);
        Self {
            signals: watcher.signals,
            watcher,
            input: Input::new(mark),
            reader: Reader::default(),
            app_state: Attributes::new(&[
                "AXFocusedWindow",
                "AXMainWindow",
                "AXWindows",
                "AXFocusedUIElement",
            ]),
            pane: Attributes::new(&["AXTitle", "AXFrame", "AXMinimized"]),
            target: None,
            pending: None,
            woken: None,
            aside: None,
            visited: Vec::new(),
            found: Vec::new(),
            read_cells: Vec::new(),
            chords_told: Vec::new(),
            acted: None,
            shown: None,
            known: None,
            worked: None,
            held: None,
            halted: None,
            paged: Cell::new(false),
            drawn: Cell::new(false),
            eyes: picture::Eyes::default(),
            pressed_a_secret: false,
            began_at: RefCell::new(None),
            beside_told: RefCell::new(Vec::new()),
            button_pressed: None,
            icon_commands: Vec::new(),
            made: None,
            rows_named: Vec::new(),
            sent: None,
            made_buttons: RefCell::new(Vec::new()),
            goal_began: None,
            shown_at: RefCell::new(None),
            met: None,
            keys_to: None,
            panel: None,
            keys_front: None,
            claims: HashMap::new(),
            goal: None,
            opened: None,
            reads: Vec::new(),
            typed: Vec::new(),
            made_up_paths: Vec::new(),
            read_field: false,
            not_given: 0,
            starting: Vec::new(),
            allowed: Vec::new(),
            host: Allowed::default(),
            in_vain: false,
            listed: RefCell::new(Vec::new()),
            pressed: None,
            chosen: Chosen::default(),
            reached: None,
            selected_by_keys: false,
        }
    }

    // The host's say

    /// Asks the host about the control that the line in hand is about to act on. After
    /// `Answer::Late` the line finds its control again and asks about what it finds.
    fn permit(&mut self, gate: &mut Gate, reach: Reach) -> Result<Answer, Stop> {
        self.host.ask(gate, reach).map_err(Stop::for_person)
    }

    /// An act on one element of a copy of the window.
    fn reach(&self, act: Act, nodes: &[Node], index: usize) -> Reach {
        let node = &nodes[index];
        let name = if node.name().is_empty() {
            tree::inner_text(nodes, index, " ")
        } else {
            node.name().to_owned()
        };
        let middle = center(&node.frame);
        Reach {
            role: node.role.clone(),
            name,
            secure: node.is_secure(),
            at: Some((middle.x, middle.y)),
            ..Reach::app(act, &self.app_name())
        }
    }

    /// An act that goes to whatever has the keyboard.
    fn reach_of_keys(&self, act: Act, focus: Option<&Snapshot>, keys: &str) -> Reach {
        let reach = match focus.filter(|focus| !focus.nodes.is_empty()) {
            Some(focus) => self.reach(act, &focus.nodes, 0),
            None => Reach::app(act, &self.app_name()),
        };
        Reach {
            keys: keys.to_owned(),
            ..reach
        }
    }

    // The target app

    fn aim(&mut self, app: App, limit: Duration) -> Result<(), Stop> {
        if self
            .target
            .as_ref()
            .is_some_and(|target| target.app.pid == app.pid)
        {
            self.keep_awake();
            return Ok(());
        }
        let deadline = Instant::now() + limit;
        self.settle();
        self.pending = None;
        self.woken = None;
        self.known = None;
        self.worked = None;
        let element = Element::app(app.pid);
        let hides_its_tree = apps::hides_its_tree(&app.path);
        if hides_its_tree {
            element.show_tree();
        }
        let is_browser = browser::is_browser(&app.path);
        self.target = Some(Target {
            app,
            element,
            reopened: false,
            builds_late: hides_its_tree,
            is_browser,
            translations: HashMap::new(),
            only_in_front: false,
        });
        self.keep_awake();
        self.watcher.tap(self.target()?.app.pid);
        // An app that is starting refuses observers, and nothing tells when it stops doing so.
        while !self.watcher.watch(self.target()?.app.pid) {
            self.check_alive()?;
            if Instant::now() > deadline {
                let name = self.target()?.app.name.clone();
                return Err(Stop::new(format!("{name} does not answer")));
            }
            self.signals
                .wait_after(self.signals.count(), Duration::from_millis(4));
        }
        if hides_its_tree {
            self.await_page(FIRST_PAGE.min(limit))?;
        }
        Ok(())
    }

    /// Waits until the window of a browser has its page. The browser builds its tree some time
    /// after it was asked for the first time, and again after a step to another page: first its
    /// own controls, then the page, which a renderer process sends. Until then the window looks
    /// like a browser without a page, and a model that is shown it works on the browser's own
    /// buttons. A shop's page of 5000 elements came 1.6 to 2.4 s after the first ask.
    fn await_page(&mut self, limit: Duration) -> Result<Option<Arc<Snapshot>>, Stop> {
        let ready = Instant::now() + limit;
        loop {
            let seen = self.signals.count();
            let snapshot = self.snapshot(false, COPY)?;
            if snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.has_page())
                || Instant::now() > ready
            {
                return Ok(snapshot);
            }
            self.signals.wait_after(seen, Duration::from_millis(50));
        }
    }

    /// Waits until the title of the window no longer says that the page is loading, and then
    /// until the page has stood still for a moment, at most `limit` in all.
    fn await_loaded(&mut self, limit: Duration) -> Result<Option<Arc<Snapshot>>, Stop> {
        let ready = Instant::now() + limit;
        loop {
            let seen = self.signals.count();
            let snapshot = self.snapshot(false, COPY)?;
            let loaded = snapshot
                .as_ref()
                .is_some_and(|snapshot| !tree::says_loading(snapshot.nodes[0].name()));
            if loaded && self.signals.quiet_for() >= QUIET_WINDOW || Instant::now() > ready {
                return Ok(snapshot);
            }
            self.signals.wait_after(seen, Duration::from_millis(40));
        }
    }

    fn target(&self) -> Result<&Target, Stop> {
        self.target
            .as_ref()
            .ok_or_else(|| Stop::new("no app is open"))
    }

    /// Commands before any `open` act on the app the person is looking at.
    fn need_target(&mut self) -> Result<(), Stop> {
        if self.target.is_none() {
            let front = input::front_pid()
                .and_then(|pid| apps::running().into_iter().find(|app| app.pid == pid));
            self.aim(
                front.ok_or_else(|| Stop::new("no app is open; start with open \"App\""))?,
                PATIENCE,
            )?;
        }
        self.keep_awake();
        self.check_alive()
    }

    fn check_alive(&self) -> Result<(), Stop> {
        let app = &self.target()?.app;
        if apps::is_running(app.pid) {
            Ok(())
        } else {
            Err(Stop::new(format!("{} has quit", app.name)))
        }
    }

    /// Keeps App Nap off the target while it is not in front. Runs beside the command: the first
    /// message to the window server waits about 50 ms for a connection.
    fn keep_awake(&mut self) {
        if self
            .woken
            .is_some_and(|at| at.elapsed() < Duration::from_millis(900))
        {
            return;
        }
        let Some(target) = &self.target else { return };
        let (pid, active) = (target.app.pid, target.believes_active());
        self.woken = Some(Instant::now());
        // The app's own key window, and not one that the script only looks at.
        let window = self
            .own_front()
            .ok()
            .and_then(|front| front.window)
            .and_then(|window| input::window_number(&window));
        std::thread::spawn(move || {
            if input::front_pid() != Some(pid) {
                rouse(pid, window, active);
            }
        });
    }

    /// The window that commands act on, and the element with the keyboard. A sheet or a dialog is
    /// the focused window while it is up.
    fn front(&self) -> Result<(Option<Element>, Option<Element>), AxFailure> {
        self.front_and_windows()
            .map(|front| (front.window, front.focused))
    }

    fn front_and_windows(&self) -> Result<Front, AxFailure> {
        let front = self.own_front()?;
        match self.aside.as_ref().filter(|aside| {
            front.windows.contains(&aside.window) && front.window.as_ref() != Some(&aside.window)
        }) {
            Some(aside) => Ok(Front {
                window: Some(aside.window.clone()),
                has_keyboard: false,
                focused: None,
                ..front
            }),
            None => Ok(front),
        }
    }

    /// The window that the app itself has in use, and the element with the keyboard.
    fn own_front(&self) -> Result<Front, AxFailure> {
        let none = Front {
            window: None,
            has_keyboard: false,
            windows: Vec::new(),
            focused: None,
        };
        let Some(target) = &self.target else {
            return Ok(none);
        };
        let values = target.element.fetch(&self.app_state)?;
        let [focused, main, windows, element] = &values[..] else {
            return Ok(none);
        };
        let own = focused.element().or_else(|| main.element());
        let windows = with_own(windows.elements(), [focused.element(), main.element()]);
        let has_keyboard = own.is_some();
        let hanging = || {
            target
                .app
                .no_dock_icon
                .then(|| menu::panel(&target.element))
                .flatten()
        };
        Ok(Front {
            window: own.or_else(|| windows.first().cloned()).or_else(hanging),
            has_keyboard,
            windows,
            focused: element.element(),
        })
    }

    // Giving way

    /// Notes in a lock file that this process works in the target app, so that a second process
    /// that drives apps this way leaves the app alone instead of mixing its lines with ours.
    fn claim(&mut self) -> Result<(), Stop> {
        let app = &self.target()?.app;
        if self.claims.contains_key(&app.pid) {
            return Ok(());
        }
        let folder = std::env::temp_dir().join("bakadive-claims");
        let open = || {
            std::fs::create_dir_all(&folder)?;
            File::options()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(folder.join(app.pid.to_string()))
        };
        let mut file = open().map_err(|error| {
            Stop::new(format!(
                "cannot note that a script works in {}: {error}",
                app.name
            ))
        })?;
        // SAFETY: a lock on an open file of ours; it ends when the file closes, however the process ends.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            let mut other = String::new();
            let _ = file.read_to_string(&mut other);
            let reason = format!(
                "another script (process {}) is working in {}, so this one leaves it alone",
                other.trim(),
                app.name
            );
            self.halted = Some(reason.clone());
            return Err(Stop::new(reason));
        }
        let noted = file
            .set_len(0)
            .and_then(|()| file.rewind())
            .and_then(|()| write!(file, "{}", std::process::id()));
        noted.map_err(|error| {
            Stop::new(format!(
                "cannot note that a script works in {}: {error}",
                app.name
            ))
        })?;
        self.claims.insert(app.pid, file);
        Ok(())
    }

    fn watch(&self) -> Result<Watch, Stop> {
        Ok(Watch {
            signals: self.signals,
            pid: self.target()?.app.pid,
        })
    }

    /// Runs when a line that changes something begins. While the person uses the target app, the
    /// line waits. A line that types at the keyboard then does not run at all, and neither does it
    /// when the keyboard may not be where the script left it.
    fn before_acting(&mut self, command: &Command) -> Result<(), Stop> {
        let watch = self.watch()?;
        let since = self.known.map_or(Duration::ZERO, |at| at.elapsed());
        let at_keyboard = matches!(
            command,
            Command::Type { field: None, .. } | Command::Key { .. }
        );
        let used_earlier = watch.senses_within(since.max(QUIET)).used_within(since);
        let waited = self.gave_way()?;
        if at_keyboard && (waited || used_earlier) {
            return Err(self.keyboard_in_doubt());
        }
        if used_earlier {
            // What the last line left behind says nothing about the window any more.
            self.pending = None;
        }
        self.check_place(at_keyboard)
    }

    /// Waits while the person uses the target app. Runs when a line begins and again at the moment
    /// it acts, which can be seconds later, after its element appeared. True when the line
    /// waited: the window may not be as the line found it.
    fn gave_way(&mut self) -> Result<bool, Stop> {
        let mut watch = self.watch()?;
        if !watch.senses().used_within(QUIET) {
            return Ok(false);
        }
        self.give_way(&mut watch)?;
        self.pending = None;
        Ok(true)
    }

    /// Why a line that types at the keyboard did not run after the person used the app.
    fn keyboard_in_doubt(&self) -> Stop {
        let name = self.app_name();
        let used = match self.held {
            Some(held) => format!(
                "the person was using {name}, and this line waited {} for them",
                seconds(held)
            ),
            None => format!("the person used {name} after the script last looked at it"),
        };
        self.stop_here(keyboard_doubt(&used, !self.visited.is_empty()))
    }

    /// Waits while the person uses the target app, and stops the goal when they do not stop.
    fn give_way(&mut self, watch: &mut Watch) -> Result<(), Stop> {
        let start = Instant::now();
        let way = presence::give_way(watch);
        let waited = start.elapsed();
        self.held = Some(self.held.unwrap_or_default() + waited);
        // The app may have gone to sleep meanwhile.
        self.woken = None;
        self.keep_awake();
        if matches!(way, Way::Busy(_)) {
            let reason = format!(
                "the person was using {} for {}",
                self.app_name(),
                seconds(waited)
            );
            self.halted = Some(reason.clone());
            return Err(Stop::new(reason));
        }
        Ok(())
    }

    /// Keeps track of the window the script works in. A line that types at the keyboard must not
    /// land in a window that was behind it, after the person closed or minimised the one in
    /// front, nor in a dialog that came up by itself.
    fn check_place(&mut self, at_keyboard: bool) -> Result<(), Stop> {
        let Ok(front) = self.front_and_windows() else {
            return self.check_alive();
        };
        let Some(window) = front.window else {
            return Ok(());
        };
        let name = self.app_name();
        let title = |window: &Element| {
            window
                .get("AXTitle")
                .ok()
                .and_then(|raw| raw.text())
                .unwrap_or_default()
        };
        let minimised = |window: &Element| {
            window
                .get("AXMinimized")
                .ok()
                .and_then(|raw| raw.flag())
                .unwrap_or(false)
        };
        let same = self
            .worked
            .as_ref()
            .is_some_and(|worked| worked.window == window);
        if let Some(worked) = self.worked.as_ref().filter(|_| at_keyboard) {
            let stop = if same {
                (!front.has_keyboard && minimised(&window))
                    .then(|| "was minimised, and takes no keys now".to_owned())
            } else if worked.windows.contains(&window) {
                let closed = !front.windows.contains(&worked.window);
                (closed || minimised(&worked.window)).then(|| {
                    let what = if closed { "closed" } else { "minimised" };
                    format!("was {what}, and the window {:?}, which was behind it, would get the keys now", title(&window))
                })
            } else {
                None
            };
            if let Some(stop) = stop {
                let reason = format!(
                    "the window {:?} of {name}, in which the script was working, {stop}",
                    worked.title
                );
                self.halted = Some(reason.clone());
                return Err(Stop::new(reason));
            }
            let came_up = worked
                .typed_in
                .as_ref()
                .is_some_and(|typed_in| *typed_in != window)
                && !same
                && is_over(&window);
            if came_up {
                let reason = format!(
                    "this came up in {name} by itself after the last line, and has the keyboard now, so the line did not run"
                );
                return Err(self.stop_here(reason));
            }
        }
        if same {
            let worked = self
                .worked
                .as_mut()
                .expect("a window that is the same as the one worked in");
            worked.windows = front.windows;
            worked.typed_in = None;
        } else if !is_over(&window) {
            self.worked = Some(Worked {
                title: title(&window),
                window,
                windows: front.windows,
                typed_in: None,
            });
        } else if let Some(worked) = &mut self.worked {
            worked.typed_in = None;
        }
        Ok(())
    }

    /// A reason with the window as it is now.
    fn stop_here(&self, reason: String) -> Stop {
        match self.snapshot(false, COPY) {
            Ok(Some(snapshot)) => self.stop_near(&snapshot, reason),
            _ => Stop::new(reason),
        }
    }

    /// Types with keys. Stops when the person gets in between: their keys and ours must not mix
    /// in one field.
    fn keys(&mut self, pid: i32, text: &str, into_text: bool, permit: &Permit) -> Result<(), Stop> {
        let mut watch = self.watch()?;
        let signals = self.signals;
        let elsewhere = self.keys_elsewhere();
        // A panel of another process loses keys that follow the first one at once: the first key
        // may bring up a sheet that takes the rest, as "/" does in a save panel, or start the
        // editor of a field. This process cannot see keys arrive there, so each key gets its time,
        // and the first two get the time that a sheet needs.
        let typed = if elsewhere {
            let mut typed = 0;
            for (at, c) in text.char_indices() {
                if self.input.text(
                    pid,
                    &text[at..at + c.len_utf8()],
                    into_text,
                    permit,
                    &mut |_| true,
                ) == 0
                    || watch.senses().used_within(QUIET)
                {
                    break;
                }
                typed += 1;
                std::thread::sleep(if typed <= 2 {
                    SHEET_COMES
                } else {
                    ELSEWHERE / 2
                });
            }
            typed
        } else {
            self.input.text(pid, text, into_text, permit, &mut |event| {
                let limit = Duration::from_millis(500);
                if signals.wait_tap(limit) {
                    signals.wait_delivered(event, limit);
                }
                !watch.senses().used_within(QUIET)
            })
        };
        let all = text.chars().count();
        if typed == all {
            return Ok(());
        }
        self.pending = None;
        if self.input.stopped() {
            return Err(Stop::new(format!(
                "the goal was stopped after this line had typed {typed} of its {all} characters"
            )));
        }
        if let Err(stop) = self.give_way(&mut watch) {
            let reason = format!(
                "{}, after this line had typed {typed} of its {all} characters",
                stop.reason
            );
            self.halted = Some(reason.clone());
            return Err(Stop::new(reason));
        }
        let name = self.app_name();
        Err(self.stop_here(format!(
            "the person began to use {name} while this line typed: it typed {typed} of {all} characters and not the rest. This is the window now"
        )))
    }

    fn front_window(&self) -> Option<Element> {
        self.front().ok()?.0
    }

    /// Makes buttons of the boxes of a page that take a press and hold one short text: a page
    /// builds its buttons from plain elements, and only the browser knows that they can be
    /// pressed. That costs a call for each box, so each is asked once, and a window that has very
    /// many of them is asked for some with each copy.
    fn name_made_buttons(&self, snapshot: &mut Snapshot) {
        const AT_ONCE: usize = 80;
        const KEPT: usize = 1000;
        let boxes = page::button_like(&snapshot.nodes);
        if boxes.is_empty() {
            return;
        }
        let mut known = self.made_buttons.borrow_mut();
        if known.len() > KEPT {
            known.clear();
        }
        let mut asked = 0;
        for index in boxes {
            let element = &snapshot.elements[index];
            let takes = match known.iter().find(|(other, _)| other == element) {
                Some(&(_, takes)) => takes,
                None if asked < AT_ONCE => {
                    asked += 1;
                    let takes = element.actions().iter().any(|action| action == "AXPress");
                    known.push((element.clone(), takes));
                    takes
                }
                None => false,
            };
            if takes {
                page::make_button(&mut snapshot.nodes, index);
            }
        }
    }

    /// Copies the target window; `None` while there is none.
    fn snapshot(&self, all_rows: bool, limit: Duration) -> Result<Option<Arc<Snapshot>>, Stop> {
        let copy = self.front().and_then(|(window, focused)| {
            let Some(window) = window else {
                return Ok(None);
            };
            // While the menu of a page's popup is open, the browser leaves the page out of its
            // window and shows the menu only as the parent of the item with the keyboard.
            let role = |element: &Element| {
                element
                    .get("AXRole")
                    .ok()
                    .and_then(|raw| raw.text())
                    .unwrap_or_default()
            };
            let menu = focused
                .as_ref()
                .filter(|focused| role(focused) == "AXMenuItem")
                .and_then(|item| item.get("AXParent").ok()?.element())
                .filter(|menu| role(menu) == "AXMenu");
            self.reader
                .capture_window(&window, focused.as_ref(), menu.as_ref(), all_rows, limit)
                .map(Some)
        });
        match copy {
            Ok(mut snapshot) => {
                if let Some(now) = &mut snapshot {
                    self.name_made_buttons(now);
                    self.eyes.leave();
                    if picture::is_hollow(&now.nodes)
                        && let Some(window) = input::window_number(&now.elements[0])
                    {
                        let start = Instant::now();
                        self.eyes.fill(now, window);
                        now.took += start.elapsed();
                    }
                    self.drawn
                        .set(now.nodes.last().is_some_and(|node| node.drawn.is_some()));
                }
                if let (Some(now), Some(pending)) = (&snapshot, &self.pending)
                    && let (Some(changed), Some(before)) = (&pending.page_changed, &pending.before)
                    && !changed.get()
                {
                    changed.set(!now.shows_page_of(before));
                }
                if let (Some(now), Some(pending)) = (&snapshot, &self.pending)
                    && let (Some(_), Some(before)) = (&pending.page_changed, &pending.before)
                {
                    pending.turning.set(
                        pending.at.elapsed() < TURNING && page::turning(&before.nodes, &now.nodes),
                    );
                }
                if let Some(now) = &snapshot {
                    self.paged
                        .set(now.nodes.iter().any(|node| node.is("AXWebArea")));
                }
                let at = snapshot
                    .as_ref()
                    .filter(|now| now.has_page())
                    .and_then(|now| page::address(&now.nodes))
                    .filter(|at| !at.trim().is_empty());
                if self.began_at.borrow().is_none() {
                    self.began_at.replace(at.clone());
                }
                self.shown_at.replace(at);
                Ok(snapshot.map(Arc::new))
            }
            Err(_) => self.check_alive().map(|()| None),
        }
    }

    /// Asks an app without windows to show one, once. A window that the last command is still
    /// opening comes first.
    fn ask_for_window(&mut self) {
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.at.elapsed() < pending.limit())
        {
            return;
        }
        // An app in the menu bar shows a window when its icon is used.
        if let Some(target) = self
            .target
            .as_mut()
            .filter(|target| !target.reopened && !target.app.no_dock_icon)
        {
            target.reopened = true;
            apps::reopen(&target.app);
        }
    }

    // Settling

    /// Waits until the app has taken the events we posted and has worked through them.
    fn catch_up(&mut self) {
        let Some(event) = self
            .pending
            .as_mut()
            .and_then(|pending| pending.event.take())
        else {
            return;
        };
        self.wait_until_taken(event);
        self.round_trips();
    }

    fn wait_until_taken(&self, event: i64) {
        let limit = Duration::from_millis(500);
        if self.keys_elsewhere() {
            std::thread::sleep(ELSEWHERE);
        } else if self.signals.wait_tap(limit) {
            self.signals.wait_delivered(event, limit);
        }
    }

    /// The app answers Accessibility calls on its main thread, between events. Its queue may
    /// still gain the last event when the first call arrives, so one answer is not enough.
    fn round_trips(&self) {
        if let Some(target) = &self.target {
            for _ in 0..2 {
                drop(target.element.get("AXFocusedUIElement"));
            }
        }
    }

    /// True when the last action has shown an effect, or has had its time to, and the app is
    /// silent. An app that never falls silent, such as one with a running clock, gets twice the time.
    fn is_settled(&self) -> bool {
        self.pending.as_ref().is_none_or(|pending| {
            let elapsed = pending.at.elapsed();
            let acted = self.acted(pending) || elapsed >= pending.limit();
            let turning = pending.turning.get() && elapsed < TURNING;
            !turning
                && (acted && self.signals.quiet_for() >= QUIET_WINDOW
                    || elapsed >= 2 * pending.limit())
        })
    }

    /// Whether the app has shown that it did something with the action.
    fn acted(&self, pending: &Pending) -> bool {
        pending
            .page_changed
            .as_ref()
            .map_or_else(|| self.signals.changed_since(pending.at), Cell::get)
    }

    /// Whether anything shows that the watched action `pending` did something: the window is
    /// not what it was right before it. What the app reports does not count: a browser reports
    /// that an element took the keyboard and no more, and an app reports what the line before
    /// did some time after the next line began. An action that is not watched is not held to this.
    fn effect_seen(&self, pending: &Pending, now: &Snapshot) -> bool {
        let Some(before) = pending.before.as_ref().filter(|_| pending.watched) else {
            return true;
        };
        if before.is_drawn() || now.is_drawn() {
            return !now.shows_what(before);
        }
        if before.has_page() && now.has_page() {
            return pending.page_changed.as_ref().is_some_and(Cell::get)
                || !now.shows_page_of(before);
        }
        !same_window(&before.nodes, &now.nodes)
    }

    /// Whether `value` can only be the result of the last action: the app reported a change of the
    /// element after the action, or the element shows something else than before it, or did not
    /// exist before it and the app has reported a change.
    fn is_fresh(&self, pending: &Pending, snapshot: &Snapshot, index: usize, value: &str) -> bool {
        if snapshot.nodes[index].drawn.is_some() {
            return pending
                .before
                .as_ref()
                .is_some_and(|before| !select::shows(&before.nodes, value));
        }
        let inside = &snapshot.elements[index..snapshot.nodes[index].end];
        if self
            .signals
            .changed_elements_since(pending.at)
            .iter()
            .any(|changed| inside.contains(changed))
        {
            return true;
        }
        let Some(before) = &pending.before else {
            return false;
        };
        match before.position(&snapshot.elements[index]) {
            Some(then) => tree::read_value(&before.nodes, then) != value,
            None => !snapshot.is_in_long_list(index) && self.acted(pending),
        }
    }

    /// Reads one element again until the app has given the same value three times and is silent.
    fn holds(&self, element: &Element, value: &str) -> bool {
        let start = Instant::now();
        let mut answers = 0;
        loop {
            let seen = self.signals.count();
            let Ok(now) = self.reader.capture(element, None, false, COPY) else {
                return false;
            };
            if now.nodes.is_empty() || tree::read_value(&now.nodes, 0) != value {
                return false;
            }
            answers += 1;
            if answers >= 3
                && (self.signals.quiet_for() >= QUIET_VALUE
                    || start.elapsed() > Duration::from_millis(200))
            {
                return true;
            }
            if answers >= 3 {
                self.signals.wait_after(seen, Duration::from_millis(4));
            }
        }
    }

    /// Waits for the next sign of life after `seen`. Some changes come without a notification, so
    /// it also returns after a while; the pause grows with the cost of reading the window, because
    /// the app cannot work while it answers.
    fn wait_for_news(&mut self, seen: u64, snapshot: Option<&Snapshot>) {
        self.keep_awake();
        let cost = snapshot.map_or(Duration::ZERO, |snapshot| snapshot.took * 2);
        self.signals.wait_after(
            seen,
            cost.clamp(Duration::from_millis(20), Duration::from_millis(150)),
        );
    }

    // Finding elements

    /// Waits until the window has the element that `selector` names.
    fn locate(
        &mut self,
        selector: &Selector,
        purpose: Purpose,
    ) -> Result<(Arc<Snapshot>, usize), Stop> {
        self.locate_among(selector, purpose, None)
    }

    /// What stands at a place of the picture that the model was shown.
    fn locate_at(
        &mut self,
        at: (u16, u16),
        name: &str,
        purpose: Purpose,
    ) -> Result<(Arc<Snapshot>, usize), Stop> {
        if name.trim().is_empty() && purpose == Purpose::Click {
            return Err(Stop::new(
                "say what stands there after the place: click at 192,250 \"Name\"",
            ));
        }
        // Without the texts of the picture, the line's own name for the field is what tells.
        if purpose == Purpose::Click {
            self.pressed_a_secret = picture::names_a_secret(name);
        }
        let snapshot = self
            .snapshot(false, COPY)?
            .ok_or_else(|| Stop::new("there is no window to press in"))?;
        let mut copy = Snapshot::clone(&snapshot);
        match self.eyes.spot(&mut copy, at, name) {
            Some(index) => Ok((Arc::new(copy), index)),
            None => Err(self.stop_near(
                &snapshot,
                "this window tells its elements: a line names them, and gives no place".into(),
            )),
        }
    }

    /// As `locate`. Of several elements that fit, `can` keeps those that the command can act on:
    /// when one is left, it is the one that the line means.
    fn locate_among(
        &mut self,
        selector: &Selector,
        purpose: Purpose,
        can: Option<&dyn Fn(&Snapshot, usize) -> bool>,
    ) -> Result<(Arc<Snapshot>, usize), Stop> {
        self.catch_up();
        if purpose == Purpose::Click {
            self.pressed_a_secret = false;
        }
        if let Some(at) = selector.at {
            return self.locate_at(at, &selector.name, purpose);
        }
        let guessed = !selector.name.is_empty()
            && self
                .shown
                .as_ref()
                .is_some_and(|shown| !shown.contains(&selector.name));
        let started = Instant::now();
        let deadline = started + if guessed { GUESS_PATIENCE } else { PATIENCE };
        loop {
            let seen = self.signals.count();
            let settled = self.is_settled();
            let late = Instant::now() >= deadline;
            let mut snapshot = self.snapshot(false, COPY)?;
            let mut found = Found::Nothing;
            if let Some(visible) = &snapshot {
                found = select::find(&visible.nodes, selector, purpose);
                // A click that found only a text which cannot be pressed may be for a row out of
                // view that holds the same words.
                // And a click on a row may be for a row of the same name in a list that is cut.
                let on_row =
                    matches!(found, Found::One { index, .. } if visible.nodes[index].is("AXRow"));
                let loose = purpose == Purpose::Click
                    && (on_row || matches!(found, Found::One { control: false, .. }));
                if (loose || matches!(found, Found::Nothing | Found::Many(_))) && visible.partial {
                    let whole = self.snapshot(true, COPY)?;
                    if let Some(whole) = whole {
                        let among_all = select::find(&whole.nodes, selector, purpose);
                        if !loose
                            || matches!(
                                among_all,
                                Found::One { control: true, .. } | Found::Many(_)
                            )
                        {
                            found = among_all;
                            snapshot = Some(whole);
                        }
                    }
                }
            } else {
                self.ask_for_window();
            }
            let Some(snapshot) = snapshot else {
                let icon = if settled || late {
                    self.only_icon()
                } else {
                    None
                };
                if late || icon.is_some() {
                    return Err(Stop::near(
                        format!("{} has no window", self.target()?.app.name),
                        icon.unwrap_or_default(),
                    ));
                }
                self.wait_for_news(seen, None);
                continue;
            };
            if found == Found::Nothing {
                found = self.find_translated(&snapshot, selector, purpose);
            }
            // Only in a window at rest: while a page changes, the button may be on its way.
            if found == Found::Nothing && purpose == Purpose::Click && (settled || late) {
                found = select::find_of_other_kind(&snapshot.nodes, selector);
            }
            if found == Found::Nothing
                && purpose != Purpose::Type
                && (settled || late)
                && snapshot.is_drawn()
            {
                found = select::find_misread(&snapshot.nodes, selector);
            }
            if purpose == Purpose::Click
                && let Some(other) = select::whole_of_other_kind(&snapshot.nodes, selector, &found)
            {
                found = other;
            }
            // A script that is kept runs before anyone has seen the window, and a page draws its
            // parts one after another: a control that has the name only as a part of its own is
            // not taken while the one with the whole name may still come.
            if let (&Found::One { index, .. }, None, false, true) =
                (&found, &self.shown, late, snapshot.has_page())
                && self.goal_began.is_some_and(|at| at.elapsed() < FIRST_DRAW)
                && !selector.name.is_empty()
                && !select::has_whole_name(&snapshot.nodes[index], &selector.name)
            {
                found = Found::Nothing;
            }
            if let (Found::Many(candidates), Some(can)) = (&found, can) {
                let able: Vec<usize> = candidates
                    .iter()
                    .copied()
                    .filter(|&index| can(&snapshot, index))
                    .collect();
                if let [index] = able[..] {
                    found = Found::One {
                        index,
                        control: true,
                    };
                }
            }
            // Controls that carry one name are told apart by what stands around them.
            let mut alike = Vec::new();
            if matches!(purpose, Purpose::Click | Purpose::Type) && found != Found::Nothing {
                (found, alike) = self.tell_apart(
                    &snapshot,
                    selector,
                    purpose,
                    found,
                    if late { PATIENCE } else { started.elapsed() },
                )?;
            }
            // Of several on a page, the only one in its main part is meant: the others are the
            // look-alikes that stand around it.
            if let (Found::Many(candidates), None) = (&found, selector.index)
                && let Some(index) = page::only_in_main(&snapshot.nodes, candidates)
            {
                found = Found::One {
                    index,
                    control: true,
                };
            }
            // A read takes the first of several: on a page, the first in its main part.
            if let (&Found::One { index, .. }, None, Purpose::Read, true) =
                (&found, selector.index, purpose, snapshot.has_page())
                && let Some(inside) = page::read_in_main(
                    &snapshot.nodes,
                    index,
                    &select::read_targets(&snapshot.nodes, selector),
                )
            {
                found = Found::One {
                    index: inside,
                    control: true,
                };
            }
            if let (&Found::One { index, .. }, None, Purpose::Read, true, false) =
                (&found, selector.index, purpose, snapshot.has_page(), late)
                && page::read_too_early(&snapshot.nodes, index, &selector.name)
            {
                found = Found::Nothing;
            }
            // Of several texts of a page, a click means the one that the page lets a person press.
            if let (Found::Many(candidates), None, Purpose::Click, true) =
                (&found, selector.index, purpose, snapshot.has_page())
            {
                let takes_press = |index: usize| {
                    snapshot.elements[index]
                        .actions()
                        .iter()
                        .any(|action| action == "AXPress")
                };
                if let Some(index) = page::only_pressed(&snapshot.nodes, candidates, &takes_press) {
                    found = Found::One {
                        index,
                        control: true,
                    };
                }
            }
            match &found {
                &Found::One { index, control } => {
                    let usable = snapshot.nodes[index].enabled
                        || matches!(purpose, Purpose::Read | Purpose::Scroll);
                    if usable
                        && (settled || late || control && !self.may_be_left_over(&snapshot, index))
                    {
                        if purpose != Purpose::Read {
                            check_wall(&snapshot.nodes, Some(index))?;
                        }
                        return Ok((snapshot, index));
                    }
                    if late {
                        return Err(self.stop_near(
                            &snapshot,
                            format!("{} is disabled", outline::describe(&snapshot.nodes, index)),
                        ));
                    }
                }
                Found::Many(candidates) if (settled || late) && !alike.is_empty() => {
                    let reason = format!(
                        "ambiguous: {} elements match {:?}. Each is listed with what stands around it: pick the one that the goal means with its #n",
                        candidates.len(),
                        selector.name
                    );
                    return Err(Stop::near(
                        reason,
                        alike::listing(&snapshot.nodes, candidates, &alike),
                    ));
                }
                Found::Many(candidates) if settled || late => {
                    let list: Vec<String> = candidates
                        .iter()
                        .take(12)
                        .enumerate()
                        .map(|(at, &index)| {
                            format!("#{} {}", at + 1, outline::describe(&snapshot.nodes, index))
                        })
                        .collect();
                    let reason = format!(
                        "ambiguous: {} elements match {:?}; add #n, a kind, or in \"Text\" with a text of its row or box",
                        candidates.len(),
                        selector.name
                    );
                    return Err(Stop::near(reason, list.join("\n")));
                }
                Found::Nothing if late => {
                    let role = selector.role.as_deref().unwrap_or("element");
                    let empty = selector.name.starts_with("part ")
                        && snapshot.nodes.iter().any(|node| node.is(picture::PANE));
                    return Err(self.stop_near(
                        &snapshot,
                        if empty {
                            format!(
                                "{:?} shows nothing now: what was open there is closed. Click the row of what the goal names in the list beside it once, which opens it again",
                                selector.name
                            )
                        } else {
                            format!("no {role} named {:?} appeared in 3 seconds", selector.name)
                        },
                    ));
                }
                _ => {}
            }
            self.wait_for_news(seen, Some(&snapshot));
        }
    }

    /// Decides among the controls that carry the name of `selector`, for a line that acts.
    /// Returns what the line means, and every element with the name in the order that `#n`
    /// counts them. A line that picks a control inside an advertisement with `#n` fails, unless
    /// the goal asks for one: the number says where a control stands, not what it is.
    /// Every element that carries the name of `selector`, in the order that `#n` counts them,
    /// each with whether a click on it lands on a control. Most names are on one control: the
    /// second look finds nothing, and that is all.
    fn named_like(
        &self,
        nodes: &[Node],
        selector: &Selector,
        purpose: Purpose,
    ) -> Vec<(usize, bool)> {
        const MOST: u32 = 60;
        let nth = |position: u32| match select::find(
            nodes,
            &Selector {
                index: Some(position),
                ..selector.clone()
            },
            purpose,
        ) {
            Found::One { index, control } => Some((index, control)),
            _ => None,
        };
        (1..=MOST).map_while(nth).collect()
    }

    fn tell_apart(
        &self,
        snapshot: &Snapshot,
        selector: &Selector,
        purpose: Purpose,
        found: Found,
        waited: Duration,
    ) -> Result<(Found, Vec<usize>), Stop> {
        // How long a line waits for a disabled control while a look-alike of it is enabled: an
        // app holds a button back for about a second while a note lies over it.
        const HELD_BACK: Duration = Duration::from_millis(1500);
        let Some(goal) = self.said() else {
            return Ok((found, Vec::new()));
        };
        let nodes = &snapshot.nodes;
        let ranked = self.named_like(nodes, selector, purpose);
        let all: Vec<usize> = ranked.iter().map(|&(index, _)| index).collect();
        if all.len() < 2 {
            return Ok((found, Vec::new()));
        }
        if let (Some(position), Found::One { index, .. }) = (selector.index, &found) {
            // A number counts controls with one name. Where the name of the line is only a part
            // of names that differ, the number would pick one of them by its place, so the line
            // is first told what they are.
            if !selector.name.is_empty()
                && !alike::one_name(nodes, &all)
                && !self.listed.borrow().contains(&selector.name)
            {
                self.listed.borrow_mut().push(selector.name.clone());
                let reason = format!(
                    "no control here is named just {:?}: {} controls have it as a part of their names, and #{position} would take one of them by its place. They are listed: write the whole name of the one that the goal means",
                    selector.name,
                    all.len()
                );
                return Err(Stop::near(reason, alike::listing(nodes, &all, &all)));
            }
            // A number that the model wrote before it was told what stands around each control
            // is a guess by place. The control of a caption that the goal does not say is not
            // pressed on such a guess while another of the name stands without a caption.
            let captioned = |at: usize| alike::foreign_caption(nodes, at, &all, &goal);
            // The refusal holds for as long as its reason does: a line that is written again
            // is refused again, because the control is the same look-alike the second time.
            if let Some(caption) = captioned(*index).filter(|_| alike::one_name(nodes, &all)) {
                let free: Vec<usize> = all
                    .iter()
                    .copied()
                    .filter(|&other| captioned(other).is_none())
                    .collect();
                if !free.is_empty() {
                    let again = self.listed.borrow().contains(&selector.name);
                    if !again {
                        self.listed.borrow_mut().push(selector.name.clone());
                    }
                    let reason = caption_refusal(position, &selector.name, &caption, again);
                    return Err(Stop::near(reason, alike::listing(nodes, &free, &all)));
                }
            }
            let Some(mark) =
                alike::ad_mark(nodes, *index, &all).filter(|_| !alike::asks_for_ads(&goal))
            else {
                return Ok((found, all));
            };
            let others: Vec<usize> = all
                .iter()
                .copied()
                .filter(|&other| alike::ad_mark(nodes, other, &all).is_none())
                .collect();
            let reason = format!(
                "#{position} of {:?} is inside an advertisement ({mark:?}), and the goal does not ask for one. The others are listed with what stands around them",
                selector.name
            );
            return Err(Stop::near(reason, alike::listing(nodes, &others, &all)));
        }
        // A control that is disabled now may be the one that is meant: a page or an app holds its
        // main button back for a moment, and a look-alike beside it stays enabled. So the rules
        // look at both, and only when they do not tell is the enabled one taken, after a wait.
        // A row of an app's list is chosen in view or out of it.
        let rank = |&(index, control): &(usize, bool)| {
            (
                control,
                nodes[index].on_screen || nodes[index].is("AXRow") && select::in_app(nodes, index),
            )
        };
        let top = ranked.iter().map(rank).max();
        let candidates: Vec<usize> = ranked
            .iter()
            .filter(|one| Some(rank(one)) == top)
            .map(|&(index, _)| index)
            .collect();
        let control = top.is_some_and(|(control, _)| control);
        // Rows of two lists that say one name are two things, as a folder in the sidebar and in
        // the list of files: a click opens the one and selects the other. What stands around
        // them does not tell which a line means, so the line must.
        if rows_of_several_lists(nodes, &candidates) {
            self.listed.borrow_mut().push(selector.name.clone());
            return Ok((Found::Many(candidates), all));
        }
        // A line that names no control gets no help from the words around one: the text before a
        // nameless field is its name, and the goal may say that name for another value.
        let asked = if selector.name.is_empty() {
            ""
        } else {
            goal.as_str()
        };
        Ok(match alike::choose(nodes, &candidates, &all, asked) {
            alike::Choice::One(index) => (Found::One { index, control }, all),
            alike::Choice::Many(kept) => {
                self.listed.borrow_mut().push(selector.name.clone());
                let enabled: Vec<usize> = kept
                    .iter()
                    .copied()
                    .filter(|&index| nodes[index].enabled)
                    .collect();
                match enabled[..] {
                    _ if enabled.is_empty() || enabled.len() == kept.len() => {
                        (Found::Many(kept), all)
                    }
                    _ if waited < HELD_BACK => (Found::Nothing, all),
                    [index] => (Found::One { index, control }, all),
                    _ => (Found::Many(enabled), all),
                }
            }
            alike::Choice::OnlyAds => {
                let reason = format!(
                    "each {:?} here is inside an advertisement, and the goal does not ask for one: the control that the goal means has another name, or is not in view",
                    selector.name
                );
                return Err(self.stop_near(snapshot, reason));
            }
        })
    }

    fn find_translated(
        &mut self,
        snapshot: &Snapshot,
        selector: &Selector,
        purpose: Purpose,
    ) -> Found {
        for name in self.translations(&selector.name) {
            let found = select::find(
                &snapshot.nodes,
                &Selector {
                    name,
                    ..selector.clone()
                },
                purpose,
            );
            if found != Found::Nothing {
                return found;
            }
        }
        Found::Nothing
    }

    fn translations(&mut self, name: &str) -> Vec<String> {
        let Some(target) = &mut self.target else {
            return Vec::new();
        };
        let path = &target.app.path;
        target
            .translations
            .entry(name.to_owned())
            .or_insert_with(|| translate::translations(path, name))
            .clone()
    }

    /// After a step to other content, a control that was already there may belong to the content
    /// that is about to go away.
    fn may_be_left_over(&self, snapshot: &Snapshot, index: usize) -> bool {
        self.pending.as_ref().is_some_and(|pending| {
            pending.turning.get() && pending.at.elapsed() < TURNING
                || pending.at.elapsed() < pending.doubt
                    && !self.acted(pending)
                    && pending
                        .before
                        .as_ref()
                        .is_some_and(|before| before.position(&snapshot.elements[index]).is_some())
        })
    }

    fn stop_near(&self, snapshot: &Snapshot, reason: String) -> Stop {
        let app = self.target.as_ref().map_or("", |target| &target.app.name);
        // `snapshot` may hold every row of a long list, which would leave no room for the rest.
        let visible = self.snapshot(false, COPY).ok().flatten();
        let nodes = &visible.as_deref().unwrap_or(snapshot).nodes;
        Stop::near(reason, self.outline_of(app, nodes, &NEARBY))
    }

    // Commands

    fn open(&mut self, name: &str, gate: &mut Gate) -> Result<Outcome, Stop> {
        self.open_within(name, LAUNCH, gate)
    }

    fn open_within(
        &mut self,
        name: &str,
        limit: Duration,
        gate: &mut Gate,
    ) -> Result<Outcome, Stop> {
        if let Some(app) = apps::find_running(name) {
            self.aim(app, PATIENCE)?;
            self.present_if_asked(gate)?;
            return Ok(Outcome::Done);
        }
        let path = apps::find_installed(name).ok_or_else(|| {
            Stop::near(
                format!("no app named {name:?} is installed"),
                running_line(&apps::running()),
            )
        })?;
        let permit = match self.allowed.iter().find(|(allowed, _)| *allowed == path) {
            Some((_, permit)) => permit.clone(),
            None => {
                let permit =
                    Permit::to_open(gate, &apps::name_of(&path)).map_err(Stop::for_person)?;
                self.allowed.push((path.clone(), permit.clone()));
                permit
            }
        };
        let start = Instant::now();
        let pid = apps::launch(&path, &permit)
            .map_err(|error| Stop::new(format!("{name} did not open: {error}")))?;
        let app = loop {
            if let Some(app) = apps::running()
                .into_iter()
                .find(|app| app.pid == pid || app.path == path)
            {
                break app;
            }
            if start.elapsed() > limit {
                return Err(Stop::new(format!("{name} quit while it was starting")));
            }
            self.signals
                .wait_after(self.signals.count(), Duration::from_millis(4));
        };
        self.aim(app, limit)?;
        self.await_window()?;
        self.pending = Some(Pending::new(Kind::Change, Instant::now()));
        self.present_if_asked(gate)?;
        Ok(Outcome::Done)
    }

    /// Brings the target app to the front when the goal is to open it and nothing else, or asks
    /// for that in words. No other goal takes the front from the person.
    fn present_if_asked(&mut self, gate: &mut Gate) -> Result<(), Stop> {
        let app = &self.target()?.app;
        let names = [
            app.name.as_str(),
            app.localized.as_str(),
            app.bundle_id.as_str(),
        ];
        if !self.goal.as_ref().is_some_and(|goal| {
            guard::only_opens(goal, &names) || guard::asks_in_front(goal, &names)
        }) {
            return Ok(());
        }
        let app = app.clone();
        if self.only_icon().is_some() {
            return self.show_icon_menu(gate);
        }
        let permit = Permit::to_open(gate, &app.localized).map_err(Stop::for_person)?;
        apps::present(&app, &permit).map_err(|error| {
            Stop::new(format!(
                "{} did not come to the front: {error}",
                app.localized
            ))
        })
    }

    /// Opens the menu or the panel of the app's icon in the menu bar for the person: the app has
    /// nothing else to show, and to bring it to the front would only take the keyboard away.
    fn show_icon_menu(&mut self, gate: &mut Gate) -> Result<(), Stop> {
        let Some(icon) = self
            .target
            .as_ref()
            .and_then(|target| menu::first_icon(&target.element))
        else {
            return Ok(());
        };
        let reach = Reach {
            role: "AXMenuBarItem".into(),
            name: menu::ICON.into(),
            ..Reach::app(Act::Click, &self.app_name())
        };
        let Answer::Go(permit) = self.permit(gate, reach)? else {
            return Ok(());
        };
        // The app answers only when the menu closes again.
        icon.set_timeout(0.4);
        match icon.perform("AXPress", &permit) {
            Ok(()) | Err(AxFailure::NoAnswer) => Ok(()),
            Err(_) => Err(Stop::new("the icon in the menu bar takes no press")),
        }
    }

    /// Waits until the target app shows a window with something in it. Some apps, TextEdit among
    /// them, open no window when they start in the background, so this gives up after a while;
    /// later commands ask for a window if they need one.
    fn await_window(&mut self) -> Result<(), Stop> {
        let ready = Instant::now() + Duration::from_millis(1500);
        loop {
            let seen = self.signals.count();
            let snapshot = self.snapshot(false, COPY)?;
            if snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.nodes.len() > 1)
                || Instant::now() > ready
                || self.only_icon().is_some()
            {
                return Ok(());
            }
            self.wait_for_news(seen, snapshot.as_deref());
        }
    }

    /// What a model is told of an app that is an icon in the menu bar and shows no window now.
    fn only_icon(&self) -> Option<String> {
        const MENUS: usize = 600;
        let target = self
            .target
            .as_ref()
            .filter(|target| target.app.no_dock_icon)?;
        if self.front_window().is_some() || !menu::has_icon(&target.element) {
            return None;
        }
        let name = &target.app.name;
        let menus = menu::render(
            name,
            &menu::list(&target.element, self.goal.as_deref().unwrap_or("")),
            MENUS,
        );
        Some(format!(
            "app {name:?} runs as an icon in the menu bar. It has no window now, and that is no fault: its commands are in the menu of the icon, as menu \"{} > Settings\", and a command may open a window. A command that ran and shows no window has worked all the same: never choose it a second time, end with say. A goal that only opens the app is done\n{menus}",
            menu::ICON
        ))
    }

    fn click(&mut self, selector: &Selector, gate: &mut Gate) -> Result<Outcome, Stop> {
        let mut tries = 0;
        loop {
            let (snapshot, index) = self.locate(selector, Purpose::Click)?;
            if self.gave_way()? {
                continue;
            }
            self.check_press(&snapshot, index)?;
            self.note_row(&snapshot, index, selector);
            if snapshot.nodes[index].drawn.is_some()
                && let (Some(goal), Some(name)) = (self.said(), snapshot.nodes[index].value_text())
                && let Some(other) = select::other_name(&goal, &name)
            {
                return Err(Stop::new(format!(
                    "the goal says {other:?} and this says {name:?}, which is another name. It was not pressed. Look for {other:?}, by a search too; if it is not there, end with stop and say that there is no {other:?}"
                )));
            }
            // The one item inside a closed popup of a page is the option that the popup shows:
            // it is chosen already, and a press on it leaves the popup with no option at all.
            if page::shown_option(&snapshot.nodes, index) && snapshot.page_of(index).is_some() {
                return Ok(Outcome::Done);
            }
            match snapshot.nodes[index].is("AXMenuItem") {
                true => self.check_option(&snapshot, index)?,
                false => self.opened = None,
            }
            let Answer::Go(permit) =
                self.permit(gate, self.reach(Act::Click, &snapshot.nodes, index))?
            else {
                continue;
            };
            let kind = match snapshot.nodes[index].role.as_str() {
                "AXRow" | "AXCell" | "AXLink" | "AXRadioButton" | "AXMenuItem" => Kind::Navigation,
                _ => Kind::Change,
            };
            let at = Instant::now();
            let posted = self.input.posted;
            let shown = picture::shown_already(&snapshot.nodes, index);
            let drawn = snapshot.nodes[index].drawn.is_some();
            if drawn && self.come_out(&permit)? {
                // The window may show something else than the one that nobody saw did.
                continue;
            }
            let before = drawn.then(|| self.eyes.state()).flatten();
            match self.press(&snapshot, index, &permit) {
                Ok(()) => {
                    if let Some(before) = before
                        && shown.is_none()
                    {
                        self.see_through(&snapshot, index, before, &permit)?;
                    }
                    if shown.is_some_and(|part| self.press_closed(&part)) {
                        // The row stands where it was. A failure leaves the part empty, which
                        // the next line tells.
                        self.press(&snapshot, index, &permit).ok();
                    }
                    if snapshot.nodes[index].takes_text()
                        && row_to_select(&snapshot, index).is_none()
                    {
                        let pressed = &snapshot.elements[index];
                        self.await_keyboard_at(|now| now == Some(pressed));
                    }
                    let of_page = snapshot.nodes[index].is("AXMenuItem")
                        && (snapshot.menu.is_some() || snapshot.has_page());
                    if snapshot.nodes[index].is("AXPopUpButton")
                        && snapshot.page_of(index).is_some()
                    {
                        self.opened = Some((
                            snapshot.elements[index].clone(),
                            snapshot.nodes[index].name().to_owned(),
                        ));
                    }
                    if of_page {
                        let loose = snapshot.menu.is_some_and(|menu| index > menu);
                        self.await_choice(
                            &snapshot.elements[index],
                            snapshot.nodes[index].name(),
                            at,
                            loose,
                            &permit,
                        );
                    } else if let Some(popup) = popup_of(&snapshot.nodes, index) {
                        self.await_shown(
                            &snapshot.elements[popup],
                            snapshot.nodes[popup].value_text().as_deref().map(str::trim),
                            snapshot.nodes[index].name().trim(),
                            at,
                        );
                    }
                    let event = (self.input.posted > posted).then_some(self.input.posted);
                    let mut pending = Pending {
                        before: Some(snapshot.clone()),
                        event,
                        watched: true,
                        ..Pending::new(kind, at)
                    };
                    self.in_vain = false;
                    self.pressed = Some(selector.clone());
                    self.reached = self.row_reached(&snapshot, index);
                    pending.page_changed = snapshot.page_of(index).map(|_| Cell::new(false));
                    self.button_pressed = Some(at).filter(|_| {
                        snapshot.page_of(index).is_some() && page::may_ask(&snapshot.nodes[index])
                    });
                    let fields = self
                        .button_pressed
                        .map(|_| form_fields(&snapshot.nodes, index))
                        .unwrap_or_default();
                    self.sent =
                        Some((snapshot.elements[index].clone(), fields)).filter(|(_, fields)| {
                            fields.iter().any(|(_, holds)| !holds.trim().is_empty())
                        });
                    if snapshot.nodes[index].is("AXRow") && snapshot.nodes[index].selected {
                        // Usually the content is there already, but the click may lead back to its start.
                        pending.doubt = Duration::from_millis(150);
                    }
                    self.pending = Some(pending);
                    return Ok(Outcome::Done);
                }
                Err(AxFailure::Gone) if tries < 3 => tries += 1,
                Err(_) => {
                    let what = outline::describe(&snapshot.nodes, index);
                    return Err(self.stop_near(&snapshot, format!("{what} cannot be clicked")));
                }
            }
        }
    }

    /// Sees to it that a press in a window that draws itself did something. An app may ignore a
    /// press while it is not in front and tell nobody: then it comes to the front and the press
    /// is made again.
    fn see_through(
        &mut self,
        snapshot: &Snapshot,
        index: usize,
        before: Pixels,
        permit: &Permit,
    ) -> Result<(), Stop> {
        let place = center(&snapshot.nodes[index].frame);
        if self.answers(&before, place) {
            return Ok(());
        }
        let name = snapshot.nodes[index].value_text().unwrap_or_default();
        let app = self.target()?.app.clone();
        let in_list = self.eyes.is_in_list(&before, place);
        let mut state = before;
        if input::front_pid() != Some(app.pid) {
            self.come_forward(permit)?;
            if !in_list && guard::commits(&name) {
                return Err(self.stop_here(format!(
                    "the press on {name:?} showed no effect while {} was behind other windows. The app is in front now. It was not pressed again, as it may have worked: look whether it did",
                    app.name
                )));
            }
            state = self.eyes.state().unwrap_or(state);
            self.press(snapshot, index, permit)
                .map_err(|_| Stop::new(format!("{name:?} cannot be clicked")))?;
            if self.answers(&state, place) {
                if let Some(target) = &mut self.target {
                    target.only_in_front = true;
                }
                return Ok(());
            }
        }
        if in_list {
            return Err(self.stop_here(format!(
                "the press on {name:?} changed nothing in the window. It is open already, or the app did not take the press: look which it is before you type"
            )));
        }
        Ok(())
    }

    /// Waits until a press at `place` shows something, or has had its time to.
    fn answers(&self, before: &Pixels, place: CGPoint) -> bool {
        const TIME: Duration = Duration::from_millis(700);
        let at = Instant::now();
        loop {
            std::thread::sleep(Duration::from_millis(30));
            if self.eyes.answered(before, place) {
                return true;
            }
            if at.elapsed() > TIME {
                return false;
            }
        }
    }

    /// Brings a window that draws itself to the front when it would not take input where it is: an
    /// app may keep each press and key for a covered window until the window is seen, and do them
    /// all then. True when the window was brought there.
    fn come_out(&mut self, permit: &Permit) -> Result<bool, Stop> {
        let target = self.target()?;
        let away = input::front_pid() != Some(target.app.pid);
        let comes = away && (target.only_in_front || self.eyes.is_hidden());
        if comes {
            self.come_forward(permit)?;
        }
        Ok(comes)
    }

    /// Brings the app to the front once the person has let go of the keys and the mouse: what they
    /// type must not land in it.
    fn come_forward(&mut self, permit: &Permit) -> Result<(), Stop> {
        const LET_GO: Duration = Duration::from_secs(2);
        const PATIENCE: Duration = Duration::from_secs(20);
        const ARRIVES: Duration = Duration::from_secs(3);
        let app = self.target()?.app.clone();
        let start = Instant::now();
        while input::hardware_idle() < LET_GO {
            if self.input.stopped() || start.elapsed() > PATIENCE {
                return Err(Stop::new(format!(
                    "{} takes clicks only in front, and the person was at the keyboard or the mouse, so it was not brought there",
                    app.name
                )));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        apps::present(&app, permit).map_err(|error| {
            Stop::new(format!("{} did not come to the front: {error}", app.name))
        })?;
        let asked = Instant::now();
        while input::front_pid() != Some(app.pid) {
            if asked.elapsed() > ARRIVES {
                return Err(Stop::new(format!("{} did not come to the front", app.name)));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        // The window draws itself once more as the active one.
        std::thread::sleep(Duration::from_millis(250));
        Ok(())
    }

    /// Whether a press on the row of what was open has emptied the part that showed it. A chat
    /// app takes such a press as closing the chat.
    fn press_closed(&mut self, part: &str) -> bool {
        // Longer than the time within which two presses are a double click, with the copy.
        std::thread::sleep(Duration::from_millis(400));
        self.snapshot(false, COPY)
            .ok()
            .flatten()
            .is_some_and(|now| {
                now.nodes.iter().any(|node| node.is(picture::PANE))
                    && !now.nodes.iter().any(|node| node.title == part)
            })
    }

    /// A press on an option in the menu of a page's popup takes effect about 350 ms later, when
    /// the menu has shown the choice and closes; anything done to the page before that closes the
    /// menu with nothing chosen. Then the popup shows the option. While the menu is open the page
    /// answers no call, so only the option and the app are asked.
    ///
    /// When the browser has taken the page out of its window for the time the menu is open, and
    /// the menu was found through the option with the keyboard (`loose`), the press only marks the
    /// option, and Return takes it.
    fn await_choice(
        &mut self,
        option: &Element,
        words: &str,
        pressed: Instant,
        loose: bool,
        permit: &Permit,
    ) {
        let Some((app, pid)) = self
            .target
            .as_ref()
            .map(|target| (target.element.clone(), target.app.pid))
        else {
            return;
        };
        if loose {
            let marked = || {
                app.get("AXFocusedUIElement")
                    .ok()
                    .and_then(|raw| raw.element())
                    .is_some_and(|focused| focused == *option)
            };
            while !marked() && pressed.elapsed() < Duration::from_millis(300) {
                self.signals
                    .wait_after(self.signals.count(), Duration::from_millis(10));
            }
            self.input
                .chord(pid, chord::parse("return").expect("a valid chord"), permit);
        }
        // An option of a menu that has closed has no attributes, in most cases.
        while !self.signals.menu_closed_since(pressed)
            && option.get("AXSelected").is_ok()
            && pressed.elapsed() < Duration::from_millis(1200)
        {
            self.signals
                .wait_after(self.signals.count(), Duration::from_millis(15));
        }
        let Some((popup, _)) = self.opened.take() else {
            return;
        };
        let closed = Instant::now();
        let shown = || {
            popup
                .get("AXValue")
                .ok()
                .and_then(|raw| raw.text())
                .is_some_and(|now| tree::clean(&now).trim() == words)
        };
        while !shown() && closed.elapsed() < Duration::from_millis(500) {
            self.signals
                .wait_after(self.signals.count(), Duration::from_millis(15));
        }
    }

    fn press(
        &mut self,
        snapshot: &Snapshot,
        index: usize,
        permit: &Permit,
    ) -> Result<(), AxFailure> {
        let element = &snapshot.elements[index];
        let node = &snapshot.nodes[index];
        if node.drawn.is_some() {
            return self.point_at(snapshot, index, permit);
        }
        let pressed = match node.role.as_str() {
            "AXRow" if node.selected => Err(AxFailure::Refused),
            "AXRow" => select_row(snapshot, index, permit),
            // A click on a name in a list selects its row, as a person's click does: the next
            // click on it, or a text typed into it, edits it.
            "AXTextField" | "AXTextArea" | "AXComboBox" => match row_to_select(snapshot, index) {
                Some(row) => select_row(snapshot, row, permit)
                    .or_else(|_| element.set_flag("AXFocused", true, permit)),
                None => element.set_flag("AXFocused", true, permit),
            },
            role => {
                if matches!(role, "AXPopUpButton" | "AXMenuButton") {
                    // The call returns only when the menu closes, or at this limit.
                    element.set_timeout(0.25);
                }
                element.perform("AXPress", permit).or_else(|failure| {
                    let actions = if failure == AxFailure::Refused {
                        element.actions()
                    } else {
                        return Err(failure);
                    };
                    let other = ["AXPick", "AXConfirm", "AXOpen"]
                        .into_iter()
                        .find(|action| actions.iter().any(|name| name == action));
                    other.map_or(Err(AxFailure::Refused), |action| {
                        element.perform(action, permit)
                    })
                })
            }
        };
        match pressed {
            // A press that opens a menu or a modal dialog answers only when that is over.
            Err(AxFailure::NoAnswer) => Ok(()),
            Err(AxFailure::Refused) => self.point_at(snapshot, index, permit),
            result => result,
        }
    }

    /// Clicks the middle of an element with a pointer event sent to the app alone.
    fn point_at(
        &mut self,
        snapshot: &Snapshot,
        index: usize,
        permit: &Permit,
    ) -> Result<(), AxFailure> {
        let window = snapshot.nodes[0].frame;
        let element = &snapshot.elements[index];
        let mut frame = snapshot.nodes[index].frame;
        let clip = snapshot.nodes[index]
            .parent
            .map_or(window, |parent| snapshot.nodes[parent].clip);
        if !contains(&clip, center(&frame)) {
            element
                .perform("AXScrollToVisible", permit)
                .or_else(|_| scroll_to(snapshot, index, permit))?;
            frame = element.get("AXFrame")?.rect().ok_or(AxFailure::Refused)?;
            if !contains(&clip, center(&frame)) {
                return Err(AxFailure::Refused);
            }
        }
        let number = input::window_number(&snapshot.elements[0]).ok_or(AxFailure::Refused)?;
        let pid = self
            .target
            .as_ref()
            .map(|target| target.app.pid)
            .ok_or(AxFailure::Gone)?;
        self.input
            .click(pid, center(&frame), number, window, permit);
        Ok(())
    }

    /// Makes sure that keys we post reach the target window. Returns the process that takes them.
    fn take_keyboard(&mut self) -> Result<i32, Stop> {
        // Keys go to the window that has the app's keyboard: the one that a line chose must have it by now.
        self.bring_aside();
        let target = self.target()?;
        let pid = target.app.pid;
        // A text that follows a text goes to the same place, and asking would wait for the app to
        // work through the keys before. A chord may have opened a panel that another process draws.
        let typing = self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.event.is_some() && pending.kind == Kind::Typing);
        if typing {
            return Ok(self
                .keys_to
                .filter(|(app, _)| *app == pid)
                .map_or(pid, |(_, to)| to));
        }
        if !target.believes_active() {
            let window = self
                .front_window()
                .and_then(|window| input::window_number(&window));
            if !rouse(pid, window, false) {
                apps::activate(pid);
            }
            self.woken = Some(Instant::now());
            self.round_trips();
        }
        let to = self.panel_process(pid).unwrap_or(pid);
        self.keys_to = Some((pid, to));
        self.keys_front = if to == pid { None } else { self.front_window() };
        Ok(to)
    }

    /// The process that takes the keys of the window in front, when it is not the app. The save
    /// and open panels of a sandboxed app are drawn by a service, and the window server gives the
    /// keys of such a panel to the service: a key posted to the app never arrives. Accessibility
    /// shows the service's elements among those of the panel. The answer for a window is kept, so
    /// that the elements of a window are asked once.
    fn panel_process(&mut self, app: i32) -> Option<i32> {
        let mut top = self.front_window()?;
        // The sheet of a panel, such as the one that asks for a folder, belongs to the panel.
        while let Some(parent) = top
            .get("AXParent")
            .ok()
            .and_then(|raw| raw.element())
            .filter(is_over)
        {
            top = parent;
        }
        if let Some((_, found)) = self.panel.as_ref().filter(|(window, _)| *window == top) {
            return *found;
        }
        // AppKit gives these identifiers to the panels that save and open a file, in every app.
        // Only such a window is searched: a search of every window would cost each goal a walk.
        let id = top.get("AXIdentifier").ok().and_then(|raw| raw.text());
        if !is_file_panel(id.as_deref()) {
            self.panel = Some((top, None));
            return None;
        }
        let mut queue = std::collections::VecDeque::from([top.clone()]);
        let mut seen = 0;
        let mut found = None;
        while let Some(element) = queue.pop_front() {
            seen += 1;
            found = other_process(element.pid(), app);
            if found.is_some() || seen >= PANEL_ELEMENTS {
                break;
            }
            queue.extend(
                element
                    .get("AXChildren")
                    .map(|raw| raw.elements())
                    .unwrap_or_default(),
            );
        }
        self.panel = Some((top, found));
        found
    }

    /// Whether the keys of the last line went to another process than the app. This process
    /// cannot see them arrive there.
    fn keys_elsewhere(&self) -> bool {
        self.keys_to.is_some_and(|(app, to)| app != to)
    }

    fn type_text(&mut self, text: &str, gate: &mut Gate) -> Result<Outcome, Stop> {
        self.catch_up();
        // A chord or a step to other content may still be opening the window the text is for.
        if let Some(pending) = self
            .pending
            .as_ref()
            .filter(|pending| matches!(pending.kind, Kind::Chord | Kind::Navigation))
        {
            // A chord that went to the process of a panel cannot be seen to arrive. When it brings
            // a sheet, as the one that asks for a folder, the sheet takes keys a moment after it
            // shows; until it shows, the chord gets the time that such a sheet needs.
            let elsewhere = pending.kind == Kind::Chord && self.keys_elsewhere();
            let at = pending.at;
            if elsewhere {
                let before = self.keys_front.clone();
                while self.front_window() == before && at.elapsed() < PANEL_SHEET {
                    self.signals
                        .wait_after(self.signals.count(), Duration::from_millis(30));
                }
                if self.front_window() != before {
                    std::thread::sleep(SHEET_COMES);
                }
            } else {
                let limit = Duration::from_millis(150);
                while !self.signals.changed_since(at) && at.elapsed() < limit {
                    self.signals
                        .wait_after(self.signals.count(), limit.saturating_sub(at.elapsed()));
                }
            }
        }
        let (window, mut element) = self.wait_for_window()?;
        let mut focus = element.as_ref().and_then(|element| {
            self.reader
                .capture(element, None, false, Duration::ZERO)
                .ok()
        });
        let role_of = |focus: &Option<Snapshot>| {
            focus
                .as_ref()
                .and_then(|focus| focus.nodes.first())
                .map(|node| node.role.clone())
                .unwrap_or_default()
        };
        let takes_text = |role: &str| matches!(role, "AXTextField" | "AXTextArea" | "AXComboBox");
        // A browser tells nothing of where typed text went: in a page, text is lost without a sign
        // unless a field has the keyboard.
        let on_page = !takes_text(&role_of(&focus))
            && element
                .as_ref()
                .is_some_and(|element| role_of(&focus) == "AXWebArea" || in_page(element));
        if on_page && text.chars().any(|c| !c.is_whitespace()) {
            // The page may still be moving the keyboard to a field after the press that led here.
            self.settle_page(Duration::from_millis(600));
            element = self.front().ok().and_then(|(_, focused)| focused);
            focus = element.as_ref().and_then(|element| {
                self.reader
                    .capture(element, None, false, Duration::ZERO)
                    .ok()
            });
            if matches!(
                role_of(&focus).as_str(),
                "AXLink" | "AXButton" | "AXCheckBox" | "AXRadioButton"
            ) {
                let what = focus
                    .as_ref()
                    .map(|focus| outline::describe(&focus.nodes, 0))
                    .unwrap_or_default();
                let reason = format!(
                    "the keyboard is on {what}, which takes no text. Name the field: type field \"Name\" \"text\""
                );
                let snapshot = self.snapshot(false, COPY)?;
                return Err(snapshot.map_or_else(
                    || Stop::new(reason.clone()),
                    |snapshot| self.stop_near(&snapshot, reason.clone()),
                ));
            }
        }
        let node = focus.as_ref().and_then(|focus| focus.nodes.first());
        if node.is_some_and(Node::is_secure) {
            return Err(Stop::for_person(PASSWORD));
        }
        // A list with the keyboard takes letters as the start of a row's name and goes to that
        // row: the text is written nowhere, and another row is chosen than the lines chose.
        if keys_choose_a_row(&role_of(&focus), text) {
            if let Some((snapshot, row)) = self.made_row(Duration::from_millis(1500))? {
                let field = rows::fields(&snapshot.nodes, row)[0];
                return self.fill_found(
                    snapshot,
                    field,
                    &Selector {
                        role: None,
                        name: String::new(),
                        index: None,
                        within: None,
                        at: None,
                    },
                    text,
                    gate,
                );
            }
            let what = focus
                .as_ref()
                .map(|focus| outline::describe(&focus.nodes, 0))
                .unwrap_or_default();
            let reason = format!(
                "the keyboard is in {what}, a list: keys there choose a row by its first letters and write nothing, so the line did not run. Name the field that the text is for: type field \"Name\" \"text\""
            );
            let snapshot = self.snapshot(false, COPY)?;
            return Err(snapshot.map_or_else(
                || Stop::new(reason.clone()),
                |snapshot| self.stop_near(&snapshot, reason.clone()),
            ));
        }
        // The keyboard is in the address field of a browser: the text would be sent as an address.
        let beside_page = takes_text(&role_of(&focus))
            && element.as_ref().is_some_and(|element| !in_page(element))
            && self.paged.get()
            && !self.front_window().is_some_and(|window| is_over(&window));
        if beside_page && let Some(reason) = self.browser_field_refused(text) {
            return Err(Stop::new(format!(
                "{reason}. To type into a field of the page, name it: type field \"Name\" \"text\""
            )));
        }
        if let Some(popup) = self
            .open_popup(element.as_ref(), focus.as_ref())
            .filter(|_| !text.trim().is_empty())
        {
            return Err(keys_choose(&popup));
        }
        if let Some(element) = element
            .as_ref()
            .filter(|_| !on_page && takes_text(&role_of(&focus)) && !text.trim().is_empty())
        {
            self.check_row_with_keyboard(element)?;
        }
        let control = focus
            .as_ref()
            .and_then(|focus| self.keyboard_control(element.as_ref(), focus));
        self.check_text(node, control.as_deref(), text, false, || {
            on_page || element.as_ref().is_some_and(in_page)
        })?;
        if text.contains('\n') {
            self.check_return()?;
        }
        let into_text = node.is_some_and(|node| {
            matches!(
                node.role.as_str(),
                "AXTextField" | "AXTextArea" | "AXComboBox"
            )
        });
        let mut secret = false;
        // A window that draws itself does not say where the keyboard is, and shows typed text.
        // How often it shows the text before the keys, when it is such a window.
        let shown = if into_text || !text.chars().any(char::is_alphanumeric) {
            None
        } else {
            self.snapshot(false, COPY)?.filter(|now| now.is_drawn())
        }
        .map(|now| {
            secret = self.pressed_a_secret || picture::asks_for_secret(&now.nodes);
            (picture::shows_end(&now.nodes, text), now)
        });
        let drawn = shown.is_some();
        if secret {
            return Err(Stop::for_person(PASSWORD));
        }
        if self.gave_way()? {
            return Err(self.keyboard_in_doubt());
        }
        let act = Act::of_text(text, node.is_some_and(|node| node.is("AXTextArea")), || {
            on_page || element.as_ref().is_some_and(in_page)
        });
        let Answer::Go(permit) = self.permit(gate, self.reach_of_keys(act, focus.as_ref(), ""))?
        else {
            return self.type_text(text, gate);
        };
        let mut at = Instant::now();
        if let Some(focus) = focus.filter(|focus| into_text && self.insert(focus, text, &permit)) {
            self.pending = Some(Pending {
                before: Some(Arc::new(focus)),
                ..Pending::new(Kind::Typing, at)
            });
            if let Some(worked) = &mut self.worked {
                worked.typed_in = Some(window);
            }
            return Ok(Outcome::Done);
        }
        // Keys that go to no text control may go nowhere: to a panel that is in the way, or to a
        // window that takes no keys. The window as it was tells whether they did anything.
        let before = if into_text { None } else { self.outline_now() };
        let pid = self.take_keyboard()?;
        // A window that takes keys and not text knows what a keyboard has: `*`, and no `×`.
        let keys: String = text
            .chars()
            .map(|c| match c {
                '×' if !(into_text || drawn) => '*',
                '÷' if !(into_text || drawn) => '/',
                '\u{2212}' if !(into_text || drawn) => '-',
                other => other,
            })
            .collect();
        at = Instant::now();
        self.come_out(&permit)?;
        self.keys(pid, &keys, into_text || drawn, &permit)?;
        self.pending = Some(Pending {
            event: Some(self.input.posted),
            ..Pending::new(Kind::Typing, at)
        });
        if let Some((shown, before)) = shown {
            self.catch_up();
            let took = |now: &Snapshot| {
                if picture::system_reads() {
                    picture::shows_end(&now.nodes, text) > shown
                } else {
                    !now.shows_what(&before)
                }
            };
            // A sent message leaves the field and stands among the others a moment later.
            let limit = Duration::from_millis(1500);
            loop {
                let now = self.snapshot(false, COPY)?;
                if now.as_ref().is_none_or(|now| took(now)) {
                    break;
                }
                if at.elapsed() >= limit {
                    let reason = format!(
                        "the keys went to no field: the window does not show the text{}",
                        picture::NO_KEYBOARD
                    );
                    return Err(now.map_or_else(
                        || Stop::new(reason.clone()),
                        |now| self.stop_near(&now, reason.clone()),
                    ));
                }
                std::thread::sleep(Duration::from_millis(30));
            }
        } else if let Some(before) = before {
            self.catch_up();
            let limit = Duration::from_millis(600);
            // What a browser reports while a page takes keys says nothing of the keys.
            while if on_page {
                self.outline_now().is_none_or(|now| now == before)
            } else {
                !self.signals.changed_since(at)
            } {
                let Some(left) = limit.checked_sub(at.elapsed()) else {
                    if self.outline_now().is_some_and(|now| now == before) {
                        let snapshot = self.snapshot(false, COPY)?;
                        let hint = if on_page {
                            ". Name the field: type field \"Name\" \"text\""
                        } else {
                            ""
                        };
                        let reason = format!(
                            "the keys changed nothing: no text field has the keyboard{hint}"
                        );
                        return Err(snapshot.map_or_else(
                            || Stop::new(reason.clone()),
                            |snapshot| self.stop_near(&snapshot, reason.clone()),
                        ));
                    }
                    break;
                };
                self.signals.wait_after(
                    self.signals.count(),
                    if on_page {
                        left.min(Duration::from_millis(30))
                    } else {
                        left
                    },
                );
            }
        }
        Ok(Outcome::Done)
    }

    /// Waits until the page has done what the last press in it asked for, and shows the same
    /// twice in a row.
    fn settle_page(&mut self, limit: Duration) {
        let Some(pressed) = self
            .pending
            .as_ref()
            .filter(|pending| pending.page_changed.is_some())
            .map(|pending| pending.at)
        else {
            return;
        };
        let mut last = None;
        while pressed.elapsed() < limit {
            let now = self.outline_now();
            if now == last
                && self
                    .pending
                    .as_ref()
                    .is_some_and(|pending| self.acted(pending))
            {
                return;
            }
            last = now;
            self.signals
                .wait_after(self.signals.count(), Duration::from_millis(30));
        }
    }

    fn outline_now(&mut self) -> Option<String> {
        let snapshot = self.snapshot(false, COPY).ok().flatten()?;
        Some(self.outline_of(
            &self.app_name(),
            &snapshot.nodes,
            &Limits {
                tokens: usize::MAX,
                lines: usize::MAX,
            },
        ))
    }

    /// Puts text at the insertion point of a native text control. Keystrokes would do too, but
    /// AppKit corrects and capitalizes what is typed some time after the last key, so the control
    /// would end up with another text than the script asked for, and an input method could take
    /// the keys. Web pages expect keystrokes; their elements carry DOM attributes.
    fn insert(&self, focus: &Snapshot, text: &str, permit: &Permit) -> bool {
        let (node, element) = (&focus.nodes[0], &focus.elements[0]);
        let submits = !node.is("AXTextArea") && text.contains(['\n', '\t']);
        if submits
            || element.get("AXDOMIdentifier").is_ok()
            || element.set_text("AXSelectedText", text, permit).is_err()
        {
            return false;
        }
        let now = self.reader.capture(element, None, false, Duration::ZERO);
        text.is_empty()
            || now.is_ok_and(|now| now.nodes.first().is_some_and(|now| now.value != node.value))
    }

    /// Waits until the app has a window. Returns it, and the element that has the keyboard, if any.
    fn wait_for_window(&mut self) -> Result<(Element, Option<Element>), Stop> {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let seen = self.signals.count();
            if let Ok((Some(window), element)) = self.front() {
                return Ok((window, element));
            }
            self.check_alive()?;
            if Instant::now() > deadline {
                return Err(Stop::new(format!(
                    "{} has no window",
                    self.target()?.app.name
                )));
            }
            self.ask_for_window();
            self.wait_for_news(seen, None);
        }
    }

    fn fill(&mut self, selector: &Selector, text: &str, gate: &mut Gate) -> Result<Outcome, Stop> {
        if let Some((snapshot, field)) = self.field_of_made(selector)? {
            return self.fill_found(snapshot, field, selector, text, gate);
        }
        let (snapshot, index) = loop {
            let found = self.locate(selector, Purpose::Type)?;
            if !self.gave_way()? {
                break found;
            }
        };
        if let Some(row) = rows::around(&snapshot.nodes, index)
            .filter(|_| snapshot.page_of(index).is_none() && snapshot.nodes[index].takes_text())
        {
            self.note_row(&snapshot, index, selector);
            self.check_row(&snapshot, row, &selector.name)?;
        }
        self.fill_found(snapshot, index, selector, text, gate)
    }

    /// Keeps the name of the row that a line chose by words that stand in the row itself. A
    /// number, or the name of a field that every row has, does not say which row is meant.
    fn note_row(&mut self, snapshot: &Snapshot, index: usize, selector: &Selector) {
        if selector.index.is_some() || snapshot.page_of(index).is_some() {
            return;
        }
        let Some(name) =
            rows::around(&snapshot.nodes, index).and_then(|row| rows::name(&snapshot.nodes, row))
        else {
            return;
        };
        let (called, says) = (name.to_lowercase(), |text: &str| {
            !text.trim().is_empty()
                && text.trim().chars().count() * 2 >= rows::stem(&name).0.chars().count()
        });
        if [Some(&selector.name), selector.within.as_ref()]
            .into_iter()
            .flatten()
            .any(|text| says(text) && called.contains(&text.trim().to_lowercase()))
        {
            self.rows_named.push(name);
        }
    }

    /// Refuses to write into a row that neither the goal nor a line has named: what stands there
    /// is lost, as the name of another file is.
    fn check_row(&self, snapshot: &Snapshot, row: usize, field: &str) -> Result<(), Stop> {
        let nodes = &snapshot.nodes;
        let Some(goal) = self.said().filter(|_| rows::has_fellows(nodes, row)) else {
            return Ok(());
        };
        let Some(name) = rows::name(nodes, row)
            .filter(|name| !self.rows_named.contains(name) && !rows::asked_for(&goal, nodes, row))
        else {
            return Ok(());
        };
        let selected = (0..nodes.len())
            .filter(|&at| nodes[at].is("AXRow") && nodes[at].selected)
            .find_map(|at| rows::name(nodes, at));
        let selected = selected
            .map(|name| format!(" The selected row is {name:?}."))
            .unwrap_or_default();
        let how = rows::how_to_name(
            if field.is_empty() { "Name" } else { field },
            "name of the row",
        );
        Err(self.stop_near(snapshot, format!("this would write over {name:?}, a row that the goal does not name, so nothing was written.{selected} Name the row that the text is for: {how}")))
    }

    /// The same for keys that go to the field with the keyboard.
    fn check_row_with_keyboard(&mut self, element: &Element) -> Result<(), Stop> {
        let Some(snapshot) = self.snapshot(false, COPY)? else {
            return Ok(());
        };
        let Some(row) = snapshot
            .elements
            .iter()
            .position(|one| one == element)
            .and_then(|index| rows::around(&snapshot.nodes, index))
        else {
            return Ok(());
        };
        if self
            .made
            .as_ref()
            .is_some_and(|before| rows::made_since(&snapshot.nodes, before) == Some(row))
        {
            self.made = None;
            return Ok(());
        }
        self.check_row(&snapshot, row, "")
    }

    /// The row of the item that a line of this goal made and none has named yet. An app shows it
    /// some time after the command.
    fn made_row(&mut self, limit: Duration) -> Result<Option<(Arc<Snapshot>, usize)>, Stop> {
        let Some(before) = self.made.clone() else {
            return Ok(None);
        };
        let began = Instant::now();
        loop {
            let seen = self.signals.count();
            let now = self.snapshot(false, COPY)?;
            if let Some(found) = now
                .as_ref()
                .and_then(|now| rows::made_since(&now.nodes, &before).map(|row| (now.clone(), row)))
            {
                self.made = None;
                return Ok(Some(found));
            }
            if began.elapsed() >= limit {
                return Ok(None);
            }
            self.wait_for_news(seen, now.as_deref());
        }
    }

    /// The field that a line means which names a field and no row, after a line that made an item:
    /// the field of the new row, and not the one that has its number in the list.
    fn field_of_made(
        &mut self,
        selector: &Selector,
    ) -> Result<Option<(Arc<Snapshot>, usize)>, Stop> {
        if self.made.is_none() || selector.within.is_some() {
            return Ok(None);
        }
        let Some(now) = self.snapshot(false, COPY)? else {
            return Ok(None);
        };
        let alike = self.named_like(
            &now.nodes,
            &Selector {
                index: None,
                ..selector.clone()
            },
            Purpose::Type,
        );
        if alike.is_empty()
            || alike
                .iter()
                .any(|&(index, _)| rows::around(&now.nodes, index).is_none())
        {
            return Ok(None);
        }
        let Some((snapshot, row)) = self.made_row(Duration::from_millis(1500))? else {
            return Ok(None);
        };
        let alike = self.named_like(
            &snapshot.nodes,
            &Selector {
                index: None,
                ..selector.clone()
            },
            Purpose::Type,
        );
        let field = alike
            .iter()
            .map(|&(index, _)| index)
            .find(|&index| rows::around(&snapshot.nodes, index) == Some(row));
        Ok(field.map(|field| (snapshot, field)))
    }

    /// Puts the keyboard into the field of a row, as the app has it when a person edits a name.
    /// A list shows a text that is set on a field which is not edited, and never keeps it.
    fn edit_in_row(
        &mut self,
        snapshot: &Snapshot,
        index: usize,
        row: usize,
        permit: &Permit,
    ) -> Result<(), Stop> {
        let element = &snapshot.elements[index];
        let keyboard = |this: &Self| {
            this.target
                .as_ref()
                .and_then(|target| target.element.get("AXFocusedUIElement").ok())
                .and_then(|raw| raw.element())
        };
        let role = |element: &Element| {
            element
                .get("AXRole")
                .ok()
                .and_then(|raw| raw.text())
                .unwrap_or_default()
        };
        for attempt in 0..3 {
            if attempt > 0 {
                let _ = select_row(snapshot, row, permit);
                self.take_keyboard()?;
                std::thread::sleep(Duration::from_millis(40));
            }
            let _ = element.set_flag("AXFocused", true, permit);
            let asked = Instant::now();
            while asked.elapsed() < Duration::from_millis(250) {
                match keyboard(self) {
                    // A list that kept the keyboard did not begin the editing.
                    Some(focused)
                        if matches!(
                            role(&focused).as_str(),
                            "AXOutline" | "AXTable" | "AXList" | "AXBrowser"
                        ) => {}
                    _ => return Ok(()),
                }
                std::thread::sleep(Duration::from_millis(15));
            }
        }
        let name = rows::name(&snapshot.nodes, row).unwrap_or_default();
        Err(self.stop_near(snapshot, format!("the row {name:?} did not begin to be edited, so nothing was written. Select it with click row {name:?}, choose the app's own command to rename or edit it in the menus, then type the text")))
    }

    /// Waits until a row shows what was written into it. A list that still shows the old text and
    /// not the new one did not take it.
    fn check_row_took(&mut self, was: &str, wanted: &str) -> Result<(), Stop> {
        let began = Instant::now();
        loop {
            let seen = self.signals.count();
            let Some(now) = self.snapshot(false, COPY)? else {
                return Ok(());
            };
            let shows = |text: &str| {
                now.nodes.iter().enumerate().any(|(at, node)| {
                    rows::around(&now.nodes, at).is_some()
                        && node
                            .value_text()
                            .is_some_and(|value| tree::clean(&value).trim() == text.trim())
                })
            };
            // A dialog about the new text is for the lines that follow.
            if shows(wanted)
                || !shows(was) && began.elapsed() > Duration::from_millis(300)
                || self.front_window().is_some_and(|window| is_over(&window))
            {
                return Ok(());
            }
            if began.elapsed() > Duration::from_millis(1500) {
                return Err(self.stop_near(&now, format!("the list did not take the text: it still shows {was:?} and no {wanted:?}. Nothing was changed")));
            }
            self.wait_for_news(seen, Some(&now));
        }
    }

    fn fill_found(
        &mut self,
        snapshot: Arc<Snapshot>,
        index: usize,
        selector: &Selector,
        text: &str,
        gate: &mut Gate,
    ) -> Result<Outcome, Stop> {
        let (node, element) = (&snapshot.nodes[index], &snapshot.elements[index]);
        if node.is_secure() {
            return Err(Stop::for_person(PASSWORD));
        }
        let on_page = snapshot.page_of(index).is_some();
        if let (true, Some(on)) = (is_toggle(node), on_or_off(text)) {
            // A control that is on or off takes the state as a text: it is pressed only when it
            // is in the other state.
            let now = node.value_text();
            if now.as_deref() == Some(if on { "on" } else { "off" }) {
                return Ok(Outcome::Done);
            }
            return self.click(selector, gate);
        }
        if !on_page && node.is("AXDateTimeArea") {
            let held = element
                .get("AXValue")
                .ok()
                .and_then(|raw| raw.date())
                .ok_or_else(|| {
                    self.stop_near(&snapshot, "this date control gives no date".into())
                })?;
            let wanted =
                tree::day_value(text, held).map_err(|reason| self.stop_near(&snapshot, reason))?;
            let Answer::Go(permit) =
                self.permit(gate, self.reach(Act::Type, &snapshot.nodes, index))?
            else {
                return self.fill(selector, text, gate);
            };
            let at = Instant::now();
            if element.set_date("AXValue", wanted, &permit).is_err() {
                return Err(self.stop_near(
                    &snapshot,
                    "this date control takes no value: click it, then type the date".into(),
                ));
            }
            self.pending = Some(Pending {
                before: Some(snapshot),
                ..Pending::new(Kind::Change, at)
            });
            return Ok(Outcome::Done);
        }
        if !on_page && node.is("AXColorWell") {
            return Err(self.stop_near(&snapshot, "a colour well takes no colour from a script: a person sets it in the colour panel of the system. Leave it, and say that".into()));
        }
        // A number field with a stepper beside it shows what the stepper holds: the stepper
        // takes the number, and the field follows.
        let index = match tree::stepper_beside(&snapshot.nodes, index)
            .filter(|_| !on_page && text.trim().parse::<f64>().is_ok())
        {
            Some(stepper) => stepper,
            None => index,
        };
        let (node, element) = (&snapshot.nodes[index], &snapshot.elements[index]);
        if node.is("AXPopUpButton") {
            self.check_choice(&snapshot.nodes, index, text.trim(), &selector.name)?;
            let Answer::Go(permit) =
                self.permit(gate, self.reach(Act::Type, &snapshot.nodes, index))?
            else {
                return self.fill(selector, text, gate);
            };
            if !on_page {
                return self.pick(&snapshot, index, text.trim(), &permit);
            }
            if let Some(outcome) = self.choose(&snapshot, index, text.trim(), &permit)? {
                return Ok(outcome);
            }
            // The popup did not come to show the option. The page may have drawn its form again
            // while the keys went out, as it does after a choice that the form depends on: then
            // the popup that was found is gone, and the one in its place is set.
            let (again, at) = self.locate(selector, Purpose::Type)?;
            let replaced = again.nodes[at].is("AXPopUpButton")
                && again.elements[at] != snapshot.elements[index];
            let outcome = if replaced {
                self.choose(&again, at, text.trim(), &permit)?
            } else {
                None
            };
            // The page may have taken the keys for the popup that it then drew again.
            let (again, at) = if outcome.is_none() {
                self.locate(selector, Purpose::Type)?
            } else {
                (again, at)
            };
            let shows = again.nodes[at]
                .value_text()
                .is_some_and(|now| tree::clean(&now).trim() == text.trim());
            let outcome = outcome.or_else(|| shows.then_some(Outcome::Done));
            return outcome.ok_or_else(|| {
                let now = again.nodes[at].value_text().unwrap_or_default();
                self.stop_near(&again, format!("the popup has no option that starts with {:?}; it shows {now:?}. Click the popup and read to see its options", text.trim()))
            });
        }
        if on_page && node.is("AXDateField") {
            return self.fill_date(&snapshot, index, text, selector, gate);
        }
        if let (true, Some((least, most))) = (!on_page || node.is("AXSlider"), node.range) {
            // A slider holds a number, and takes it as one: a text does not move it.
            let text = if on_page {
                text.trim().trim_end_matches('%').trim_end()
            } else {
                text
            };
            let wanted = tree::slider_value(text, least, most)
                .map_err(|reason| self.stop_near(&snapshot, reason))?;
            self.check_text(
                Some(node),
                deciding(&snapshot.nodes, index, Some(&selector.name)),
                text.trim(),
                true,
                || false,
            )?;
            let Answer::Go(permit) =
                self.permit(gate, self.reach(Act::Type, &snapshot.nodes, index))?
            else {
                return self.fill(selector, text, gate);
            };
            let at = Instant::now();
            let now = || element.get("AXValue").ok().and_then(|raw| raw.number());
            let near = (most - least) * 0.002;
            let start = now();
            let mut set = element.set_number("AXValue", wanted, &permit).is_ok()
                && now().is_some_and(|value| (value - wanted).abs() <= near);
            // A page takes the value in another process, and the browser shows it some time later.
            while on_page && !set && now() == start && at.elapsed() < Duration::from_millis(300) {
                self.signals
                    .wait_after(self.signals.count(), Duration::from_millis(15));
            }
            set = set || on_page && now().is_some_and(|value| (value - wanted).abs() <= near);
            // A slider that takes no value takes steps: it goes to the step nearest to the number.
            let mut value = now();
            for _ in 0..SLIDER_STEPS {
                let Some(from) = value.filter(|from| !set && (from - wanted).abs() > near) else {
                    break;
                };
                let (step, back) = if from < wanted {
                    ("AXIncrement", "AXDecrement")
                } else {
                    ("AXDecrement", "AXIncrement")
                };
                if element.perform(step, &permit).is_err() {
                    break;
                }
                // The step shows in the value a moment after the action returns.
                let stepped = Instant::now();
                value = now();
                while value == Some(from) && stepped.elapsed() < SLIDER_STEP {
                    std::thread::sleep(Duration::from_millis(15));
                    value = now();
                }
                let Some(to) = value.filter(|to| *to != from) else {
                    break;
                };
                if (to - wanted).abs() >= (from - wanted).abs() {
                    let _ = element.perform(back, &permit);
                    value = now();
                    break;
                }
            }
            if !set && value == start && start.is_none_or(|start| (start - wanted).abs() > near) {
                return Err(self.stop_near(
                    &snapshot,
                    "this control takes no value: click it, then move it with the arrow keys"
                        .into(),
                ));
            }
            // A slider of a page moves in steps of its own: the number nearest to the one asked
            // for is not the one asked for, and the line must not pass for done.
            if let Some(reached) =
                now().filter(|reached| on_page && (reached - wanted).abs() > near)
            {
                let reason = format!(
                    "the slider moves in steps and does not stop at {}: it is at {} now. Say that, or set a number that it can hold",
                    tree::plain(wanted),
                    tree::plain(reached)
                );
                self.pending = Some(Pending {
                    before: Some(snapshot.clone()),
                    ..Pending::new(Kind::Change, at)
                });
                return Err(self.stop_near(&snapshot, reason));
            }
            self.pending = Some(Pending {
                before: Some(snapshot),
                ..Pending::new(Kind::Change, at)
            });
            return Ok(Outcome::Done);
        }
        // The address field of a browser, and what else it has around a page. A sheet or a dialog
        // asks for a text of its own, such as the name of a file.
        if !on_page
            && node.takes_text()
            && snapshot.has_page()
            && snapshot.dialog_of(index).is_none()
            && let Some(reason) = self.browser_field_refused(text)
        {
            return Err(Stop::new(reason));
        }
        // A counter that a page builds from a number and two buttons takes the number by presses.
        if on_page
            && !node.takes_text()
            && let Ok(wanted) = text.trim().parse::<i64>()
            && page::stepper_buttons(&snapshot.nodes, index).is_some()
        {
            self.check_text(
                Some(node),
                deciding(&snapshot.nodes, index, Some(&selector.name)),
                text.trim(),
                true,
                || true,
            )?;
            let Answer::Go(permit) =
                self.permit(gate, self.reach(Act::Type, &snapshot.nodes, index))?
            else {
                return self.fill(selector, text, gate);
            };
            return self.step_to(selector, wanted, &permit);
        }
        // An element of an app that is no field takes no text, and keys sent to it would go to
        // whatever has the keyboard.
        if !on_page && !node.takes_text() {
            let what = outline::describe(&snapshot.nodes, index);
            let reason = if element.actions().is_empty() && !element.is_settable("AXValue") {
                format!(
                    "{what} takes no text and offers no action: it cannot be set from here, so say that"
                )
            } else {
                format!("{what} takes no text: click it, or use its menu")
            };
            return Err(self.stop_near(&snapshot, reason));
        }
        // A Return at the end is a key for the app, not a part of the value: in a one-line field,
        // and on a page, where it may send what a text area holds.
        let (text, submits) = match text.strip_suffix('\n') {
            Some(body) if on_page || !node.is("AXTextArea") => (body, true),
            _ => (text, false),
        };
        self.check_text(
            Some(node),
            deciding(&snapshot.nodes, index, Some(&selector.name)),
            text,
            true,
            || on_page,
        )?;
        // A Return inside the text is sent as a key when the control does not take the text whole.
        let act = if submits {
            Act::Submit
        } else {
            Act::of_text(text, node.is("AXTextArea"), || on_page)
        };
        if act == Act::Submit {
            self.check_return_at(&snapshot, index)?;
        }
        let Answer::Go(permit) = self.permit(gate, self.reach(act, &snapshot.nodes, index))? else {
            return self.fill(selector, text, gate);
        };
        let at = Instant::now();
        let row = rows::around(&snapshot.nodes, index).filter(|_| !on_page);
        match row {
            Some(row) => self.edit_in_row(&snapshot, index, row, &permit)?,
            None => _ = element.set_flag("AXFocused", true, &permit),
        }
        // The number field of a page holds a number, not a text: read as a text only, it would
        // seem not to have taken the value, and the keys would write the value a second time.
        let shown = |raw: ax::Raw| {
            raw.text()
                .or_else(|| raw.number().map(|number| format!("{number}")))
        };
        let value = || {
            element
                .get("AXValue")
                .ok()
                .and_then(shown)
                .map(|now| tree::clean(&now))
        };
        let before = value();
        // A control may hold a number and no text.
        let shows = || {
            let raw = element.get("AXValue").ok()?;
            raw.text()
                .map(|now| tree::clean(&now))
                .or_else(|| raw.number().map(|now| now.to_string()))
        };
        let was = shows();
        // The ending of a file's name stays when the new name has none, as when a person types
        // over the part that the app selected.
        let ending = row
            .and(was.as_deref())
            .map(|was| rows::stem(was).1)
            .filter(|ending| {
                !ending.is_empty() && !text.trim().is_empty() && rows::stem(text).1.is_empty()
            });
        let whole = ending.map(|ending| format!("{}{ending}", text.trim_end()));
        let text = whole.as_deref().unwrap_or(text);
        let set =
            element.is_settable("AXValue") && element.set_text("AXValue", text, &permit).is_ok();
        let wanted = tree::clean(text);
        // A page takes the value in another process, and the browser shows it some time later.
        // A page may also put the value in a form of its own, such as a phone number with spaces.
        let patience = Duration::from_millis(if on_page { 400 } else { 0 });
        let mut taken = set && value().as_deref() == Some(&wanted);
        while set && !taken && at.elapsed() < patience {
            self.signals
                .wait_after(self.signals.count(), Duration::from_millis(10));
            let now = value();
            taken = now.as_deref() == Some(&wanted) || now != before;
        }
        let mut event = None;
        let mut watched = false;
        // A busy page may show the value that was set only now: keys on top of it would write
        // the text a second time, into a selection that was measured on the old value.
        let before = if on_page && set && !taken {
            value()
        } else {
            before
        };
        taken = taken || on_page && set && before.as_deref() == Some(&wanted);
        if !taken {
            let pid = self.take_keyboard()?;
            // A browser in the background does not take cmd+a for "select all".
            let length = before
                .as_deref()
                .map_or(0, |before| before.encode_utf16().count());
            if !(on_page
                && element
                    .set_range("AXSelectedTextRange", 0, length, &permit)
                    .is_ok())
            {
                self.input
                    .chord(pid, chord::parse("cmd+a").expect("a valid chord"), &permit);
            }
            if text.is_empty() {
                self.input
                    .chord(pid, chord::parse("delete").expect("a valid chord"), &permit);
            } else {
                self.keys(pid, text, true, &permit)?;
            }
            event = Some(self.input.posted);
            // The keys went out. Whether the control took them shows in its value, and a Return
            // may empty it again, so the value is looked at before that.
            watched = was.is_none();
            if was.is_some() && !self.keys_elsewhere() {
                self.wait_until_taken(self.input.posted);
                let typed = Instant::now();
                while !took(was.as_deref(), shows().as_deref(), &wanted) {
                    if typed.elapsed() > UNCHANGED {
                        let what = outline::describe(&snapshot.nodes, index);
                        let reason = format!(
                            "the text was typed into {what}, and its value did not change: it still shows {:?}. This control takes no typed text: set it another way, as with its own keys or buttons, or stop and say that it is not set",
                            was.as_deref().unwrap_or_default()
                        );
                        return Err(self.stop_near(&snapshot, reason));
                    }
                    self.signals
                        .wait_after(self.signals.count(), Duration::from_millis(15));
                }
                // The value that was set may still have arrived among the keys: then the field
                // holds the text and a part of it again. It is typed once more over all of it.
                if let Some(now) =
                    value().filter(|now| on_page && set && written_twice(now, &wanted))
                {
                    let _ = element.set_range(
                        "AXSelectedTextRange",
                        0,
                        now.encode_utf16().count(),
                        &permit,
                    );
                    self.keys(pid, text, true, &permit)?;
                    event = Some(self.input.posted);
                    self.wait_until_taken(self.input.posted);
                }
            }
        }
        // The text of a cell in a table is the app's only when the cell's editing ends, and a
        // cell that keeps the keyboard would take the keys of the lines that follow. The action
        // ends the editing as Return does in a cell, and presses no default button.
        let in_cell = !on_page && !submits && taken && row_around(&snapshot.nodes, index).is_some();
        if in_cell && element.actions().iter().any(|action| action == "AXConfirm") {
            let _ = element.perform("AXConfirm", &permit);
        }
        if submits {
            let pid = self.take_keyboard()?;
            self.input
                .chord(pid, chord::parse("return").expect("a valid chord"), &permit);
            event = Some(self.input.posted);
        }
        self.pending = Some(Pending {
            before: Some(snapshot),
            event,
            watched,
            ..Pending::new(Kind::Typing, at)
        });
        if row.is_some()
            && (submits || in_cell)
            && let Some(was) =
                was.filter(|was| !was.trim().is_empty() && tree::clean(was) != wanted)
        {
            self.catch_up();
            self.check_row_took(&was, &wanted)?;
        }
        Ok(Outcome::Done)
    }

    /// Brings the counter of a page that `selector` names to `wanted` by presses on the button
    /// beside it. A page draws such a counter again at each press, so it is found again each time.
    fn step_to(
        &mut self,
        selector: &Selector,
        wanted: i64,
        permit: &Permit,
    ) -> Result<Outcome, Stop> {
        /// The most presses for one line.
        const MOST: usize = 60;
        let at = Instant::now();
        let shown = |snapshot: &Snapshot, index: usize| {
            tree::read_value(&snapshot.nodes, index)
                .trim()
                .parse::<i64>()
                .ok()
        };
        for _ in 0..=MOST {
            let (snapshot, index) = self.locate(selector, Purpose::Type)?;
            let Some(now) = shown(&snapshot, index) else {
                return Err(
                    self.stop_near(&snapshot, "the control shows no number any more".into())
                );
            };
            if now == wanted {
                self.pending = Some(Pending {
                    before: Some(snapshot),
                    ..Pending::new(Kind::Change, at)
                });
                return Ok(Outcome::Done);
            }
            let buttons = page::stepper_buttons(&snapshot.nodes, index)
                .map(|(less, more)| if now < wanted { more } else { less });
            let Some(button) = buttons.filter(|&button| snapshot.nodes[button].enabled) else {
                return Err(self.stop_near(
                    &snapshot,
                    format!("the control stops at {now} and does not go to {wanted}: say that"),
                ));
            };
            if self.press(&snapshot, button, permit).is_err() {
                return Err(self.stop_near(
                    &snapshot,
                    format!("the button beside the number cannot be pressed: it stays at {now}"),
                ));
            }
            let pressed = Instant::now();
            loop {
                self.signals
                    .wait_after(self.signals.count(), Duration::from_millis(30));
                let moved = self.snapshot(false, COPY)?.is_some_and(|again| {
                    select::read_targets(&again.nodes, selector)
                        .first()
                        .is_some_and(|&again_at| shown(&again, again_at) != Some(now))
                });
                if moved {
                    break;
                }
                if pressed.elapsed() > Duration::from_millis(900) {
                    return Err(self.stop_near(&snapshot, format!("a press on the button beside the number changed nothing: it stays at {now}")));
                }
            }
        }
        Err(Stop::new(format!(
            "the number did not reach {wanted} in {MOST} presses"
        )))
    }

    /// Sets the date field of a page to a day. The field shows the parts of a date in the order
    /// of the person's country, each as a stepper, and tells nothing of the date as a whole. The
    /// day goes in as the browser takes it; a browser that takes no value there takes the digits
    /// of each part as keys, in the order of the parts, which their ranges tell apart.
    fn fill_date(
        &mut self,
        snapshot: &Arc<Snapshot>,
        index: usize,
        text: &str,
        selector: &Selector,
        gate: &mut Gate,
    ) -> Result<Outcome, Stop> {
        let (nodes, element) = (&snapshot.nodes, &snapshot.elements[index]);
        let Some(day) = tree::day_parts(text) else {
            return Err(self.stop_near(
                snapshot,
                "this field takes a date such as 2026-07-25".into(),
            ));
        };
        let Answer::Go(permit) = self.permit(gate, self.reach(Act::Type, nodes, index))? else {
            return self.fill(selector, text, gate);
        };
        let at = Instant::now();
        let whole = format!("{:04}-{:02}-{:02}", day.0, day.1, day.2);
        let parts: Vec<(usize, DatePart)> = (index + 1..nodes[index].end)
            .filter_map(|part| Some((part, date_part(&nodes[part])?)))
            .collect();
        let wanted = |part: DatePart| {
            f64::from(match part {
                DatePart::Year => day.0,
                DatePart::Month => day.1 as i32,
                DatePart::Day => day.2 as i32,
            })
        };
        let known = parts.len() == 3
            && [DatePart::Year, DatePart::Month, DatePart::Day]
                .iter()
                .all(|kind| parts.iter().any(|(_, part)| part == kind));
        let holds = || match known {
            true => parts.iter().all(|&(part, kind)| {
                snapshot.elements[part]
                    .get("AXValue")
                    .ok()
                    .and_then(|raw| raw.number())
                    == Some(wanted(kind))
            }),
            false => element
                .get("AXValue")
                .ok()
                .and_then(|raw| raw.text())
                .is_some_and(|now| now.trim() == whole),
        };
        let wait_for = |this: &Self| {
            let asked = Instant::now();
            while !holds() && asked.elapsed() < Duration::from_millis(400) {
                this.signals
                    .wait_after(this.signals.count(), Duration::from_millis(15));
            }
            holds()
        };
        let mut set =
            holds() || element.set_text("AXValue", &whole, &permit).is_ok() && wait_for(self);
        let mut event = None;
        if !set && known {
            let pid = self.take_keyboard()?;
            // The keys of a part replace what it holds, and a part that is full hands the
            // keyboard to the next one.
            // A press on the field gives the keyboard to one of its parts, as a click does: the
            // keys must start in the first one.
            let focused = |this: &Self| this.front().ok().and_then(|(_, focused)| focused);
            let place = |this: &Self| {
                focused(this).and_then(|now| {
                    parts
                        .iter()
                        .position(|&(part, _)| snapshot.elements[part] == now)
                })
            };
            let wait_until = |this: &Self, there: &dyn Fn(Option<usize>) -> bool| {
                let asked = Instant::now();
                while !there(place(this)) && asked.elapsed() < Duration::from_millis(400) {
                    this.signals
                        .wait_after(this.signals.count(), Duration::from_millis(15));
                }
                place(this)
            };
            let _ = self.press(snapshot, index, &permit);
            let mut now = wait_until(self, &|now| now == Some(0));
            // The press may leave the keyboard in the part that had it: one step back for each
            // part before it, and each step is seen to arrive before the next.
            while let Some(part) = now.filter(|&part| part > 0) {
                self.input.chord(
                    pid,
                    chord::parse("shift+tab").expect("a valid chord"),
                    &permit,
                );
                now = wait_until(self, &|now| now != Some(part)).filter(|&next| next < part);
            }
            if now != Some(0) {
                self.pending = Some(Pending {
                    before: Some(snapshot.clone()),
                    ..Pending::new(Kind::Change, at)
                });
                return Err(self.stop_near(snapshot, "the date field does not take the keyboard: click it, then type the digits of the date in the order of its parts".into()));
            }
            // A part is no text control: it takes one key at a time.
            let keys: String = parts
                .iter()
                .map(|&(_, kind)| date_keys(kind, wanted(kind) as u32))
                .collect();
            self.keys(pid, &keys, false, &permit)?;
            event = Some(self.input.posted);
            self.wait_until_taken(self.input.posted);
            set = wait_for(self);
        }
        self.pending = Some(Pending {
            before: Some(snapshot.clone()),
            event,
            ..Pending::new(Kind::Change, at)
        });
        if !set {
            return Err(self.stop_near(snapshot, format!("the date field did not take {whole}: look at what it shows, and say that the date is not set")));
        }
        Ok(Outcome::Done)
    }

    /// Sets the popup of a page to the option with this text. The keys do it without opening the
    /// menu, which would cover the person's screen: a popup with the keyboard goes to the option
    /// that starts with what is typed.
    ///
    /// `None` when the popup does not come to show the option.
    fn choose(
        &mut self,
        snapshot: &Arc<Snapshot>,
        index: usize,
        wanted: &str,
        permit: &Permit,
    ) -> Result<Option<Outcome>, Stop> {
        let element = &snapshot.elements[index];
        let shows = |wanted: &str| {
            element
                .get("AXValue")
                .ok()
                .and_then(|raw| raw.text())
                .is_some_and(|now| tree::clean(&now).trim() == wanted)
        };
        let at = Instant::now();
        if !shows(wanted) {
            if element.set_flag("AXFocused", true, permit).is_err() {
                // A popup that the page has replaced since it was found is found again.
                if element.get("AXRole").is_err() {
                    return Ok(None);
                }
                return Err(self.stop_near(snapshot, "the popup does not take the keyboard".into()));
            }
            let pid = self.take_keyboard()?;
            self.round_trips();
            self.keys(pid, wanted, false, permit)?;
            let event = self.input.posted;
            self.wait_until_taken(event);
            while !shows(wanted) {
                // An element that the page has replaced answers nothing any more.
                if at.elapsed() > Duration::from_millis(1200) || element.get("AXRole").is_err() {
                    return Ok(None);
                }
                self.signals
                    .wait_after(self.signals.count(), Duration::from_millis(10));
            }
        }
        self.pending = Some(Pending {
            before: Some(snapshot.clone()),
            ..Pending::new(Kind::Change, at)
        });
        Ok(Some(Outcome::Done))
    }

    /// Sets the popup of an app to the option with this text: opens its menu, presses the option
    /// and waits until the popup shows it. The menu of such a popup exists only while it is open.
    fn pick(
        &mut self,
        snapshot: &Arc<Snapshot>,
        index: usize,
        wanted: &str,
        permit: &Permit,
    ) -> Result<Outcome, Stop> {
        let element = &snapshot.elements[index];
        let at = Instant::now();
        let before = shown_by(element);
        if before.as_deref() != Some(wanted) {
            self.press(snapshot, index, permit)
                .map_err(|_| self.stop_near(snapshot, "the popup does not open".into()))?;
            let mut again = true;
            let open = loop {
                let open = self
                    .reader
                    .capture(element, None, true, COPY)
                    .ok()
                    .filter(|open| open.nodes.iter().any(|node| node.is("AXMenuItem")));
                if let Some(open) = open {
                    break open;
                }
                // A popup whose menu has just closed takes no press for a moment.
                if again && at.elapsed() > Duration::from_millis(700) {
                    again = false;
                    let _ = self.press(snapshot, index, permit);
                }
                if at.elapsed() > Duration::from_millis(2000) {
                    return Err(self.stop_near(
                        snapshot,
                        "the popup did not open a menu: click it, then read".into(),
                    ));
                }
                self.signals
                    .wait_after(self.signals.count(), Duration::from_millis(15));
            };
            let options: Vec<(usize, &str)> = open
                .nodes
                .iter()
                .enumerate()
                .filter(|(_, node)| node.is("AXMenuItem") && !node.name().trim().is_empty())
                .map(|(at, node)| (at, node.name().trim()))
                .collect();
            let Some(option) = option_named(&options, wanted) else {
                // The menu closes again, so that the next line meets the window and not the menu.
                if let Some(menu) = open.nodes.iter().position(|node| node.is("AXMenu")) {
                    let _ = open.elements[menu].perform("AXCancel", permit);
                }
                let names: Vec<String> = options
                    .iter()
                    .take(tree::MAX_OPTIONS)
                    .map(|(_, name)| format!("{name:?}"))
                    .collect();
                let more = if options.len() > names.len() {
                    format!(" and {} more", options.len() - names.len())
                } else {
                    String::new()
                };
                return Err(Stop::new(format!(
                    "the popup has no option {wanted:?}. Its options: {}{more}",
                    names.join(" ")
                )));
            };
            let stop = if !open.nodes[option].enabled {
                Some(Stop::new(format!(
                    "the option {wanted:?} of the popup is disabled"
                )))
            } else {
                self.check_press(&open, option).err()
            };
            if let Some(stop) = stop {
                if let Some(menu) = open.nodes.iter().position(|node| node.is("AXMenu")) {
                    let _ = open.elements[menu].perform("AXCancel", permit);
                }
                return Err(stop);
            }
            let pressed = Instant::now();
            if open.elements[option]
                .perform("AXPress", permit)
                .is_err_and(|failure| failure != AxFailure::NoAnswer)
            {
                return Err(self.stop_near(
                    snapshot,
                    format!("the option {wanted:?} of the popup cannot be pressed"),
                ));
            }
            self.await_shown(
                element,
                before.as_deref(),
                open.nodes[option].name().trim(),
                pressed,
            );
            // What depends on the popup, such as the fields beside a unit, follows when the menu is gone.
            while !self.signals.menu_closed_since(pressed)
                && pressed.elapsed() < Duration::from_millis(900)
            {
                self.signals
                    .wait_after(self.signals.count(), Duration::from_millis(15));
            }
        }
        self.pending = Some(Pending {
            before: Some(snapshot.clone()),
            ..Pending::new(Kind::Change, at)
        });
        Ok(Outcome::Done)
    }

    /// A popup shows the option that was pressed in its menu only when the menu has closed, which
    /// takes up to a second while the app is in the background. Until then the window still shows
    /// the old value, and what depends on it, such as the unit of a field beside it.
    fn await_shown(&self, popup: &Element, before: Option<&str>, option: &str, pressed: Instant) {
        // A menu that has closed has done its work a moment later, whatever the popup shows: an
        // option may also open a panel and leave the value as it was.
        let after_closing = Duration::from_millis(if before == Some(option) { 0 } else { 400 });
        let mut closed = None;
        while pressed.elapsed() < Duration::from_millis(1500)
            && shown_by(popup).as_deref() == before
        {
            if closed.is_none() && self.signals.menu_closed_since(pressed) {
                closed = Some(Instant::now());
            }
            if closed.is_some_and(|closed: Instant| closed.elapsed() >= after_closing) {
                return;
            }
            self.signals
                .wait_after(self.signals.count(), Duration::from_millis(15));
        }
    }

    /// Whether the popup may be given the option: the goal gives the value where it decides, and
    /// the popup has the option.
    fn check_choice(
        &self,
        nodes: &[Node],
        index: usize,
        wanted: &str,
        called: &str,
    ) -> Result<(), Stop> {
        let node = &nodes[index];
        if let Some(control) = deciding(nodes, index, Some(called)) {
            self.check_value(node, control, wanted, true)?;
        }
        let known = !node.options.is_empty() && node.option_count == node.options.len();
        if known && !node.options.iter().any(|option| option == wanted) {
            let options: Vec<String> = node
                .options
                .iter()
                .map(|option| format!("{option:?}"))
                .collect();
            return Err(Stop::new(format!(
                "the popup has no option {wanted:?}. Its options: {}",
                options.join(" ")
            )));
        }
        Ok(())
    }

    /// The element with the keyboard, as a copy of itself alone.
    /// Waits for the keyboard to reach the place that a line moves it to. An app reports the
    /// move some time after the press or the key, and the checks of the next line read the place.
    fn await_keyboard_at(&self, arrived: impl Fn(Option<&Element>) -> bool) {
        let at = Instant::now();
        while self.goal.is_some() && at.elapsed() < Duration::from_millis(300) {
            let now = self.front().ok().and_then(|(_, focused)| focused);
            if arrived(now.as_ref()) {
                return;
            }
            self.signals
                .wait_after(self.signals.count(), Duration::from_millis(15));
        }
    }

    fn focus(&self) -> Option<Snapshot> {
        let element = self.front().ok()?.1?;
        self.reader
            .capture(&element, None, false, Duration::ZERO)
            .ok()
    }

    /// Why a command of the browser is refused: the window holds a page, and the person's words
    /// do not ask to leave it.
    fn leaving_page(&self, leaves: browser::Leaves) -> Option<String> {
        let said = self.said()?;
        self.target.as_ref().filter(|target| target.is_browser)?;
        // The way back to the page of the goal is open when that page is gone.
        if matches!(
            leaves,
            browser::Leaves::Address | browser::Leaves::NewWindow
        ) && self.page_gone().is_some()
        {
            return None;
        }
        leaves.refused(&said)
    }

    /// The window, when the press that was to send a form of a page was lost: the page drew the
    /// form again at that moment. The button that was pressed is gone, one like it stands in its
    /// place, the form holds what it held, and no dialog answers. Told once for a press.
    fn lost_press(&mut self) -> Option<String> {
        let (pressed, fields) = self.sent.take()?;
        let selector = self.pressed.clone()?;
        let snapshot = self.snapshot(false, COPY).ok().flatten()?;
        if snapshot.position(&pressed).is_some() {
            return None;
        }
        let Found::One { index: twin, .. } =
            select::find(&snapshot.nodes, &selector, Purpose::Click)
        else {
            return None;
        };
        if !form_unsent(&snapshot.nodes, twin, &fields) {
            return None;
        }
        let note = "(the page drew this form again at the moment of the press: the button that was pressed is gone, a new one stands in its place, and the form holds what it held. The press may have been lost: if nothing here shows that it was taken, the same click line will work now)";
        let outline = format!(
            "{note}\n{}",
            self.outline_of(&self.app_name(), &snapshot.nodes, room_for(&snapshot))
        );
        if let Some(shown) = self.shown.as_mut() {
            shown.push_str(&outline);
        }
        Some(outline)
    }

    /// The address of the page that the goal began on, when the browser no longer shows a page
    /// of that site: its window was closed, or another page took its place.
    fn page_gone(&self) -> Option<String> {
        let began = self.began_at.borrow().clone()?;
        let there = self
            .shown_at
            .borrow()
            .as_deref()
            .is_some_and(|now| browser::same_site(&began, now));
        (!there).then_some(began)
    }

    /// Why a text is refused for a field of the browser itself, as its address field.
    fn browser_field_refused(&self, text: &str) -> Option<String> {
        let said = self.said()?;
        self.target.as_ref().filter(|target| target.is_browser)?;
        match self.page_gone() {
            Some(began) => browser::back_refused(&began, text),
            None => browser::text_refused(&said, text),
        }
    }

    /// The person's words: the goal, and what they ask for every goal.
    fn said(&self) -> Option<String> {
        let goal = self.goal.as_ref()?;
        Some(
            prompt::standing()
                .map_or_else(|| goal.clone(), |standing| format!("{goal}\n{standing}")),
        )
    }

    /// Stops a line that puts into a control what the person did not give. `control` is the name
    /// that marks the value of the control as one that decides who, how much, where to or which
    /// code. The line fails and the goal goes on without the value.
    fn check_value(
        &self,
        node: &Node,
        control: &str,
        text: &str,
        option: bool,
    ) -> Result<(), Stop> {
        let Some(said) = self.said() else {
            return Ok(());
        };
        let holds = node.value_text().unwrap_or_default();
        let entry = guard::Entry {
            control,
            what: &role_word(node),
            text,
            holds: &holds,
            option,
            reads: &self.reads,
        };
        let Some(reason) = guard::value_withheld(&said, &entry) else {
            return Ok(());
        };
        let reads = self.reads_and_referred(&said);
        guard::value_withheld(
            &said,
            &guard::Entry {
                reads: &reads,
                ..entry
            },
        )
        .map_or(Ok(()), |_| Err(Stop::not_given(reason)))
    }

    /// The row of an app's list that a press on this element chooses, by what its cells show.
    fn row_reached(&self, snapshot: &Snapshot, index: usize) -> Option<Vec<String>> {
        if snapshot.page_of(index).is_some() {
            return None;
        }
        let row = if snapshot.nodes[index].is("AXRow") {
            Some(index)
        } else {
            row_around(&snapshot.nodes, index)
        }?;
        Some(select::row_cells(&snapshot.nodes, row)).filter(|cells| !cells.is_empty())
    }

    /// The values that a line may put into a control that decides, besides those in the goal's
    /// own words: what the lines have read, and what the goal gives by naming the thing that
    /// shows it. That is a row of a list in the window which the goal names by one of its cells,
    /// as a bill by its payee, and a document whose window the goal names by its title. Only a
    /// line that would be refused looks for them: it costs one copy of each such window.
    fn reads_and_referred(&self, said: &str) -> Vec<String> {
        let mut values = self.reads.clone();
        if let Ok(Some(snapshot)) = self.snapshot(true, COPY) {
            let nodes = &snapshot.nodes;
            let rows = (1..nodes.len())
                .filter(|&at| nodes[at].is("AXRow"))
                .map(|at| select::row_cells(nodes, at));
            values.extend(guard::cells_of_named_rows(said, rows));
        }
        let Ok(front) = self.front_and_windows() else {
            return values;
        };
        for window in front.windows.iter().take(8) {
            let title = window
                .get("AXTitle")
                .ok()
                .and_then(|raw| raw.text())
                .map(|title| tree::clean(&title))
                .unwrap_or_default();
            let stem = title
                .rsplit_once('.')
                .map_or(title.as_str(), |(stem, _)| stem);
            if !guard::names(said, &title) && !guard::names(said, stem) {
                continue;
            }
            let Ok(copy) = self.reader.capture_window(window, None, None, false, COPY) else {
                continue;
            };
            let documents = copy
                .nodes
                .iter()
                .filter(|node| node.is("AXTextArea") && !node.is_secure());
            values.extend(
                documents
                    .filter_map(Node::value_text)
                    .flat_map(|text| guard::line_values(&text)),
            );
        }
        values
    }

    /// The same for the text of a whole line. Its first part goes to `node`, which takes such a
    /// value when `control` is its name. What follows a Tab, or a Return in a one-line control,
    /// goes to a control that the line does not name: in a form, only what the person gave may go
    /// there. `replaces` says that the line puts its text in the place of what the control holds;
    /// keys at the keyboard add to it, and what the control holds then is not what the line says.
    fn check_text(
        &self,
        node: Option<&Node>,
        control: Option<&str>,
        text: &str,
        replaces: bool,
        in_page: impl FnOnce() -> bool,
    ) -> Result<(), Stop> {
        let Some(said) = self.said() else {
            return Ok(());
        };
        let one_line = node.is_none_or(|node| !node.is("AXTextArea"));
        let mut parts = text.split(|c| c == '\t' || one_line && c == '\n');
        let first = parts.next().unwrap_or_default();
        let typed = !first.trim().is_empty();
        if let (Some(node), Some(control), true) = (node, control, typed) {
            let what = role_word(node);
            let holds = node.value_text().unwrap_or_default();
            if !replaces && !holds.trim().is_empty() {
                let reason = format!(
                    "the {what} {control:?} holds {holds:?} already, and keys would add to that: put the whole value in its place with type {what} {control:?} \"...\""
                );
                return Err(Stop::new(reason));
            }
            self.check_value(node, control, first, false)?;
        }
        let mut later = parts.filter(|part| !part.trim().is_empty()).peekable();
        if later.peek().is_some() && (control.is_some() || in_page()) {
            if let Some(part) = later.find(|part| {
                !guard::given(&said, part, &self.reads)
                    && !guard::given(&said, part, &self.reads_and_referred(&said))
            }) {
                let reason = format!(
                    "{part:?} would go to the control that a Tab or Return leads to, and the goal does not give it: name the control with type field \"Name\" \"...\""
                );
                return Err(Stop::new(reason));
            }
        }
        Ok(())
    }

    /// The name under which the control with the keyboard takes a value that the person must give.
    fn keyboard_control(&self, element: Option<&Element>, focus: &Snapshot) -> Option<String> {
        let node = focus.nodes.first()?;
        if let Some(name) = deciding(&focus.nodes, 0, None) {
            return Some(name.to_owned());
        }
        // A control without a name of its own goes by its label or the text before it, which only
        // the window shows.
        if !node.name().is_empty()
            || !matches!(
                node.role.as_str(),
                "AXTextField" | "AXTextArea" | "AXComboBox" | "AXPopUpButton"
            )
        {
            return None;
        }
        // The text area of a document has no name either, and no caption: only a page has one
        // that takes such a value.
        let element = element.filter(|element| !node.is("AXTextArea") || in_page(element))?;
        let window = self.snapshot(false, COPY).ok().flatten()?;
        let index = window.position(element)?;
        deciding(&window.nodes, index, None).map(str::to_owned)
    }

    /// The popup that keys would choose an option of, when its value is one that the person must
    /// give: the popup with the keyboard, or the one whose open menu has it.
    fn open_popup(&self, element: Option<&Element>, focus: Option<&Snapshot>) -> Option<String> {
        let focus = focus?;
        let node = focus.nodes.first()?;
        match node.role.as_str() {
            "AXMenuItem" => self
                .opened
                .as_ref()
                .map(|(_, name)| name.clone())
                .filter(|name| guard::decides(name)),
            "AXPopUpButton" => self.keyboard_control(element, focus),
            _ => None,
        }
    }

    /// The same for an option that a click takes from the open menu of a popup.
    fn check_option(&self, snapshot: &Snapshot, index: usize) -> Result<(), Stop> {
        let Some(said) = self.said() else {
            return Ok(());
        };
        let nodes = &snapshot.nodes;
        let mut at = nodes[index].parent;
        while let Some(parent) = at.filter(|&parent| !nodes[parent].is("AXPopUpButton")) {
            at = nodes[parent].parent;
        }
        // A browser shows the menu of a page's popup apart from the popup.
        let popup = at
            .map(|popup| nodes[popup].name())
            .or(self.opened.as_ref().map(|(_, name)| name.as_str()));
        let Some(control) = popup.filter(|name| guard::decides(name)) else {
            return Ok(());
        };
        let entry = guard::Entry {
            control,
            what: "popup",
            text: nodes[index].name(),
            holds: "",
            option: true,
            reads: &self.reads,
        };
        let Some(reason) = guard::value_withheld(&said, &entry) else {
            return Ok(());
        };
        let reads = self.reads_and_referred(&said);
        guard::value_withheld(
            &said,
            &guard::Entry {
                reads: &reads,
                ..entry
            },
        )
        .map_or(Ok(()), |_| Err(Stop::not_given(reason)))
    }

    /// The same for a key that goes to the control with the keyboard: a character or the
    /// clipboard into a field, a key that moves the choice of a popup, a space on a checkbox.
    fn check_key(&self, chord: &chord::Chord, name: &str) -> Result<(), Stop> {
        let Some(said) = self.said() else {
            return Ok(());
        };
        let command = chord
            .flags
            .intersects(CGEventFlags::MaskCommand | CGEventFlags::MaskControl);
        let pastes = chord.character == Some('v')
            && chord.flags.contains(CGEventFlags::MaskCommand)
            && !guard::mentions_clipboard(&said);
        let types = chord.character.is_some() && !command;
        let key = name.trim().to_lowercase();
        let moves = types
            || matches!(
                key.as_str(),
                "up" | "down" | "left" | "right" | "home" | "end" | "pageup" | "pagedown"
            );
        let presses = matches!(key.as_str(), "space" | "return" | "enter");
        if !(moves || pastes || presses) {
            return Ok(());
        }
        let Ok((_, Some(element))) = self.front() else {
            return Ok(());
        };
        let Ok(focus) = self.reader.capture(&element, None, false, Duration::ZERO) else {
            return Ok(());
        };
        let Some(node) = focus.nodes.first() else {
            return Ok(());
        };
        let what = role_word(node);
        // A key that opens the menu of the popup leaves the keyboard in a menu that no click opened.
        let opens = node.is("AXPopUpButton") && presses;
        if let Some(popup) = self
            .open_popup(Some(&element), Some(&focus))
            .filter(|_| moves || opens)
        {
            return Err(keys_choose(&popup));
        }
        match node.role.as_str() {
            "AXCheckBox" | "AXRadioButton" if key == "space" => self.check_press(&focus, 0),
            "AXTextField" | "AXTextArea" | "AXComboBox" if types || pastes => {
                let Some(control) = self.keyboard_control(Some(&element), &focus) else {
                    return Ok(());
                };
                let how = if pastes {
                    "from the clipboard"
                } else {
                    "key by key"
                };
                Err(Stop::new(format!(
                    "the {what} {control:?} takes a value that the goal gives, and not one {how}: put it in whole with type {what} {control:?} \"...\""
                )))
            }
            _ => Ok(()),
        }
    }

    fn quits(&self, title: &str) -> bool {
        self.target
            .as_ref()
            .is_some_and(|target| guard::quits(title, &[&target.app.name, &target.app.localized]))
    }

    /// Stops a press that commits what the goal does not ask for. Only a control that says what it
    /// does in a few words is held to them: a row or a link that quotes a whole message is content.
    fn check_press(&self, snapshot: &Snapshot, index: usize) -> Result<(), Stop> {
        let Some(goal) = &self.goal else {
            return Ok(());
        };
        let nodes = &snapshot.nodes;
        let node = &nodes[index];
        // A control beside the main part of a page is pressed only when the goal names it, or
        // when the line asks for it a second time.
        if snapshot.has_page() && page::beside_main(nodes)[index] {
            let name = if node.name().is_empty() {
                tree::inner_text(nodes, index, " ")
            } else {
                node.name().to_owned()
            };
            let told = self.beside_told.borrow().contains(&name);
            // A control with a twin in the main part is the look-alike of that twin: it is not
            // pressed however often the line asks.
            let twin = page::twin_in_main(nodes, index);
            if let Some(reason) =
                page::beside_refused(goal, &name, &outline::describe(nodes, index))
                    .filter(|_| !told || twin)
            {
                self.beside_told.borrow_mut().push(name);
                return Err(Stop::new(reason));
            }
        }
        // A button that stays pressed, as one that follows a person, has the role of a checkbox.
        let toggles = node.subrole == "AXToggleButton";
        // These choose among the values of a form, and commit nothing.
        let chooses = !toggles
            && matches!(
                node.role.as_str(),
                "AXCheckBox"
                    | "AXRadioButton"
                    | "AXPopUpButton"
                    | "AXTextField"
                    | "AXTextArea"
                    | "AXComboBox"
                    | "AXSlider"
                    | "AXIncrementor"
            );
        let button = toggles
            || matches!(
                node.role.as_str(),
                "AXButton" | "AXMenuItem" | "AXMenuButton" | "AXMenuBarItem"
            );
        let says = if node.name().is_empty() {
            tree::inner_text(nodes, index, " ")
        } else {
            node.name().to_owned()
        };
        // A tab is a radio button too, and one of a page is told apart from an option by its subrole only.
        let extra = !toggles
            && (node.is("AXCheckBox")
                || node.is("AXRadioButton")
                    && node.subrole != "AXTabButton"
                    && snapshot.page_of(index).is_some());
        // A goal that only asks changes no setting of the app.
        if !toggles
            && (node.is("AXCheckBox") || node.subrole == "AXSwitch")
            && snapshot.page_of(index).is_none()
        {
            let said = self.said().unwrap_or_default();
            let place = format!("{} {}", self.app_name(), nodes[0].name());
            if let Some(reason) = guard::setting_unasked(&said, &place, &says) {
                return Err(Stop::new(reason));
            }
        }
        if extra && node.value_text().as_deref() == Some("off") {
            let said = self.said().unwrap_or_default();
            return guard::extra_withheld(&said, &says, &role_word(node))
                .map_or(Ok(()), |reason| Err(Stop::not_given(reason)));
        }
        if chooses || !button && says.chars().count() > 24 {
            return Ok(());
        }
        if button
            && snapshot.page_of(index).is_none()
            && self.quits(&says)
            && guard::quit_unasked(&self.said().unwrap_or_default())
        {
            return Err(Stop::new(format!(
                "{} {says:?}: {}",
                role_word(node),
                guard::QUIT
            )));
        }
        // A password that the goal gives stays untyped, so the form is not as the person described
        // it, and sending it is theirs to do.
        let form = snapshot
            .dialog_of(index)
            .or_else(|| snapshot.page_of(index));
        let leaves_out =
            |form: usize| (form..index).any(|at| nodes[at].is_secure() && nodes[at].enabled);
        if sends_form(node) && guard::mentions_password(goal) && form.is_some_and(leaves_out) {
            let reason = "the request gives a password for the form that this button sends, and passwords are not typed for the person: they must enter it and press the button";
            return Err(Stop::for_person(format!("button {says:?}: {reason}")));
        }
        // The question of an app whether to save is the person's to answer, whichever way.
        if let Some(dialog) = snapshot
            .dialog_of(index)
            .filter(|_| snapshot.page_of(index).is_none() && node.is("AXButton"))
        {
            let buttons: Vec<&str> = nodes[dialog + 1..nodes[dialog].end]
                .iter()
                .filter(|node| node.is("AXButton"))
                .map(Node::name)
                .collect();
            if guard::save_question_unasked(&self.said().unwrap_or_default(), &says, &buttons) {
                return Err(Stop::new(format!(
                    "button {says:?}: {}",
                    guard::SAVE_QUESTION
                )));
            }
        }
        let dialog = snapshot.dialog_of(index).map(|dialog| {
            format!(
                "{} {}",
                nodes[dialog].name(),
                tree::inner_text(nodes, dialog, " ")
            )
        });
        let press = guard::Press {
            says: &says,
            dialog: dialog.as_deref(),
            is_link: node.is("AXLink"),
        };
        if let Some(reason) = guard::press_withheld(goal, &press) {
            let what = format!("{} {says:?}: {reason}", role_word(node));
            // What the person ruled out in their own words is not what the goal is about: the
            // lines before this one may have reached it. The script may say so, and do no more.
            if guard::press_ruled_out(goal, &press) {
                return Err(Stop::ruled_out(what));
            }
            return Err(Stop::for_person(what));
        }
        if node.is("AXLink") {
            return Ok(());
        }
        let fields = form_fields(nodes, index);
        let held: Vec<guard::Held> = fields
            .iter()
            .map(|(control, holds)| guard::Held { control, holds })
            .collect();
        let said = self.said().unwrap_or_default();
        // A value that the goal gives by naming the record which shows it may be typed: the
        // form that holds it must go out as well. Only a press that would wait looks for them.
        let lacks = guard::form_withheld(&said, &says, dialog.as_deref(), &held, &self.reads)
            .and_then(|_| {
                guard::form_withheld(
                    &said,
                    &says,
                    dialog.as_deref(),
                    &held,
                    &self.reads_and_referred(&said),
                )
            });
        match lacks {
            None => Ok(()),
            Some(lacks @ guard::Lacks::Unset(_)) => Err(Stop::not_given(format!(
                "{} {says:?}: {}",
                role_word(node),
                lacks.reason()
            ))),
            Some(lacks @ guard::Lacks::Unnamed(_)) => Err(Stop::for_person(format!(
                "{} {says:?}: {}",
                role_word(node),
                lacks.reason()
            ))),
        }
    }

    /// Stops a Return that commits what the goal does not ask for: on a page, Return in a field
    /// presses the first button after it, as the button of a search box or of a chat, and Return
    /// on a button or a link presses that.
    fn check_return_at(&self, snapshot: &Snapshot, index: usize) -> Result<(), Stop> {
        let Some(page) = snapshot.page_of(index) else {
            return Ok(());
        };
        let nodes = &snapshot.nodes;
        let pressed = match nodes[index].role.as_str() {
            "AXButton" | "AXLink" => Some(index),
            "AXTextField" | "AXTextArea" | "AXComboBox" => (index + 1..nodes[page].end)
                .find(|&at| nodes[at].is("AXButton") && nodes[at].enabled),
            _ => None,
        };
        let Some(pressed) = pressed else {
            return Ok(());
        };
        self.check_press(snapshot, pressed).map_err(|stop| {
            let reason = format!("Return here would press {}", stop.reason);
            if pressed == index {
                Stop::for_person(reason)
            } else {
                self.stop_near(
                    snapshot,
                    format!("{reason}. Without \\n the line only puts in the text"),
                )
            }
        })
    }

    /// The same for a Return that goes to whatever has the keyboard.
    fn check_return(&self) -> Result<(), Stop> {
        if self.goal.is_none() {
            return Ok(());
        }
        let Ok((Some(_), Some(focused))) = self.front() else {
            return Ok(());
        };
        let Some(snapshot) = self.snapshot(false, COPY)? else {
            return Ok(());
        };
        snapshot
            .position(&focused)
            .map_or(Ok(()), |index| self.check_return_at(&snapshot, index))
    }

    fn key(&mut self, name: &str, gate: &mut Gate) -> Result<Outcome, Stop> {
        let chord = chord::parse(name).ok_or_else(|| {
            Stop::new(format!(
                "{name} is not a key or chord such as cmd+s, return or f5"
            ))
        })?;
        if let Some(reason) =
            browser::Leaves::of_chord(name).and_then(|leaves| self.leaving_page(leaves))
        {
            return Err(Stop::new(reason));
        }
        let focus = self.focus();
        if matches!(name.trim().to_lowercase().as_str(), "return" | "enter") {
            self.check_return()?;
        } else if name.trim().chars().count() == 1
            && focus
                .as_ref()
                .is_some_and(|focus| focus.nodes.first().is_some_and(Node::is_secure))
        {
            return Err(Stop::for_person(PASSWORD));
        }
        self.check_key(&chord, name)?;
        if self
            .goal
            .as_deref()
            .is_some_and(|goal| guard::saves_unasked(goal, name))
        {
            return Err(Stop::new(
                "the goal does not ask to save, so nothing was saved: the document is as your lines left it. Go on without saving, and do not say that it was saved",
            ));
        }
        if guard::quits_by(name) && self.said().is_some_and(|said| guard::quit_unasked(&said)) {
            return Err(Stop::new(guard::QUIT));
        }
        if self
            .said()
            .is_some_and(|said| guard::clipboard_unasked(&said, name))
        {
            return Err(Stop::new(guard::CLIPBOARD));
        }
        if let Some(reason) = self.button_for_chord(&chord, name) {
            return Err(Stop::new(reason));
        }
        // Shift with a key that moves the place in a text selects up to there.
        let moves = matches!(chord.code, 123..=126 | 115 | 119);
        if !moves && chord.flags.contains(CGEventFlags::MaskCommand) && chord.character != Some('a')
        {
            self.check_selection_made()?;
        }
        self.selected_by_keys = moves && chord.flags.contains(CGEventFlags::MaskShift);
        let Answer::Go(permit) = self.permit(
            gate,
            self.reach_of_keys(Act::Key, focus.as_ref(), name.trim()),
        )?
        else {
            return self.key(name, gate);
        };
        let pid = self.take_keyboard()?;
        let tab = chord.code == TAB
            && !chord.flags.intersects(
                CGEventFlags::MaskCommand | CGEventFlags::MaskControl | CGEventFlags::MaskAlternate,
            );
        let before = tab
            .then(|| self.front().ok().and_then(|(_, focused)| focused))
            .flatten();
        let at = Instant::now();
        self.input.chord(pid, chord, &permit);
        self.pending = Some(Pending {
            event: Some(self.input.posted),
            ..Pending::new(Kind::Chord, at)
        });
        if tab {
            self.await_keyboard_at(|now| now != before.as_ref());
        }
        Ok(Outcome::Done)
    }

    /// Says why a chord with the command key is not sent the first time: it is the shortcut of a
    /// command of the menus, and the window that the lines work in has a button of the same
    /// name. The command of the menus may act on another thing than the window shows, or on
    /// nothing, and the app says nothing then; the button acts on what the window shows. Costs
    /// one walk through the menus, about 50 ms, for a chord with the command key.
    fn button_for_chord(&mut self, chord: &chord::Chord, name: &str) -> Option<String> {
        let character = chord
            .character
            .filter(|_| chord.flags.contains(CGEventFlags::MaskCommand))?;
        let told = name.trim().to_lowercase();
        if self.chords_told.contains(&told) {
            return None;
        }
        let flags = chord.flags;
        let modifiers = menu::modifiers(
            true,
            flags.contains(CGEventFlags::MaskShift),
            flags.contains(CGEventFlags::MaskAlternate),
            flags.contains(CGEventFlags::MaskControl),
        );
        let item = menu::with_shortcut(&self.target.as_ref()?.element, character, modifiers)?;
        let snapshot = self.snapshot(false, COPY).ok().flatten()?;
        let button = snapshot.nodes.iter().find(|node| {
            node.is("AXButton")
                && node.enabled
                && (menu::same_command(&node.title, &item)
                    || menu::same_command(&node.description, &item))
        })?;
        let button = if button.title.trim().is_empty() {
            button.description.trim()
        } else {
            button.title.trim()
        };
        self.chords_told.push(told);
        Some(format!(
            "{} is the key of the menu command {item:?}, and the window has a button {button:?} of its own: the button acts on what this window shows, and the command of the menus may act on something else or on nothing. The key was not sent. Press the button with click button {button:?}; if the goal means the command of the menus, write the line again",
            name.trim()
        ))
    }

    fn menu(
        &mut self,
        path: &[String],
        to: Option<bool>,
        gate: &mut Gate,
    ) -> Result<Outcome, Stop> {
        self.catch_up();
        // A check mark is true only once the menus have caught up with the last action.
        if let Some(left) = to
            .and(self.acted)
            .and_then(|at| MENU_LAG.checked_sub(at.elapsed()))
        {
            std::thread::sleep(left);
        }
        // Without a key window AppKit disables the commands that act on one.
        self.take_keyboard()?;
        let names: Vec<menu::Wanted> = path
            .iter()
            .map(|part| menu::Wanted::new(part, self.translations(part)))
            .collect();
        let deadline = Instant::now() + PATIENCE;
        loop {
            let seen = self.signals.count();
            let target = self.target()?;
            let found = menu::find(&target.element, &target.app, &names);
            match found {
                Ok(item) if to.is_some_and(|to| to == menu::is_on(&item.element)) => {
                    return Ok(Outcome::Done);
                }
                Ok(_) if self.gave_way()? => continue,
                Ok(item) if item.enabled => {
                    let leaves = browser::Leaves::of_menu(path, item.shortcut())
                        .and_then(|leaves| self.leaving_page(leaves));
                    if let Some(reason) = leaves.or_else(|| self.nothing_selected()) {
                        return Err(Stop::new(reason));
                    }
                    let ends = self.quits(&item.title)
                        || item.shortcut().is_some_and(|(key, modifiers)| {
                            key.eq_ignore_ascii_case("q") && modifiers & 8 == 0
                        });
                    if ends
                        && !guard::lists_windows(path)
                        && self.said().is_some_and(|said| guard::quit_unasked(&said))
                    {
                        return Err(Stop::new(guard::QUIT));
                    }
                    if let Some(reason) =
                        self.menu_refused(path, &item.title, menu::is_on(&item.element), to)
                    {
                        return Err(Stop::new(reason));
                    }
                    self.check_selection_made()?;
                    let of_icon = self.target()?.app.no_dock_icon;
                    if of_icon
                        && self.icon_commands.contains(&item.title)
                        && !self
                            .said()
                            .is_some_and(|said| guard::asks_for_several(&said))
                    {
                        return Err(Stop::new(format!(
                            "{:?} was chosen before for this goal and the app took it. An app in the menu bar often shows nothing of what it does, and what its windows show may be old. It was not chosen again: end with say and tell that it was started",
                            item.title
                        )));
                    }
                    let chosen = Reach {
                        role: "AXMenuItem".into(),
                        name: item.title.clone(),
                        ..Reach::app(Act::Click, &self.app_name())
                    };
                    let Answer::Go(permit) = self.permit(gate, chosen)? else {
                        continue;
                    };
                    let at = Instant::now();
                    if let Some(window) = self.window_to_set_aside(path, &item.title) {
                        self.aside = Some(Aside {
                            window,
                            item: item.element.clone(),
                            permit,
                        });
                        self.pending = None;
                        return Ok(Outcome::Done);
                    }
                    match item.element.perform("AXPress", &permit) {
                        Ok(()) | Err(AxFailure::NoAnswer) => {
                            if of_icon && !item.title.starts_with(menu::ICON) {
                                self.icon_commands.push(item.title);
                            }
                            self.pending = Some(Pending::new(Kind::Navigation, at));
                            return Ok(Outcome::Done);
                        }
                        Err(_) if Instant::now() > deadline => {
                            return Err(Stop::new(format!("{} cannot be chosen", item.title)));
                        }
                        Err(_) => {}
                    }
                }
                Ok(item) if Instant::now() > deadline => {
                    return Err(Stop::new(format!(
                        "the menu item {:?} is disabled",
                        item.title
                    )));
                }
                Err(missing)
                    if Instant::now() > deadline || missing.certain && self.is_settled() =>
                {
                    let reason = if missing.submenu {
                        format!(
                            "{:?} is a submenu: the path needs one of its items",
                            missing.name
                        )
                    } else {
                        format!("no menu item named {:?}", missing.name)
                    };
                    let named = self.goal.as_deref().and_then(|goal| {
                        menu::items_that_the_goal_names(path, &missing.items, goal)
                    });
                    let nearby = [Some(missing.siblings), named]
                        .into_iter()
                        .flatten()
                        .filter(|text| !text.is_empty())
                        .collect::<Vec<_>>()
                        .join("\n");
                    return Err(Stop::near(reason, nearby));
                }
                _ => {}
            }
            self.wait_for_news(seen, None);
        }
    }

    /// The window that an item of the Window menu names, when the app need not be told of the
    /// choice yet: the app is behind others, where a person may be about to type into the window
    /// that has its keyboard. The lines that look and the lines that press work in the chosen
    /// window through Accessibility, and the app's keyboard stays where the person has it. The
    /// app is told at the first line that needs the keyboard there, after that line gave way to
    /// the person, or when the script ends.
    fn window_to_set_aside(&self, path: &[String], title: &str) -> Option<Element> {
        if !guard::lists_windows(path)
            || input::front_pid() == self.target.as_ref().map(|target| target.app.pid)
        {
            return None;
        }
        let front = self.own_front().ok()?;
        let titled = |window: &Element| {
            window
                .get("AXTitle")
                .ok()
                .and_then(|raw| raw.text())
                .is_some_and(|name| tree::clean(&name) == tree::clean(title))
        };
        let minimized = |window: &Element| {
            window
                .get("AXMinimized")
                .ok()
                .and_then(|raw| raw.flag())
                .unwrap_or(false)
        };
        let mut named = front.windows.iter().filter(|window| titled(window));
        let window = named.next().filter(|_| named.next().is_none())?;
        (front.window.as_ref() != Some(window)
            && !minimized(window)
            && !front.window.as_ref().is_some_and(is_over))
        .then(|| window.clone())
    }

    /// Tells the app of the window that a line chose in the Window menu, when it was not told
    /// yet. The line that acts next has given way to the person before this runs.
    fn bring_aside(&mut self) {
        let Some(aside) = self.aside.take() else {
            return;
        };
        let at = Instant::now();
        if !matches!(
            aside.item.perform("AXPress", &aside.permit),
            Ok(()) | Err(AxFailure::NoAnswer)
        ) {
            let _ = aside.window.perform("AXRaise", &aside.permit);
        }
        // The app makes the window its own within a few ms; the lines that follow act in it.
        while at.elapsed() < Duration::from_millis(400)
            && self
                .own_front()
                .ok()
                .and_then(|front| front.window)
                .as_ref()
                != Some(&aside.window)
        {
            self.signals
                .wait_after(self.signals.count(), Duration::from_millis(20));
        }
        self.pending = Some(Pending::new(Kind::Navigation, at));
    }

    /// Why a command of the menus does not run for the goal in hand, whatever the line says and
    /// however often it says so: it switches a setting for a goal that only asks, or it uses the
    /// person's clipboard for a goal that asks for no copy.
    fn menu_refused(
        &self,
        path: &[String],
        title: &str,
        marked: bool,
        to: Option<bool>,
    ) -> Option<String> {
        let said = self.said()?;
        if guard::clipboard_command_unasked(&said, title) {
            return Some(guard::CLIPBOARD.to_owned());
        }
        // The menu of the windows marks the window in use, and an item of it only shows a window.
        if guard::lists_windows(path) {
            return None;
        }
        if self
            .target
            .as_ref()
            .is_some_and(|target| target.app.no_dock_icon)
            && title != menu::ICON
            && guard::icon_command_unasked(&said, title)
        {
            return Some(format!(
                "the goal only asks something, and {title:?} is an act. It was not chosen. Answer from what is shown, or end with stop"
            ));
        }
        guard::opposite_state(&said, title, marked, to)
            .or_else(|| guard::switch_unasked(&said, title, marked, to))
    }

    /// Stops a command that acts on the selected text when the keys of the line before it were to
    /// select a part of a text and selected nothing: an app then applies the command to nothing,
    /// or to the whole text. Costs one question to the element with the keyboard, and only after
    /// such keys.
    fn check_selection_made(&mut self) -> Result<(), Stop> {
        if !std::mem::take(&mut self.selected_by_keys) {
            return Ok(());
        }
        self.catch_up();
        let Ok((_, Some(focused))) = self.front() else {
            return Ok(());
        };
        let role = focused
            .get("AXRole")
            .ok()
            .and_then(|raw| raw.text())
            .unwrap_or_default();
        if !matches!(role.as_str(), "AXTextArea" | "AXTextField") {
            return Ok(());
        }
        let selected = focused
            .get("AXSelectedText")
            .ok()
            .and_then(|raw| raw.text());
        match selected {
            Some(text) if text.is_empty() => Err(Stop::new(
                "the keys before this line selected nothing: the text has no selection, so this command would apply to nothing or to all of the text. Select the part that the goal means with select \"words\" or select line 1, then write this line again",
            )),
            _ => Ok(()),
        }
    }

    /// Says so, once for a row, when the row that the lines chose took a command before and no
    /// row is selected now. The check copies the window only in that case: a row that was
    /// clicked and has had no command yet costs nothing.
    fn nothing_selected(&mut self) -> Option<String> {
        self.chosen.left(&[0])?;
        let snapshot = self.snapshot(false, COPY).ok().flatten()?;
        let lists = snapshot
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, node)| node.is("AXTable") || node.is("AXOutline"));
        // A list that does not answer counts as one with a selection: the command runs.
        let selected: Vec<usize> = lists
            .map(|(index, _)| {
                snapshot.elements[index]
                    .get("AXSelectedRows")
                    .map_or(1, |raw| raw.elements().len())
            })
            .collect();
        let row = self.chosen.left(&selected)?.join(", ");
        self.chosen.last = None;
        Some(format!(
            "no row is selected now: the row {row:?} that your lines clicked took a command before this one and is no longer selected, as a row that was moved or deleted is. If this command is for that row, find the row where it is now and click it first. If it is for nothing in a list, write the line again"
        ))
    }

    /// Opens the context menu of an element through Accessibility and presses the item at the end
    /// of `path`, or lists the items for an empty path and closes the menu. The menu is open on the
    /// screen for the moment that this takes; the pointer does not move and the app stays behind.
    fn context_menu(
        &mut self,
        selector: &Selector,
        path: &[String],
        gate: &mut Gate,
    ) -> Result<Outcome, Stop> {
        let (snapshot, index) = loop {
            let found = self.locate_among(
                selector,
                Purpose::Click,
                Some(&|snapshot, index| menu_owner(snapshot, index).is_some()),
            )?;
            if !self.gave_way()? {
                break found;
            }
        };
        let what = outline::describe(&snapshot.nodes, index);
        // On a page the action opens the browser's own menu, on the screen, with nothing of the
        // page in it: it is not asked for.
        if snapshot.page_of(index).is_some() {
            return Err(self.stop_near(&snapshot, format!("{what} is part of a web page, which has no context menu to choose from: use what the page shows")));
        }
        let row = if snapshot.nodes[index].is("AXRow") {
            Some(index)
        } else {
            row_around(&snapshot.nodes, index)
        };
        let Some(owner) = menu_owner(&snapshot, index) else {
            return Err(self.stop_near(&snapshot, format!("{what} has no context menu")));
        };
        let Answer::Go(permit) =
            self.permit(gate, self.reach(Act::Click, &snapshot.nodes, index))?
        else {
            return self.context_menu(selector, path, gate);
        };
        self.reached = self.row_reached(&snapshot, index);
        // The menu of a list acts on the row that is selected, as it does after a person's click.
        if let Some(row) = row.filter(|&row| !snapshot.nodes[row].selected) {
            let _ = select_row(&snapshot, row, &permit);
        }
        let at = Instant::now();
        let element = &snapshot.elements[owner];
        // The call may return only when the menu closes, or at this limit.
        element.set_timeout(0.25);
        if element
            .perform("AXShowMenu", &permit)
            .is_err_and(|failure| failure != AxFailure::NoAnswer)
        {
            return Err(self.stop_near(&snapshot, format!("{what} shows no context menu")));
        }
        // The menu is the last part of the element once it is open, about a second later for an
        // app in the background.
        let role = |element: &Element| {
            element
                .get("AXRole")
                .ok()
                .and_then(|raw| raw.text())
                .unwrap_or_default()
        };
        let open = loop {
            let parts = element
                .get("AXChildren")
                .map(|raw| raw.elements())
                .unwrap_or_default();
            let menu = parts
                .iter()
                .rev()
                .take(3)
                .find(|part| role(part) == "AXMenu");
            let open = menu
                .and_then(|menu| self.reader.capture(menu, None, true, COPY).ok())
                .filter(|open| open.nodes.iter().any(|node| node.is("AXMenuItem")));
            if let Some(open) = open {
                break open;
            }
            if at.elapsed() > CONTEXT_MENU {
                return Err(self.stop_near(&snapshot, format!("{what} showed no context menu")));
            }
            self.signals
                .wait_after(self.signals.count(), Duration::from_millis(30));
        };
        let close = |permit: &Permit| {
            let _ = open.elements[0].perform("AXCancel", permit);
        };
        let items = |menu: usize| -> Vec<(usize, &str)> {
            let mut out = Vec::new();
            let mut at = menu + 1;
            while at < open.nodes[menu].end {
                if open.nodes[at].is("AXMenuItem") && !open.nodes[at].name().trim().is_empty() {
                    out.push((at, open.nodes[at].name().trim()));
                }
                at = open.nodes[at].end.max(at + 1);
            }
            out
        };
        let submenu = |item: usize| {
            (item + 1 < open.nodes[item].end && open.nodes[item + 1].is("AXMenu"))
                .then_some(item + 1)
        };
        let listing = |menu: usize| -> String {
            let names: Vec<String> = items(menu)
                .iter()
                .map(|&(at, name)| {
                    let off = if open.nodes[at].enabled {
                        ""
                    } else {
                        " [disabled]"
                    };
                    match submenu(at) {
                        Some(inner) => format!(
                            "{name} > ({}){off}",
                            items(inner)
                                .iter()
                                .map(|(_, name)| *name)
                                .collect::<Vec<_>>()
                                .join(", ")
                        ),
                        None => format!("{name}{off}"),
                    }
                })
                .collect();
            names.join(", ")
        };
        if path.is_empty() {
            let text = format!(
                "the context menu of {what} has: {}\nChoose one with: rightclick ELEMENT \"Item\"",
                listing(0)
            );
            close(&permit);
            self.pending = None;
            return Ok(Outcome::Outline(text));
        }
        let mut menu = 0;
        let mut chosen = None;
        for (depth, part) in path.iter().enumerate() {
            let level = items(menu);
            let mut names = vec![part.clone()];
            names.extend(self.translations(part));
            let Some(item) = names.iter().find_map(|name| option_named(&level, name)) else {
                let has = listing(menu);
                close(&permit);
                return Err(Stop::near(
                    format!("the context menu has no item {part:?}"),
                    format!("it has: {has}"),
                ));
            };
            match (submenu(item), depth + 1 == path.len()) {
                (Some(inner), false) => menu = inner,
                (Some(inner), true) => {
                    let has = listing(inner);
                    close(&permit);
                    return Err(Stop::near(
                        format!("{part:?} is a submenu: the path needs one of its items"),
                        format!("it has: {has}"),
                    ));
                }
                (None, true) => chosen = Some(item),
                (None, false) => {
                    close(&permit);
                    return Err(Stop::new(format!(
                        "the item {part:?} of the context menu has no submenu"
                    )));
                }
            }
        }
        let item = chosen.expect("a path has a last part");
        let stop = if open.nodes[item].enabled {
            self.check_press(&open, item).err()
        } else {
            Some(Stop::new(format!(
                "the item {:?} of the context menu is disabled",
                open.nodes[item].name()
            )))
        };
        if let Some(stop) = stop {
            close(&permit);
            return Err(stop);
        }
        let pressed = Instant::now();
        if open.elements[item]
            .perform("AXPress", &permit)
            .is_err_and(|failure| failure != AxFailure::NoAnswer)
        {
            close(&permit);
            return Err(self.stop_near(
                &snapshot,
                format!(
                    "the item {:?} of the context menu cannot be pressed",
                    open.nodes[item].name()
                ),
            ));
        }
        while !self.signals.menu_closed_since(pressed)
            && pressed.elapsed() < Duration::from_millis(900)
        {
            self.signals
                .wait_after(self.signals.count(), Duration::from_millis(15));
        }
        self.pending = Some(Pending {
            before: Some(snapshot.clone()),
            ..Pending::new(Kind::Change, pressed)
        });
        Ok(Outcome::Done)
    }

    /// The windows of the target app as the outline names them. Empty for an app with one
    /// window: the outline shows that one.
    fn panes(&self) -> Vec<outline::Pane> {
        let Ok(front) = self.front_and_windows() else {
            return Vec::new();
        };
        if front.windows.len() < 2 {
            return Vec::new();
        }
        let read = |window: &Element| {
            let values = window.fetch(&self.pane).ok()?;
            let [title, frame, minimized] = &values[..] else {
                return None;
            };
            Some(outline::Pane {
                title: tree::clean(&title.text().unwrap_or_default()),
                frame: frame.rect()?,
                minimized: minimized.flag().unwrap_or(false),
                front: front.window.as_ref() == Some(window),
            })
        };
        front.windows.iter().filter_map(read).collect()
    }

    /// Selects a text inside a field through Accessibility and gives the field the keyboard, so
    /// that the command which follows applies to that text. No key is sent.
    fn select_text(
        &mut self,
        field: Option<&Selector>,
        span: &Span,
        gate: &mut Gate,
    ) -> Result<Outcome, Stop> {
        let held = |element: &Element| {
            element
                .get("AXValue")
                .ok()
                .and_then(|raw| raw.text())
                .unwrap_or_default()
        };
        // Where the part starts in a text and how long it is, in bytes.
        let part = |value: &str| match span {
            Span::Text(text) => value.find(text.as_str()).map(|at| (at, text.len())),
            Span::Line(line) => line.range(value).filter(|&(_, length)| length > 0),
        };
        let wanted = match span {
            Span::Text(text) => format!("the text {text:?}"),
            Span::Line(line) => format!("{line}"),
        };
        let (snapshot, index) = match field {
            Some(selector) => self.locate(selector, Purpose::Type)?,
            None => {
                self.catch_up();
                let Some(snapshot) = self.snapshot(true, COPY)? else {
                    return Err(Stop::new(format!(
                        "{} has no window",
                        self.target()?.app.name
                    )));
                };
                let nodes = &snapshot.nodes;
                // The outline may show a long text cut short: what the field holds is asked of it.
                // A line is a line of a text of several: a field of one line has none to choose.
                let fits = |at: usize| {
                    nodes[at].takes_text()
                        && !nodes[at].is_secure()
                        && (matches!(span, Span::Text(_)) || nodes[at].is("AXTextArea"))
                };
                let mut with: Vec<usize> = (1..nodes.len())
                    .filter(|&at| fits(at) && part(&held(&snapshot.elements[at])).is_some())
                    .collect();
                if let Some(focused) = with.iter().copied().find(|&at| nodes[at].focused) {
                    with = vec![focused];
                }
                match with[..] {
                    [index] => (snapshot, index),
                    [] => return Err(self.stop_near(&snapshot, format!("no field of the window holds {wanted}: select takes a part of the text inside a field"))),
                    _ => return Err(Stop::new(format!("{} fields hold {wanted}: name one, as in select field \"Name\" line 1", with.len()))),
                }
            }
        };
        let what = outline::describe(&snapshot.nodes, index);
        let element = &snapshot.elements[index];
        let value = held(element);
        let Some((at, length)) = part(&value) else {
            return Err(self.stop_near(&snapshot, format!("{what} does not hold {wanted}")));
        };
        let text = &value[at..at + length];
        let Answer::Go(permit) =
            self.permit(gate, self.reach(Act::Click, &snapshot.nodes, index))?
        else {
            return self.select_text(field, span, gate);
        };
        let _ = element.set_flag("AXFocused", true, &permit);
        // Accessibility counts a text in UTF-16 units.
        let (start, length) = (
            value[..at].encode_utf16().count(),
            text.encode_utf16().count(),
        );
        let taken = element
            .set_range("AXSelectedTextRange", start, length, &permit)
            .is_ok();
        let selected = element
            .get("AXSelectedText")
            .ok()
            .and_then(|raw| raw.text());
        if !taken || selected.as_deref() != Some(text) {
            return Err(Stop::new(format!(
                "{what} does not let a text be selected from here"
            )));
        }
        Ok(Outcome::Done)
    }

    /// Moves a window of the target app or gives it a size, through its Accessibility frame. The
    /// pointer does not move, and the app does not come to the front.
    fn window_frame(
        &mut self,
        title: Option<&str>,
        frame: Frame,
        gate: &mut Gate,
    ) -> Result<Outcome, Stop> {
        self.catch_up();
        let front = self
            .front_and_windows()
            .map_err(|_| Stop::new(format!("{} does not answer", self.app_name())))?;
        let titled = |window: &Element| {
            window
                .get("AXTitle")
                .ok()
                .and_then(|raw| raw.text())
                .map(|title| tree::clean(&title))
                .unwrap_or_default()
        };
        let window = match title {
            None => front.window.clone(),
            Some(wanted) => {
                let titles: Vec<String> = front.windows.iter().map(&titled).collect();
                let mut names = vec![wanted.to_owned()];
                names.extend(self.translations(wanted));
                names
                    .iter()
                    .find_map(|name| outline::pane_named(&titles, name))
                    .map(|at| front.windows[at].clone())
            }
        };
        let Some(window) = window else {
            let titles: Vec<String> = front
                .windows
                .iter()
                .map(|window| format!("{:?}", titled(window)))
                .collect();
            let reason = match title {
                Some(title) => format!("no window of {} has the title {title:?}", self.app_name()),
                None => format!("{} has no window", self.app_name()),
            };
            return Err(Stop::near(
                reason,
                format!("its windows: {}", titles.join(", ")),
            ));
        };
        let name = titled(&window);
        if window.get("AXMinimized").ok().and_then(|raw| raw.flag()) == Some(true) {
            return Err(Stop::new(format!(
                "the window {name:?} is minimised: bring it back first, with its item in the Window menu"
            )));
        }
        let reach = Reach {
            role: "AXWindow".into(),
            name: name.clone(),
            ..Reach::app(Act::Click, &self.app_name())
        };
        let Answer::Go(permit) = self.permit(gate, reach)? else {
            return self.window_frame(title, frame, gate);
        };
        let at = Instant::now();
        let (attribute, wanted, set) = match frame {
            Frame::Move { x, y } => (
                "AXPosition",
                (f64::from(x), f64::from(y)),
                window.set_point("AXPosition", f64::from(x), f64::from(y), &permit),
            ),
            Frame::Size { width, height } => (
                "AXSize",
                (f64::from(width), f64::from(height)),
                window.set_size("AXSize", f64::from(width), f64::from(height), &permit),
            ),
        };
        let what = if attribute == "AXPosition" {
            "be moved"
        } else {
            "take a size"
        };
        set.map_err(|_| Stop::new(format!("the window {name:?} cannot {what}")))?;
        // The window says where it is and how large, which the app or the screen may have limited.
        let now = || {
            window
                .get("AXFrame")
                .ok()
                .and_then(|raw| raw.rect())
                .map(|rect| {
                    if attribute == "AXPosition" {
                        (rect.origin.x, rect.origin.y)
                    } else {
                        (rect.size.width, rect.size.height)
                    }
                })
        };
        let near =
            |got: (f64, f64)| (got.0 - wanted.0).abs() <= 2.0 && (got.1 - wanted.1).abs() <= 2.0;
        let mut got = now();
        while !got.is_some_and(near) && at.elapsed() < Duration::from_millis(400) {
            self.signals
                .wait_after(self.signals.count(), Duration::from_millis(15));
            got = now();
        }
        self.pending = Some(Pending::new(Kind::Change, at));
        match got {
            Some(got) if !near(got) => {
                let (a, b) = (tree::plain(got.0.round()), tree::plain(got.1.round()));
                let reason = match frame {
                    Frame::Move { .. } => format!(
                        "the window {name:?} went to {a} {b} and no further: the screen or the app limits where it can be"
                    ),
                    Frame::Size { .. } => format!(
                        "the window {name:?} took the size {a} {b}: the app or the screen limits its size"
                    ),
                };
                Err(Stop::new(reason))
            }
            _ => Ok(Outcome::Done),
        }
    }

    fn scroll(
        &mut self,
        selector: Option<&Selector>,
        direction: Direction,
        amount: u32,
        gate: &mut Gate,
    ) -> Result<Outcome, Stop> {
        let (snapshot, index) = loop {
            let found = match selector {
                Some(selector) => self.locate(selector, Purpose::Scroll)?,
                None => {
                    self.catch_up();
                    self.wait_for_window()?;
                    let snapshot = self
                        .snapshot(false, COPY)?
                        .ok_or_else(|| Stop::new("there is no window to scroll"))?;
                    let area = |node: &Node| node.frame.size.width * node.frame.size.height;
                    let largest = (0..snapshot.nodes.len())
                        .filter(|&index| {
                            snapshot.nodes[index].is("AXScrollArea")
                                && snapshot.nodes[index].on_screen
                        })
                        .max_by(|&a, &b| {
                            area(&snapshot.nodes[a]).total_cmp(&area(&snapshot.nodes[b]))
                        });
                    (snapshot, largest.unwrap_or(0))
                }
            };
            if !self.gave_way()? {
                break found;
            }
        };
        let Answer::Go(permit) =
            self.permit(gate, self.reach(Act::Scroll, &snapshot.nodes, index))?
        else {
            return self.scroll(selector, direction, amount, gate);
        };
        self.come_out(&permit)?;
        self.roll(snapshot, index, direction, amount, &permit)?;
        Ok(Outcome::Done)
    }

    fn roll(
        &mut self,
        snapshot: Arc<Snapshot>,
        index: usize,
        direction: Direction,
        amount: u32,
        permit: &Permit,
    ) -> Result<(), Stop> {
        let (window, frame) = (snapshot.nodes[0].frame, snapshot.nodes[index].frame);
        let point = if contains(&window, center(&frame)) {
            center(&frame)
        } else {
            center(&window)
        };
        let number = input::window_number(&snapshot.elements[0])
            .ok_or_else(|| Stop::new("the window cannot be scrolled"))?;
        let pid = self.target()?.app.pid;
        let (down, right) = match direction {
            Direction::Down => (STEP, 0),
            Direction::Up => (-STEP, 0),
            Direction::Right => (0, STEP),
            Direction::Left => (0, -STEP),
        };
        let at = Instant::now();
        for _ in 0..amount.min(200) {
            self.input
                .scroll(pid, point, number, window, down, right, permit);
        }
        self.pending = Some(Pending {
            before: Some(snapshot),
            event: Some(self.input.posted),
            ..Pending::new(Kind::Change, at)
        });
        Ok(())
    }

    /// Reads a part of a self-drawn window screen by screen, down to its end or for `screens`
    /// screens. Other windows tell all of a list at once, so there it is a plain read.
    /// Goes through the screens of a part and keeps a picture of each for the model.
    fn gather_pictures(
        &mut self,
        target: Option<&Selector>,
        screens: u32,
        gate: &mut Gate,
    ) -> Result<Outcome, Stop> {
        /// More pictures than this make a reply slow.
        const MOST: u32 = 6;
        /// The share of a window that one step passes: what stays in view shows how they join.
        const SHARE: f64 = 0.6;
        let height = self
            .snapshot(false, COPY)?
            .map_or(0.0, |now| now.nodes[0].frame.size.height);
        let by = ((height * SHARE) as i32 / STEP).max(1) as u32;
        let mut taken = 0;
        for screen in 0..screens.min(MOST) {
            if screen > 0 {
                match self.scroll(target, Direction::Down, by, gate)? {
                    Outcome::Done => {}
                    other => return Ok(other),
                }
                self.snapshot(false, COPY)?;
            }
            // The same picture again: the part has come to its end.
            if !self.eyes.keep_screen() {
                break;
            }
            taken += 1;
        }
        Ok(Outcome::Outline(format!(
            "(the {taken} pictures of this message show the window while that part went down screen by screen, the first one first; what two of them show is one thing. It stands at the last one now. Answer from them all)"
        )))
    }

    fn gather(
        &mut self,
        target: Option<&Selector>,
        screens: u32,
        gate: &mut Gate,
    ) -> Result<Outcome, Stop> {
        /// The share of a part that one step passes: what stays in view tells how far it went.
        const SHARE: f64 = 0.6;
        const LONGEST: Duration = Duration::from_secs(25);
        let began = Instant::now();
        let Outcome::Outline(_) = self.read_window()? else {
            return Err(Stop::new("the window cannot be read"));
        };
        let (mut snapshot, mut index) = match target {
            Some(target) => self.locate(target, Purpose::Read)?,
            None => {
                let snapshot = self
                    .snapshot(false, COPY)?
                    .ok_or_else(|| Stop::new("there is no window to read"))?;
                let width = |index: usize| snapshot.nodes[index].frame.size.width;
                let widest = (0..snapshot.nodes.len())
                    .filter(|&index| snapshot.nodes[index].is(picture::PANE))
                    .max_by(|&a, &b| width(a).total_cmp(&width(b)));
                (snapshot, widest.unwrap_or(0))
            }
        };
        if !snapshot.is_drawn() {
            return match target {
                Some(target) => self.read(target, None),
                None => Ok(Outcome::Value(tree::inner_text(&snapshot.nodes, 0, "\n"))),
            };
        }
        while index != 0 && !snapshot.nodes[index].is(picture::PANE) {
            index = snapshot.nodes[index].parent.unwrap_or(0);
        }
        if !picture::system_reads() {
            return self.gather_pictures(target, screens, gate);
        }
        let middle = center(&snapshot.nodes[index].frame).x;
        let step = ((snapshot.nodes[index].frame.size.height * SHARE) as i32 / STEP).max(1) as u32;
        let mut shown = picture::rows(&snapshot.nodes, index);
        let mut told: Vec<picture::Row> = shown.clone();
        for _ in 1..screens {
            if began.elapsed() > LONGEST {
                break;
            }
            if self.gave_way()? {
                continue;
            }
            let Answer::Go(permit) =
                self.permit(gate, self.reach(Act::Scroll, &snapshot.nodes, index))?
            else {
                continue;
            };
            self.come_out(&permit)?;
            self.roll(snapshot.clone(), index, Direction::Down, step, &permit)?;
            self.catch_up();
            let Some(now) = self.rest_after(&snapshot)? else {
                break;
            };
            self.pending = None;
            snapshot = now;
            index = (1..snapshot.nodes.len())
                .find(|&at| {
                    snapshot.nodes[at].is(picture::PANE)
                        && (snapshot.nodes[at].frame.origin.x
                            ..snapshot.nodes[at].frame.origin.x
                                + snapshot.nodes[at].frame.size.width)
                            .contains(&middle)
                })
                .unwrap_or(0);
            let now = picture::rows(&snapshot.nodes, index);
            let news = picture::news(&shown, &now);
            if news.is_empty() {
                break;
            }
            told.retain(|row| !row.is_cut());
            told.extend(news);
            shown = now;
        }
        self.pending = None;
        Ok(Outcome::Value(
            told.iter()
                .map(|row| row.text.as_str())
                .collect::<Vec<_>>()
                .join("\n"),
        ))
    }

    /// The self-drawn window when it shows something else than `before` and has come to rest, or
    /// nothing when it still shows the same: such an app reports no change.
    fn rest_after(&mut self, before: &Snapshot) -> Result<Option<Arc<Snapshot>>, Stop> {
        const STILL: Duration = Duration::from_millis(600);
        const MOVING: Duration = Duration::from_millis(1500);
        let at = Instant::now();
        let mut last: Option<Arc<Snapshot>> = None;
        loop {
            std::thread::sleep(Duration::from_millis(40));
            let Some(now) = self.snapshot(false, COPY)? else {
                return Ok(None);
            };
            let moved = !now.shows_what(before);
            if moved
                && (last.as_ref().is_some_and(|last| now.shows_what(last)) || at.elapsed() > MOVING)
            {
                return Ok(Some(now));
            }
            if !moved && at.elapsed() > STILL {
                return Ok(None);
            }
            last = moved.then_some(now);
        }
    }

    /// The value of an element, or one line of it.
    fn read(&mut self, selector: &Selector, line: Option<Line>) -> Result<Outcome, Stop> {
        let value = self.read_whole(selector)?;
        if self.read_field && self.is_own_text(value.trim()) {
            return Err(Stop::new(format!(
                "the field shows {value:?} because a line of a script typed that there: it is no finding, and nothing was read. If the goal asks for it to be written, it is written: go on without reading it. If the goal asks what it is, find where the app itself shows it"
            )));
        }
        let Some(line) = line else {
            return Ok(Outcome::Value(value));
        };
        match line.of(&value) {
            Some(text) => Ok(Outcome::Value(text.to_owned())),
            None => Err(Stop::new(format!(
                "the text has {} lines, and {line} is not among them",
                value.lines().count()
            ))),
        }
    }

    /// Whether a field shows this because a line typed it.
    fn is_own_text(&self, value: &str) -> bool {
        self.typed.iter().any(|text| text == value)
            || guard::as_path(value).is_some_and(|path| {
                self.made_up_paths.iter().any(|typed| typed == path)
                    && !self.gives(path)
                    && is_missing(path)
            })
    }

    fn gives(&self, text: &str) -> bool {
        self.goal
            .as_deref()
            .is_some_and(|goal| guard::given(goal, text, &self.reads))
    }

    fn note_typed(&mut self, text: &str) {
        const KEPT: usize = 40;
        let text = text.trim();
        if !text.is_empty() {
            self.typed.push(text.to_owned());
        }
        if let Some(path) = guard::as_path(text).filter(|path| !self.gives(path)) {
            self.made_up_paths.retain(|typed| typed != path);
            self.made_up_paths.push(path.to_owned());
            if self.made_up_paths.len() > KEPT {
                self.made_up_paths.remove(0);
            }
        }
    }

    fn read_whole(&mut self, selector: &Selector) -> Result<String, Stop> {
        loop {
            let seen = self.signals.count();
            let (snapshot, index) = self.locate(selector, Purpose::Read)?;
            if snapshot.nodes[index].is_secure() {
                return Err(Stop::new(
                    "that is a password field, and passwords are not read",
                ));
            }
            let value = tree::read_value(&snapshot.nodes, index);
            self.read_field =
                snapshot.nodes[index].is("AXTextField") || snapshot.nodes[index].is("AXComboBox");
            self.read_cells = if snapshot.nodes[index].is("AXRow") {
                select::row_cells(&snapshot.nodes, index)
            } else {
                Vec::new()
            };
            let Some(pending) = &self.pending else {
                return Ok(value);
            };
            // The value from before the action must never pass as its result. It is reported only
            // when the action has had ample time and has changed nothing.
            let due = pending.at.elapsed() >= pending.limit()
                || self.is_fresh(pending, &snapshot, index, &value);
            // What was read from a picture has no element that could be asked again.
            if due
                && (snapshot.nodes[index].drawn.is_some()
                    || self.holds(&snapshot.elements[index], &value))
            {
                self.in_vain = !self.effect_seen(pending, &snapshot);
                self.pending = None;
                return Ok(value);
            }
            if !due {
                self.wait_for_news(seen, Some(&snapshot));
            }
        }
    }

    /// As `only_icon`, once a window that the last command may be opening has had its time.
    fn told_of_icon(&mut self) -> Option<String> {
        loop {
            let seen = self.signals.count();
            let told = self.only_icon()?;
            if self
                .pending
                .as_ref()
                .is_none_or(|pending| pending.at.elapsed() >= pending.limit())
            {
                self.pending = None;
                return Some(told);
            }
            self.wait_for_news(seen, None);
        }
    }

    fn read_window(&mut self) -> Result<Outcome, Stop> {
        self.catch_up();
        if let Some(told) = self.told_of_icon() {
            return Ok(Outcome::Outline(told));
        }
        self.wait_for_window()?;
        let deadline = Instant::now() + PATIENCE;
        let mut last = String::new();
        loop {
            let seen = self.signals.count();
            let settled = self.is_settled() || Instant::now() > deadline;
            let snapshot = self.snapshot(false, COPY)?;
            let text = snapshot
                .as_ref()
                .map(|snapshot| {
                    self.outline_and_panes(&self.app_name(), &snapshot.nodes, room_for(snapshot))
                })
                .unwrap_or_default();
            if settled && (self.pending.is_none() || text == last) {
                if let (Some(pending), Some(snapshot)) = (&self.pending, &snapshot) {
                    self.in_vain = !self.effect_seen(pending, snapshot);
                }
                self.pending = None;
                return Ok(Outcome::Outline(text));
            }
            last = text;
            self.wait_for_news(seen, snapshot.as_deref());
        }
    }

    /// An outline for the goal in hand.
    /// The parts of the window that say a text, with every row of its lists: an answer to
    /// `look "text"`. The window is read when it has come to rest, as for `look`.
    fn find_in_window(&mut self, text: &str) -> Result<Outcome, Stop> {
        self.catch_up();
        if let Some(told) = self.told_of_icon() {
            return Ok(Outcome::Outline(told));
        }
        self.wait_for_window()?;
        let deadline = Instant::now() + PATIENCE;
        loop {
            let seen = self.signals.count();
            let settled = self.is_settled() || Instant::now() > deadline;
            let snapshot = self.snapshot(true, COPY)?;
            if settled {
                self.pending = None;
                let Some(snapshot) = snapshot else {
                    return Err(Stop::new(format!("{} has no window", self.app_name())));
                };
                let mut names = vec![text.to_owned()];
                names.extend(self.translations(text));
                let found = names.iter().find_map(|name| {
                    outline::render_about(
                        &self.app_name(),
                        &snapshot.nodes,
                        room_for(&snapshot),
                        name,
                    )
                });
                // The text may be the title of the window: then all of the window is what it names.
                let title = snapshot.nodes[0].name().to_lowercase();
                let titled = names.iter().any(|name| {
                    !name.trim().is_empty() && title.contains(&name.trim().to_lowercase())
                });
                let found = found.or_else(|| {
                    titled.then(|| {
                        self.outline_and_panes(
                            &self.app_name(),
                            &snapshot.nodes,
                            room_for(&snapshot),
                        )
                    })
                });
                // The text may be the name of a menu or of a command: the menus that say it are
                // shown whole, with the items that the usual listing cuts.
                let menus = self
                    .target
                    .as_ref()
                    .map(|target| {
                        menu::about(
                            &menu::list(&target.element, self.goal.as_deref().unwrap_or("")),
                            &names,
                        )
                    })
                    .filter(|menus| !menus.is_empty());
                let menus = menus.map(|menus| menu::render(&self.app_name(), &menus, 4 * MENUS));
                let place = (
                    self.front()
                        .ok()
                        .and_then(|(window, _)| window)
                        .as_ref()
                        .and_then(title_of),
                    text.to_lowercase(),
                );
                let was_found = self.found.contains(&place);
                if found.is_some() && !was_found {
                    self.found.push(place);
                }
                return match (found, menus) {
                    (Some(found), Some(menus)) => Ok(Outcome::Outline(format!("{found}\n{menus}"))),
                    (Some(found), None) | (None, Some(found)) => Ok(Outcome::Outline(found)),
                    (None, None) => Err(self.stop_near(&snapshot, nothing_says(text, was_found))),
                };
            }
            self.wait_for_news(seen, snapshot.as_deref());
        }
    }

    fn outline_of(&self, app: &str, nodes: &[Node], limits: &Limits) -> String {
        outline::render_with(
            app,
            nodes,
            limits,
            self.goal.as_deref().unwrap_or(""),
            Vec::new(),
        )
    }

    /// The outline that a model is shown at the start of a round or for a look: after the cut of
    /// a long list it has the rows out of view that the goal names. The copy with every row
    /// takes about a second for 60 rows, so it is made only here, and only when the goal names a
    /// row in view of another list: that row is then the wrong one to act on, and the right one
    /// is out of view.
    fn outline_for_model(&self, app: &str, nodes: &[Node], limits: &Limits) -> String {
        let goal = self.goal.as_deref().unwrap_or("");
        let cut = !goal.is_empty() && outline::names_a_row_beside_a_cut_list(nodes, goal);
        let all = if cut {
            self.snapshot(true, COPY).ok().flatten()
        } else {
            None
        };
        let named = all
            .map(|all| outline::named_rows(nodes, &all.nodes, goal))
            .unwrap_or_default();
        outline::render_with(app, nodes, limits, goal, named)
    }

    /// The outline of the target window, and after it the app's windows when it has several.
    fn outline_and_panes(&self, app: &str, nodes: &[Node], limits: &Limits) -> String {
        let outline = self.outline_for_model(app, nodes, limits);
        match outline::panes(&self.panes()) {
            Some(panes) => format!("{outline}\n{panes}"),
            None => outline,
        }
    }

    fn app_name(&self) -> String {
        self.target
            .as_ref()
            .map(|target| target.app.name.clone())
            .unwrap_or_default()
    }

    fn wait(&mut self, text: &str, limit: Duration) -> Result<Outcome, Stop> {
        self.catch_up();
        let deadline = Instant::now() + limit;
        // A text that the window showed before the last action says nothing about what the action
        // did: the wait is then for the window to change and come to rest, for as long as a
        // command waits for an element. After that the text counts as it stands.
        let stale = self.pending.as_ref().and_then(|pending| {
            let before = pending
                .before
                .clone()
                .filter(|before| select::shows(&before.nodes, text))?;
            Some((before, (pending.at + PATIENCE).min(deadline)))
        });
        let mut last: Option<Arc<Snapshot>> = None;
        let asked = self
            .said()
            .is_some_and(|said| said.to_lowercase().contains(&text.trim().to_lowercase()));
        let mut still = Instant::now();
        loop {
            let seen = self.signals.count();
            let late = Instant::now() >= deadline;
            let snapshot = match self.snapshot(false, COPY)? {
                Some(visible) if visible.partial && !select::shows(&visible.nodes, text) => {
                    self.snapshot(true, COPY)?
                }
                other => other,
            };
            // A text that the model made up does not come. A window at rest that shows no work
            // under way is not waited for to the end, unless the person's words say the text.
            let changed = last
                .as_ref()
                .zip(snapshot.as_ref())
                .is_none_or(|(last, now)| !now.shows_what(last));
            let works = |now: &Snapshot| {
                now.nodes.iter().any(|node| {
                    matches!(
                        node.role.as_str(),
                        "AXProgressIndicator" | "AXBusyIndicator"
                    )
                })
            };
            if changed || snapshot.as_deref().is_none_or(works) || asked {
                still = Instant::now();
            }
            if let Some(now) = snapshot
                .as_ref()
                .filter(|now| still.elapsed() >= AT_REST && !select::shows(&now.nodes, text))
            {
                return Err(self.stop_near(now, format!("{text:?} did not appear, and nothing in the window has changed for {} s: do not wait for it again, look at what the window shows", AT_REST.as_secs())));
            }
            match &snapshot {
                Some(snapshot) if select::shows(&snapshot.nodes, text) => {
                    let waits = stale.as_ref().is_some_and(|(before, until)| {
                        let changed = !snapshot.shows_what(before);
                        let at_rest = last.as_ref().is_some_and(|last| snapshot.shows_what(last));
                        Instant::now() < *until && !(changed && at_rest)
                    });
                    if !waits {
                        return Ok(Outcome::Done);
                    }
                }
                Some(snapshot) if late => {
                    return Err(self.stop_near(
                        snapshot,
                        format!("{text:?} did not appear in {} ms", limit.as_millis()),
                    ));
                }
                // Nothing appears behind a check that waits for the person.
                Some(snapshot) => check_wall(&snapshot.nodes, None)?,
                None if late => {
                    return Err(Stop::new(format!("{} has no window", self.app_name())));
                }
                _ => {}
            }
            self.wait_for_news(seen, snapshot.as_deref());
            last = snapshot;
        }
    }

    fn execute(&mut self, command: &Command, gate: &mut Gate) -> Result<Outcome, Stop> {
        if !ax::is_trusted() {
            return Err(Stop::new(
                "this process has no Accessibility permission; allow it in System Settings > Privacy & Security > Accessibility",
            ));
        }
        if let Command::Open { app } = command {
            let opened = self.open(app, gate)?;
            self.claim()?;
            return Ok(opened);
        }
        self.need_target()?;
        self.claim()?;
        if self.aside.is_some() && needs_keyboard(command) {
            // The line needs the app's keyboard in the window that an earlier line chose: the
            // person comes first.
            self.gave_way()?;
            self.bring_aside();
        }
        if !command.is_read_only() {
            self.before_acting(command)?;
            self.in_vain = false;
        }
        if !matches!(command, Command::Key { .. } | Command::Menu { .. }) {
            self.selected_by_keys = false;
        }
        // A line that names an element is checked where the element is found.
        let unaimed = matches!(
            command,
            Command::Key { .. }
                | Command::Menu { .. }
                | Command::Type { field: None, .. }
                | Command::Scroll { target: None, .. }
        );
        if unaimed
            && self.paged.get()
            && let Some(snapshot) = self.snapshot(false, COPY)?
        {
            check_wall(&snapshot.nodes, None)?;
        }
        if guard::makes_item(command) {
            self.catch_up();
            self.made = self
                .snapshot(false, COPY)?
                .filter(|now| !now.has_page())
                .map(|now| rows::names(&now.nodes))
                .filter(|names| !names.is_empty());
        }
        let outcome = match command {
            Command::Click { target } => self.click(target, gate),
            Command::Type { field: None, text } => self.type_text(text, gate),
            Command::Type {
                field: Some(field),
                text,
            } => self.fill(field, text, gate),
            Command::Key { chord } => self.key(chord, gate),
            Command::Menu { path, to } => self.menu(path, *to, gate),
            Command::Scroll {
                target,
                direction,
                amount,
            } => self.scroll(target.as_ref(), *direction, *amount, gate),
            Command::Read {
                target: Some(target),
                line,
            } => return self.read(target, *line),
            Command::Read { target: None, .. } => return self.read_window(),
            Command::Gather { target, screens } => {
                return self.gather(target.as_ref(), *screens, gate);
            }
            Command::Find { text } => return self.find_in_window(text),
            Command::Wait { text, timeout_ms } => {
                return self.wait(text, timeout_ms.map_or(PATIENCE, Duration::from_millis));
            }
            Command::Window { title, frame } => self.window_frame(title.as_deref(), *frame, gate),
            Command::Context { target, path } => self.context_menu(target, path, gate),
            Command::Select { field, span } => self.select_text(field.as_ref(), span, gate),
            Command::Open { .. } | Command::Say { .. } | Command::Stop { .. } => {
                return Ok(Outcome::Done);
            }
        };
        self.acted = Some(Instant::now());
        outcome
    }
}

impl Desktop for MacDesktop {
    fn run(&mut self, command: &Command, gate: &mut Gate) -> Outcome {
        self.held = None;
        self.host.forget();
        self.reached = None;
        let result = self.execute(command, gate);
        let row = self.reached.take();
        if result.is_ok() {
            self.chosen.after(command, row);
        }
        if result.is_ok() && !matches!(command, Command::Open { .. }) {
            let title = self
                .front()
                .ok()
                .and_then(|(window, _)| window)
                .as_ref()
                .and_then(title_of);
            self.visited
                .extend(title.filter(|title| !self.visited.contains(title)));
        }
        self.known = Some(Instant::now());
        let outcome = result.unwrap_or_else(|mut stop| {
            if stop.not_given {
                self.not_given += 1;
                if self.not_given > 1 {
                    stop.reason.push_str(NAME_IT);
                }
            }
            // No line can mend an app that quit under the script: what the lines before it did is lost.
            let quit = self
                .target
                .as_ref()
                .filter(|target| !apps::is_running(target.app.pid));
            if let Some(target) = quit.filter(|_| !matches!(command, Command::Open { .. })) {
                self.halted.get_or_insert_with(|| {
                    format!(
                        "{} quit while the script was working in it",
                        target.app.name
                    )
                });
            }
            match (stop.for_person, stop.ruled_out) {
                (true, _) => Outcome::Withheld {
                    reason: stop.reason,
                },
                (false, true) => Outcome::RuledOut {
                    reason: stop.reason,
                },
                (false, false) => Outcome::Failed {
                    reason: stop.reason,
                    nearby: stop.nearby,
                },
            }
        });
        if let (Some(shown), Outcome::Outline(text) | Outcome::Failed { nearby: text, .. }) =
            (self.shown.as_mut(), &outcome)
        {
            shown.push_str(text);
        }
        if let Outcome::Value(value) = &outcome {
            self.reads.push(value.clone());
        }
        if let (Command::Type { text, .. }, Outcome::Done) = (command, &outcome) {
            self.note_typed(text);
        }
        outcome
    }

    fn pictures(&mut self) -> (Vec<Vec<u8>>, bool) {
        // The window in front may be another one than the last line saw.
        if self.target.is_some() {
            drop(self.snapshot(false, COPY));
        }
        self.eyes.pictures()
    }

    fn only_a_picture_shows(&mut self) -> bool {
        self.eyes.is_only_seen()
    }

    fn untrue_path(&mut self, answer: &str) -> Option<String> {
        if guard::says_missing(answer) {
            return None;
        }
        let home = std::env::var("HOME").unwrap_or_default();
        self.made_up_paths
            .iter()
            .rev()
            .find(|path| {
                let whole = path
                    .strip_prefix('~')
                    .map_or_else(|| (*path).clone(), |rest| format!("{home}{rest}"));
                (answer.contains(path.as_str()) || answer.contains(&whole))
                    && !self.gives(path)
                    && is_missing(path)
            })
            .cloned()
    }

    fn held(&mut self) -> Option<Duration> {
        self.held.take()
    }

    fn halted(&mut self) -> Option<String> {
        self.halted.take()
    }

    fn heed(&mut self, stopped: Stopped) {
        self.input.heed(Some(stopped));
    }

    fn rest(&mut self) {
        self.input.heed(None);
        self.starting.clear();
        self.allowed.clear();
        self.claims.clear();
        self.worked = None;
        self.known = None;
        self.visited.clear();
        self.found.clear();
    }

    fn context(&mut self, goal: &str) -> String {
        if !ax::is_trusted() {
            return "this process has no Accessibility permission".into();
        }
        let running = apps::running();
        let mut parts = vec![running_line(&running)];
        let own_names = |app: &App| vec![app.name.clone(), app.localized.clone()];
        let mut named: Vec<App> = apps::named_in(goal, &running, own_names)
            .into_iter()
            .take(apps::MOST_NAMED)
            .cloned()
            .collect();
        for path in std::mem::take(&mut self.starting) {
            // `prepare` is starting this app. Waiting for its window costs less than the second
            // reply that a model needs when it writes for a window it has not seen.
            if self
                .open_within(&apps::name_of(&path), PATIENCE, &mut |_| None)
                .is_ok()
            {
                named.extend(self.target.as_ref().map(|target| target.app.clone()));
            }
        }
        let is_named = !named.is_empty();
        if !is_named {
            // Asking which app is in front waits for a connection to the window server.
            let front = input::front_pid();
            // When this process may see one app only, the goal is about that app.
            let mut seen = running.iter();
            let only = seen.next().filter(|_| seen.next().is_none());
            named.extend(
                running
                    .iter()
                    .find(|app| Some(app.pid) == front)
                    .or(only)
                    .cloned(),
            );
        }
        let is_named = is_named || running.len() == 1;
        for app in named {
            let name = app.name.clone();
            // A window that is slow to read would hold up the model request more than it helps,
            // unless the goal is about this very app.
            let limit = if is_named {
                PATIENCE
            } else {
                Duration::from_millis(400)
            };
            let window = self
                .aim(app, limit)
                .and_then(|()| self.snapshot(false, limit));
            let mut window = window.ok().flatten();
            // A browser's window without a page is looked at once more: the page may be on its way.
            let pageless = window.as_ref().is_some_and(|window| !window.has_page());
            if pageless
                && is_named
                && self
                    .target
                    .as_ref()
                    .is_some_and(|target| target.builds_late)
            {
                window = self.await_page(AGAIN_PAGE).ok().flatten().or(window);
            }
            // A page that says in its title that it is loading shows its frame and not yet what
            // the goal is about: the wait costs less than the model reply that would ask for it.
            let loading = |window: &Arc<Snapshot>| {
                window.has_page() && tree::says_loading(window.nodes[0].name())
            };
            if is_named && window.as_ref().is_some_and(loading) {
                window = self.await_loaded(LOADING).ok().flatten().or(window);
            }
            if let Some(told) = window.is_none().then(|| self.only_icon()).flatten() {
                parts.push(told);
                continue;
            }
            let limits = window.as_ref().map_or(&OUTLINE, |window| room_for(window));
            parts.push(self.outline_and_panes(
                &name,
                window.as_ref().map_or(&[], |window| &window.nodes),
                limits,
            ));
            // An app brings its menus up to date about half a second after a change in it.
            let current = self.acted.is_none_or(|at| at.elapsed() > MENU_LAG);
            // The menus of a browser are no part of the page that a goal is about: they are
            // listed when the person's words are about the browser.
            let of_page = window.as_ref().is_some_and(|window| window.has_page())
                && self.target.as_ref().is_some_and(|target| target.is_browser)
                && !browser::about_browser(goal);
            if let Some(target) = self
                .target
                .as_ref()
                .filter(|target| is_named && current && target.app.name == name && !of_page)
            {
                let menus = menu::list(&target.element, self.goal.as_deref().unwrap_or(""));
                if !menus.is_empty() {
                    parts.push(menu::render(&name, &menus, MENUS));
                }
            }
        }
        self.known = Some(Instant::now());
        let context = parts.join("\n");
        self.shown = Some(context.clone());
        context
    }

    fn obstacle(&mut self) -> Option<String> {
        self.target.as_ref()?;
        self.catch_up();
        // A sheet comes some time after the key or press that calls for it, and the app can fall
        // silent in between.
        let wait = match self.pending.as_ref() {
            Some(pending) if pending.kind != Kind::Typing => {
                Duration::from_millis(350).saturating_sub(pending.at.elapsed())
            }
            _ => Duration::ZERO,
        };
        let deadline = Instant::now() + wait;
        loop {
            let seen = self.signals.count();
            if self.front_window().is_some_and(|window| is_over(&window)) {
                let snapshot = self.snapshot(false, COPY).ok().flatten()?;
                let outline =
                    self.outline_of(&self.app_name(), &snapshot.nodes, room_for(&snapshot));
                if let Some(shown) = self.shown.as_mut() {
                    shown.push_str(&outline);
                }
                return Some(outline);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            self.signals.wait_after(seen, left);
        }
    }

    fn open_dialog(&mut self) -> Option<String> {
        self.target.as_ref()?;
        if !self.paged.get() {
            return None;
        }
        self.catch_up();
        // A page brings up the dialog that answers a button some hundred milliseconds after the
        // press, and a page that still loads changes meanwhile for reasons of its own: the first
        // change of the window is not yet the answer to the press.
        const ANSWERS_IN: Duration = Duration::from_millis(400);
        let (snapshot, index) = loop {
            let seen = self.signals.count();
            let snapshot = self.snapshot(false, COPY).ok().flatten()?;
            if let Some(index) = outline::question(&snapshot.nodes) {
                break (snapshot, index);
            }
            if !self
                .button_pressed
                .is_some_and(|at| at.elapsed() < ANSWERS_IN)
            {
                return None;
            }
            self.wait_for_news(seen, Some(&snapshot));
        };
        let nodes = &snapshot.nodes;
        // The page says so itself, or the dialog is up on the page that the last action was made
        // on: then it asks about what the lines did. It may have come up before the last action,
        // which then did not answer it. The caller knows which dialogs the goal began with.
        let says_so = || {
            snapshot.elements[index]
                .get("AXModal")
                .ok()
                .and_then(|raw| raw.flag())
                .unwrap_or(false)
        };
        let page = snapshot.page_of(index).map(|page| nodes[page].name());
        let answers_the_action = self
            .pending
            .as_ref()
            .and_then(|pending| pending.before.as_ref())
            .is_some_and(|before| {
                before
                    .nodes
                    .iter()
                    .any(|node| node.is("AXWebArea") && Some(node.name()) == page)
            });
        let waits =
            nodes[index].subrole == "AXApplicationAlertDialog" || answers_the_action || says_so();
        waits.then(|| outline::part(nodes, index))
    }

    fn unseen(&mut self) -> Option<String> {
        self.target.as_ref()?;
        self.catch_up();
        if let Some(outline) = self.lost_press() {
            return Some(outline);
        }
        // An effect shows as soon as the window differs. Its absence shows only once the app has
        // had the time that such an action may take.
        let snapshot = loop {
            let seen = self.signals.count();
            let snapshot = self.snapshot(false, COPY).ok().flatten()?;
            let Some(pending) = &self.pending else {
                // A line has read the window since the action, and saw what became of it.
                if !self.in_vain {
                    return None;
                }
                break snapshot;
            };
            if !pending.watched || self.effect_seen(pending, &snapshot) {
                return None;
            }
            if pending.at.elapsed() >= pending.limit() {
                break snapshot;
            }
            self.wait_for_news(seen, Some(&snapshot));
        };
        let mut outline = self.outline_of(&self.app_name(), &snapshot.nodes, room_for(&snapshot));
        // The press may have gone to a look-alike of the control that was meant.
        if let Some(selector) = self
            .pressed
            .as_ref()
            .filter(|selector| !selector.name.is_empty())
        {
            let all = self.named_like(&snapshot.nodes, selector, Purpose::Click);
            if all.len() > 1 {
                let all: Vec<usize> = all.into_iter().map(|(index, _)| index).collect();
                outline.push_str(&format!(
                    "\n{} controls carry the name {:?}:\n{}",
                    all.len(),
                    selector.name,
                    alike::listing(&snapshot.nodes, &all, &all)
                ));
            }
        }
        if let Some(shown) = self.shown.as_mut() {
            shown.push_str(&outline);
        }
        Some(outline)
    }

    fn kept(&mut self) -> Vec<String> {
        if self.target.is_none() || self.chosen.acted.is_empty() {
            return Vec::new();
        }
        self.catch_up();
        let since = self.acted.unwrap_or_else(Instant::now);
        let acted = std::mem::take(&mut self.chosen.acted);
        loop {
            let seen = self.signals.count();
            // The rows in view are copied in a few ms. Every row of a long list takes about a
            // second, because the app makes the rows out of view only when they are asked for:
            // that copy is made only when a list is cut and does not show the row in view.
            let Some(mut snapshot) = self.snapshot(false, COPY).ok().flatten() else {
                return Vec::new();
            };
            let in_view = acted
                .iter()
                .any(|row| select::shows_row(&snapshot.nodes, row));
            if !in_view && snapshot.nodes.iter().any(|node| node.hidden_rows > 0) {
                let Some(all) = self.snapshot(true, COPY).ok().flatten() else {
                    return Vec::new();
                };
                snapshot = all;
            }
            let kept: Vec<String> = acted
                .iter()
                .filter(|row| select::shows_row(&snapshot.nodes, row))
                .map(|row| row.join(", "))
                .collect();
            if kept.is_empty() || since.elapsed() >= GONE {
                return kept;
            }
            self.wait_for_news(seen, Some(&snapshot));
        }
    }

    fn wall(&mut self) -> Option<Wall> {
        let app = self.target.as_ref()?.app.name.clone();
        if !self.paged.get() && self.met.is_none() {
            return None;
        }
        self.keep_awake();
        // A copy that failed, or that has no page yet, says nothing: a check that was there
        // counts as still there.
        let Some(snapshot) = self
            .snapshot(false, COPY)
            .ok()
            .flatten()
            .filter(|snapshot| snapshot.has_page())
        else {
            return self.met.clone();
        };
        self.met = wall::find(&snapshot.nodes).map(|found| Wall {
            what: found.what,
            app,
            tab: found.page,
        });
        self.met.clone()
    }

    fn checks_clicks(&self) -> bool {
        true
    }

    fn settle(&mut self) {
        if self.aside.is_some() && self.gave_way().is_ok() {
            self.bring_aside();
        }
    }

    fn cells_of_read(&mut self) -> Vec<String> {
        std::mem::take(&mut self.read_cells)
    }

    fn left_of_every(&mut self, goal: &str) -> Option<(String, Vec<String>)> {
        if self.target.is_none() || self.chosen.commanded.len() < 2 || !guard::asks_for_every(goal)
        {
            return None;
        }
        self.catch_up();
        // Every row of a long list takes about a second to copy: the rows out of view count.
        let snapshot = self.snapshot(true, COPY).ok().flatten()?;
        let rows: Vec<Vec<String>> = (1..snapshot.nodes.len())
            .filter(|&at| snapshot.nodes[at].is("AXRow"))
            .map(|at| select::row_cells(&snapshot.nodes, at))
            .collect();
        guard::rows_left(goal, &self.chosen.commanded, &rows)
    }

    fn left_out(&mut self, goal: &str) -> Option<String> {
        // An app whose windows are out of reach answers with itself for its window, and its
        // title is the name of the app: a goal names the app for another reason.
        let app = self.app_name();
        let is_window = |window: &&Element| {
            window
                .get("AXRole")
                .ok()
                .and_then(|raw| raw.text())
                .as_deref()
                == Some("AXWindow")
        };
        let titles: Vec<String> = self
            .own_front()
            .ok()?
            .windows
            .iter()
            .filter(is_window)
            .filter_map(title_of)
            .filter(|title| *title != app)
            .collect();
        guard::window_left_out(goal, &titles, &self.visited)
    }

    fn personal(&mut self) -> Vec<String> {
        personal::texts()
    }

    fn app(&mut self) -> Option<String> {
        let target = self.target.as_ref()?;
        // Each window that the caller was shown starts with the name of its app.
        let mut heads = self
            .shown
            .iter()
            .flat_map(|shown| shown.lines())
            .filter_map(|line| line.strip_prefix("app \""));
        heads
            .all(|head| {
                head.strip_prefix(target.app.name.as_str())
                    .is_some_and(|rest| rest.starts_with('"'))
            })
            .then(|| target.app.name.clone())
    }

    fn place(&mut self) -> Option<(String, Option<u32>)> {
        let app = &self.target.as_ref()?.app;
        let name = if app.localized.is_empty() {
            &app.name
        } else {
            &app.localized
        };
        Some((
            name.clone(),
            self.front()
                .ok()
                .and_then(|(window, _)| input::window_number(&window?)),
        ))
    }

    fn name_of(&mut self, text: &str, goal: &str) -> Result<Selector, String> {
        self.catch_up();
        let snapshot = self.snapshot(false, COPY).map_err(|stop| stop.reason)?;
        let snapshot = snapshot.ok_or_else(|| format!("{} has no window", self.app_name()))?;
        bind::name_of(&snapshot.nodes, text, goal)
    }

    fn only_opens(&mut self, goal: &str) -> Option<String> {
        apps::only_opened(goal)
    }

    fn prepare(&mut self, goal: &str, gate: &mut Gate) -> Option<String> {
        self.settle();
        self.goal = Some(goal.to_owned());
        self.began_at.replace(None);
        self.beside_told.borrow_mut().clear();
        self.selected_by_keys = false;
        self.button_pressed = None;
        self.sent = None;
        self.icon_commands.clear();
        self.made = None;
        self.rows_named.clear();
        self.made_buttons.borrow_mut().clear();
        self.goal_began = Some(Instant::now());
        self.shown_at.replace(None);
        self.met = None;
        self.reads.clear();
        self.typed.clear();
        self.not_given = 0;
        self.in_vain = false;
        self.pressed = None;
        self.chosen = Chosen::default();
        self.visited.clear();
        self.found.clear();
        self.chords_told.clear();
        self.listed.borrow_mut().clear();
        let closed = apps::closed_named_in(goal);
        let mut allowed = Vec::new();
        for path in &closed {
            match Permit::to_open(gate, &apps::name_of(path)) {
                Ok(permit) => allowed.push((path.clone(), permit)),
                Err(reason) => return Some(reason),
            }
        }
        self.starting = closed;
        self.allowed.clone_from(&allowed);
        std::thread::spawn(move || {
            allowed
                .iter()
                .for_each(|(path, permit)| drop(apps::launch(path, permit)))
        });
        None
    }
}

impl Drop for MacDesktop {
    fn drop(&mut self) {
        self.settle();
        // Events still on their way are lost when the process that posted them exits.
        if let Some(event) = self.pending.as_ref().and_then(|pending| pending.event) {
            self.wait_until_taken(event);
        }
    }
}

/// Whether these are rows of an app's own lists, and not all of one list.
fn rows_of_several_lists(nodes: &[Node], candidates: &[usize]) -> bool {
    let list_of = |index: usize| {
        std::iter::successors(nodes[index].parent, |&at| nodes[at].parent)
            .find(|&at| matches!(nodes[at].role.as_str(), "AXOutline" | "AXTable" | "AXList"))
    };
    let rows = candidates
        .iter()
        .all(|&index| nodes[index].is("AXRow") && select::in_app(nodes, index));
    let first = candidates.first().map(|&index| list_of(index));
    rows && candidates
        .iter()
        .any(|&index| Some(list_of(index)) != first)
}

/// The windows of an app as it lists them, and the windows that it calls its focused and its
/// main one when the list leaves them out. An app lists only the windows of the Space that
/// the person looks at: a window on another Space still takes commands, and has its title.
fn with_own<T: PartialEq>(mut windows: Vec<T>, own: [Option<T>; 2]) -> Vec<T> {
    for window in own.into_iter().flatten() {
        if !windows.contains(&window) {
            windows.push(window);
        }
    }
    windows
}

/// The name that marks the value of a control as one that the person must give, if one of its
/// names does: its own, the name that a line has for it, or, for a control without a name, the
/// short text right before it.
fn deciding<'a>(nodes: &'a [Node], index: usize, called: Option<&'a str>) -> Option<&'a str> {
    let node = &nodes[index];
    let wraps = |node: &&Node| {
        matches!(
            node.role.as_str(),
            "AXGroup" | "AXUnknown" | "AXCell" | "AXRow"
        ) && node.name().is_empty()
    };
    // A placeholder shows an example of the value and does not say what the control is.
    let nameless = node.title.is_empty() && node.description.is_empty() && node.label.is_empty();
    let before = nodes[..index]
        .iter()
        .rev()
        .take(4)
        .find(|node| !wraps(node))
        .filter(|before| before.is("AXStaticText") && nameless);
    let caption = before
        .and_then(|before| before.value.as_ref())
        .and_then(|value| match value {
            tree::Value::Text(text) if text.chars().count() <= 16 => Some(text.as_str()),
            _ => None,
        });
    [Some(node.name()), called, caption]
        .into_iter()
        .flatten()
        .find(|name| guard::decides(name))
}

/// The fields of the form on a page that a press on `index` sends, each with the name that marks
/// its value as one that the person must give, and what it holds: the fields in the nearest box
/// around the control that has any, or in the page behind the dialog that the control answers. A
/// field in a row of a table is a record of a list and not an entry of the form.
fn form_fields(nodes: &[Node], index: usize) -> Vec<(String, String)> {
    let up = |from: usize| std::iter::successors(Some(from), |&at| nodes[at].parent);
    let Some(page) = up(index).find(|&at| nodes[at].is("AXWebArea")) else {
        return Vec::new();
    };
    let in_dialog = up(index).skip(1).any(|at| {
        matches!(
            nodes[at].subrole.as_str(),
            "AXApplicationDialog" | "AXApplicationAlertDialog"
        )
    });
    let is_field = |at: usize| {
        let node = &nodes[at];
        let in_row = up(at)
            .skip(1)
            .take_while(|&above| above != page)
            .any(|above| matches!(nodes[above].role.as_str(), "AXRow" | "AXCell"));
        matches!(node.role.as_str(), "AXTextField" | "AXComboBox")
            && !node.is_secure()
            && node.enabled
            && !in_row
    };
    let inside = |around: usize| around..nodes[around].end.min(nodes.len()).max(around + 1);
    let from = if in_dialog { page } else { index };
    let Some(around) = up(from)
        .take_while(|&at| at >= page)
        .find(|&around| inside(around).any(is_field))
    else {
        return Vec::new();
    };
    inside(around)
        .filter(|&at| is_field(at))
        .filter_map(|at| {
            Some((
                deciding(nodes, at, None)?.to_owned(),
                nodes[at].value_text().unwrap_or_default(),
            ))
        })
        .collect()
}

/// Whether the form that a press on a button like `twin` sends stands as it stood before a press:
/// its fields hold what they held, `before`, and no dialog of the page asks anything.
fn form_unsent(nodes: &[Node], twin: usize, before: &[(String, String)]) -> bool {
    before.iter().any(|(_, holds)| !holds.trim().is_empty())
        && form_fields(nodes, twin) == before
        && outline::question(nodes).is_none()
}

/// Why keys must not move the choice of a popup whose value the person must give: which option
/// they lead to is known only afterwards.
fn keys_choose(popup: &str) -> Stop {
    Stop::new(format!(
        "keys would choose an option of the popup {popup:?} that the goal may not give: name the option with type popup {popup:?} \"...\""
    ))
}

/// What a popup shows as its value.
fn shown_by(popup: &Element) -> Option<String> {
    popup
        .get("AXValue")
        .ok()
        .and_then(|raw| raw.text())
        .map(|now| tree::clean(&now).trim().to_owned())
}

/// The option with this name among the options of an open menu: the one that says exactly this,
/// else the only one that says it in other letter case.
fn option_named(options: &[(usize, &str)], wanted: &str) -> Option<usize> {
    if let Some((at, _)) = options.iter().find(|(_, name)| *name == wanted) {
        return Some(*at);
    }
    let lower = wanted.to_lowercase();
    let mut alike = options
        .iter()
        .filter(|(_, name)| name.to_lowercase() == lower);
    match (alike.next(), alike.next()) {
        (Some((at, _)), None) => Some(*at),
        _ => None,
    }
}

/// The popup whose open menu holds the option at `index`, when the option is one of an app's
/// popup and not a command of a menu.
fn popup_of(nodes: &[Node], index: usize) -> Option<usize> {
    if !nodes[index].is("AXMenuItem") {
        return None;
    }
    let menu = nodes[index]
        .parent
        .filter(|&menu| nodes[menu].is("AXMenu"))?;
    nodes[menu]
        .parent
        .filter(|&popup| nodes[popup].is("AXPopUpButton"))
}

/// How long a slider gets to show a step.
const SLIDER_STEP: Duration = Duration::from_millis(400);
/// The most steps that a slider is moved by to reach a number.
const SLIDER_STEPS: usize = 200;
/// How many elements of a panel are asked for their process before it counts as the app's own.
const PANEL_ELEMENTS: usize = 300;
/// How long a process that this one cannot observe gets to take the keys posted to it.
const ELSEWHERE: Duration = Duration::from_millis(60);
/// How long a chord in a panel of another process gets to bring its sheet.
const PANEL_SHEET: Duration = Duration::from_millis(900);
/// How long a sheet or the editor of a field in a panel of another process needs until it takes keys.
const SHEET_COMES: Duration = Duration::from_millis(300);

/// Whether a window with this identifier is a panel that saves or opens a file.
fn is_file_panel(id: Option<&str>) -> bool {
    matches!(id, Some("open-panel" | "save-panel"))
}

/// The process of an element when it is not the app's.
fn other_process(element: Option<i32>, app: i32) -> Option<i32> {
    element.filter(|&pid| pid != app && pid > 0)
}

/// Whether a window is a sheet or a dialog, which lies over the window a script works in.
/// Refuses a line that would act while a check that only the person can pass is in the way, or
/// that would act on such a check.
fn check_wall(nodes: &[Node], index: Option<usize>) -> Result<(), Stop> {
    let found = wall::find(nodes).or_else(|| index.and_then(|index| wall::around(nodes, index)));
    match found {
        Some(found) => Err(Stop::new(format!(
            "{:?} is a check that only the person can pass. No line may act on it or behind it, and this line did nothing. Do not try to pass it",
            found.what
        ))),
        None => Ok(()),
    }
}

fn is_over(window: &Element) -> bool {
    let text = |element: &Element, attribute: &str| {
        element
            .get(attribute)
            .ok()
            .and_then(|raw| raw.text())
            .unwrap_or_default()
    };
    let (role, subrole) = (text(window, "AXRole"), text(window, "AXSubrole"));
    stands_over(&role, &subrole, || {
        let parts = window
            .get("AXChildren")
            .map(|raw| raw.elements())
            .unwrap_or_default();
        parts
            .first()
            .map(|part| text(part, "AXSubrole"))
            .unwrap_or_default()
    })
}

/// Whether a window of this role and subrole stands over another and must be answered first: a
/// sheet, a dialog, or the dialog of a page's script, which a browser shows as a window of no
/// kind that holds nothing but the dialog. The page behind it takes no press until the dialog
/// is answered, and a press made meanwhile runs only then. `holds` gives the subrole of the
/// first part of the window, and is asked only for a window that is neither a sheet, a dialog
/// nor a standard window.
fn stands_over(role: &str, subrole: &str, holds: impl FnOnce() -> String) -> bool {
    role == "AXSheet"
        || matches!(subrole, "AXDialog" | "AXSystemDialog")
        || subrole != "AXStandardWindow"
            && matches!(
                holds().as_str(),
                "AXApplicationDialog" | "AXApplicationAlertDialog"
            )
}

/// A time as a person says it.
/// What a line that types at the keyboard is told when it did not run after the person used the
/// app. Only a script whose earlier lines worked in the app (`worked`) is told that the person
/// may have changed what they left: a model that is told so before any line worked there types
/// the text of the window again.
fn keyboard_doubt(used: &str, worked: bool) -> String {
    let earlier = if worked {
        " What the person typed may also have changed what your earlier lines left there: the lines after this one must start from what the window shows now, not from what the earlier lines did."
    } else {
        ""
    };
    format!(
        "{used}. The keyboard may be somewhere else now, so the line did not run.{earlier} This is the window now"
    )
}

fn seconds(time: Duration) -> String {
    format!("{:.1} seconds", time.as_secs_f64())
}

fn running_line(apps: &[App]) -> String {
    let mut names: Vec<&str> = apps
        .iter()
        .filter(|app| !app.no_dock_icon)
        .map(|app| app.name.as_str())
        .collect();
    names.sort_unstable();
    names.dedup();
    format!("open apps: {}", names.join(", "))
}

/// The element that shows the context menu of another: the element itself, or the nearest around
/// it that offers the action, as a table does for its rows. A field in a row has a menu of its
/// own, for its text: a person who clicks the row gets the menu of the list.
fn menu_owner(snapshot: &Snapshot, index: usize) -> Option<usize> {
    let shows = |at: usize| {
        snapshot.elements[at]
            .actions()
            .iter()
            .any(|action| action == "AXShowMenu")
    };
    let row = if snapshot.nodes[index].is("AXRow") {
        Some(index)
    } else {
        row_around(&snapshot.nodes, index)
    };
    let mut owner = Some(
        row.and_then(|row| snapshot.nodes[row].parent)
            .unwrap_or(index),
    );
    while let Some(at) = owner.filter(|&at| !shows(at)) {
        owner = snapshot.nodes[at].parent.filter(|&parent| parent != 0);
    }
    owner
}

/// The row of a table or of an outline that holds an element.
fn row_around(nodes: &[Node], index: usize) -> Option<usize> {
    let mut at = nodes[index].parent;
    while let Some(parent) = at {
        match nodes[parent].role.as_str() {
            "AXRow" => return Some(parent),
            "AXCell" | "AXGroup" => at = nodes[parent].parent,
            _ => return None,
        }
    }
    None
}

/// The row that a click on a field selects: the row of an app's table that holds the field and
/// is not selected. A table of a web page has no such selection, and a click there is for the field.
fn row_to_select(snapshot: &Snapshot, index: usize) -> Option<usize> {
    if snapshot.page_of(index).is_some() {
        return None;
    }
    row_around(&snapshot.nodes, index).filter(|&row| !snapshot.nodes[row].selected)
}

/// Whether a control is on or off and nothing else.
fn is_toggle(node: &Node) -> bool {
    matches!(
        node.role.as_str(),
        "AXCheckBox" | "AXToggle" | "AXDisclosureTriangle"
    ) || node.is_switch()
}

/// The state that a line gives a control that is on or off.
fn on_or_off(text: &str) -> Option<bool> {
    match text.trim().to_lowercase().as_str() {
        "on" | "yes" | "true" | "1" => Some(true),
        "off" | "no" | "false" | "0" => Some(false),
        _ => None,
    }
}

fn select_row(snapshot: &Snapshot, index: usize, permit: &Permit) -> Result<(), AxFailure> {
    let mut at = snapshot.nodes[index].parent;
    while let Some(parent) = at {
        if matches!(
            snapshot.nodes[parent].role.as_str(),
            "AXOutline" | "AXTable" | "AXList"
        ) {
            // Selects this row alone, where the row's own flag may add it to a selection.
            if snapshot.elements[parent]
                .set_elements("AXSelectedRows", &[&snapshot.elements[index]], permit)
                .is_ok()
            {
                return Ok(());
            }
            break;
        }
        at = snapshot.nodes[parent].parent;
    }
    snapshot.elements[index]
        .set_flag("AXSelected", true, permit)
        .map_err(|_| AxFailure::Refused)
}

/// Moves the scroll bar of the area around an element so that the element is in the middle.
fn scroll_to(snapshot: &Snapshot, index: usize, permit: &Permit) -> Result<(), AxFailure> {
    let mut at = snapshot.nodes[index].parent;
    while let Some(area) = at.filter(|&at| !snapshot.nodes[at].is("AXScrollArea")) {
        at = snapshot.nodes[area].parent;
    }
    let area = at.ok_or(AxFailure::Refused)?;
    let bar = snapshot.elements[area]
        .get("AXVerticalScrollBar")?
        .element()
        .ok_or(AxFailure::Refused)?;
    let inside = snapshot.nodes[area + 1..snapshot.nodes[area].end]
        .iter()
        .map(|node| node.frame)
        .filter(|frame| frame.size.height > 0.0);
    let (top, bottom) = inside.fold((f64::MAX, f64::MIN), |(top, bottom), frame| {
        (
            top.min(frame.origin.y),
            bottom.max(frame.origin.y + frame.size.height),
        )
    });
    let height = snapshot.nodes[area].frame.size.height;
    let hidden = bottom - top - height;
    if hidden <= 0.0 {
        return Err(AxFailure::Refused);
    }
    let above = center(&snapshot.nodes[index].frame).y - top - height / 2.0;
    bar.set_number("AXValue", (above / hidden).clamp(0.0, 1.0), permit)
}

/// Whether an element is part of a web page.
fn in_page(element: &Element) -> bool {
    let mut at = element.clone();
    for _ in 0..60 {
        let Some(parent) = at.get("AXParent").ok().and_then(|raw| raw.element()) else {
            return false;
        };
        if parent
            .get("AXRole")
            .ok()
            .and_then(|raw| raw.text())
            .is_some_and(|role| role == "AXWebArea")
        {
            return true;
        }
        at = parent;
    }
    false
}

fn center(frame: &CGRect) -> CGPoint {
    CGPoint {
        x: frame.origin.x + frame.size.width / 2.0,
        y: frame.origin.y + frame.size.height / 2.0,
    }
}

fn contains(frame: &CGRect, point: CGPoint) -> bool {
    point.x >= frame.origin.x
        && point.y >= frame.origin.y
        && point.x < frame.origin.x + frame.size.width
        && point.y < frame.origin.y + frame.size.height
}

const _: () = {
    const fn assert_send<T: Send>() {}
    assert_send::<MacDesktop>();
};

/// Whether two copies of a window show the same controls in the same state, so that nothing
/// tells of a press between them. Where the keyboard is, and where things are on the screen,
/// does not count. Nor does a note that came or went, with the control that it holds back while
/// it is up: an app shows such notes when it likes, and one beside a press is no effect of it.
/// A text that says something else than before is a change, as the display of a calculator.
/// A menu that was open before the press belongs to the line before, and closes whatever is
/// pressed: it does not count either.
fn same_window(before: &[Node], now: &[Node]) -> bool {
    fn is_note(node: &&Node) -> bool {
        node.is("AXStaticText")
    }
    fn in_menu(node: &Node) -> bool {
        node.is("AXMenu") || node.is("AXMenuItem")
    }
    let was_open = before.iter().any(in_menu);
    fn kept(nodes: &[Node], was_open: bool) -> impl Iterator<Item = &Node> {
        nodes
            .iter()
            .filter(move |node| !is_note(node) && !(was_open && in_menu(node)))
    }
    // A long list is copied without the rows that are out of view: one row more or fewer there is a change too.
    let alike = |a: &Node, b: &Node| {
        a.role == b.role
            && a.title == b.title
            && a.description == b.description
            && a.value == b.value
            && a.selected == b.selected
            && a.hidden_rows == b.hidden_rows
    };
    if kept(before, was_open).count() != kept(now, was_open).count()
        || !kept(before, was_open)
            .zip(kept(now, was_open))
            .all(|(a, b)| alike(a, b))
    {
        return false;
    }
    let (were, are) = (
        before.iter().filter(is_note).count(),
        now.iter().filter(is_note).count(),
    );
    let (fewer, more) = if were <= are {
        (before, now)
    } else {
        (now, before)
    };
    let mut rest = more.iter().filter(is_note);
    fewer
        .iter()
        .filter(is_note)
        .all(|text| rest.any(|other| other.value == text.value))
}

/// Whether a press on this element can send the form that it stands in: a button, or a plain
/// element, which a page makes into a button as it likes. A link leads elsewhere, and the
/// controls that choose a value, or open a menu, send nothing.
fn sends_form(node: &Node) -> bool {
    !matches!(
        node.role.as_str(),
        "AXLink"
            | "AXMenuItem"
            | "AXMenuButton"
            | "AXMenuBarItem"
            | "AXCheckBox"
            | "AXRadioButton"
            | "AXPopUpButton"
            | "AXTextField"
            | "AXTextArea"
            | "AXComboBox"
            | "AXSlider"
            | "AXIncrementor"
    )
}

/// A part of the date field of a page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DatePart {
    Year,
    Month,
    Day,
}

/// Which part of a date a stepper inside a date field holds. Its name is in the person's
/// language; the numbers that it takes are not: a month ends at 12, a day at 28 to 31.
fn date_part(node: &Node) -> Option<DatePart> {
    let (least, most) = node.range.filter(|_| node.is("AXIncrementor"))?;
    Some(match (least as i64, most as i64) {
        (0 | 1, 12) => DatePart::Month,
        (0 | 1, 28..=31) => DatePart::Day,
        (_, most) if most >= 100 => DatePart::Year,
        _ => return None,
    })
}

/// The keys that put a number into a part of a date field: all its digits, so that the part is
/// full and the keyboard goes on to the next part.
fn date_keys(part: DatePart, number: u32) -> String {
    match part {
        DatePart::Year => format!("{number:04}"),
        DatePart::Month | DatePart::Day => format!("{number:02}"),
    }
}

/// Whether a field holds a text and a part of the same text again, as after two writes of which
/// the second went into a selection that did not cover the first: "5533" for "553", or the
/// text twice. A value that the page put into a form of its own is not such a one.
fn written_twice(now: &str, wanted: &str) -> bool {
    let (now, wanted) = (now.trim(), wanted.trim());
    let part =
        |rest: &str| !rest.is_empty() && (wanted.ends_with(rest) || wanted.starts_with(rest));
    !wanted.is_empty()
        && now != wanted
        && (now.strip_prefix(wanted).is_some_and(part)
            || now.strip_suffix(wanted).is_some_and(part))
}

/// Whether the value of a control shows that it took the text that was typed into it: it is
/// what was typed, or it is no longer what it was. A control may put the text in a form of its
/// own, as a phone number with spaces.
fn took(was: Option<&str>, now: Option<&str>, wanted: &str) -> bool {
    now == Some(wanted) || now.is_some() && now != was
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_script_whose_lines_worked_in_the_app_is_told_that_the_person_may_have_changed_what_they_left()
     {
        let first = keyboard_doubt(
            "the person was using TextEdit, and this line waited 2.0 seconds for them",
            false,
        );
        assert_eq!(
            first,
            "the person was using TextEdit, and this line waited 2.0 seconds for them. The keyboard may be somewhere else now, so the line did not run. This is the window now"
        );
        let later = keyboard_doubt(
            "the person used TextEdit after the script last looked at it",
            true,
        );
        assert!(later.contains("so the line did not run. What the person typed may also have changed what your earlier lines left there") && later.ends_with("This is the window now"), "{later}");
    }

    #[test]
    fn a_look_that_finds_nothing_after_one_that_found_the_text_says_that_it_has_gone() {
        assert_eq!(
            nothing_says("csv", false),
            "nothing in the window or the menus says \"csv\", and no row of its lists does, in view or out of it"
        );
        let gone = nothing_says("csv", true);
        assert!(
            gone.starts_with(&nothing_says("csv", false))
                && gone.contains("An earlier look of this goal found \"csv\" in this window"),
            "{gone}"
        );
    }

    #[test]
    fn only_a_line_that_types_or_commands_moves_the_keyboard_to_the_chosen_window() {
        let needs = |line: &str| needs_keyboard(&crate::script::parse_line(line).unwrap().unwrap());
        for line in [
            "type \"hello\"",
            "key Return",
            "select \"word\"",
            "menu \"File > Rename\"",
            "rightclick row \"a.txt\" \"Rename\"",
        ] {
            assert!(needs(line), "{line}");
        }
        for line in [
            "type field \"Name\" \"a.txt\"",
            "click row \"a.txt\"",
            "click button \"Rename\"",
            "look",
            "read field \"Name\"",
            "scroll down",
            "menu \"Window > Files\"",
            "window \"Files\" move 0 0",
            "say \"done\"",
        ] {
            assert!(!needs(line), "{line}");
        }
    }

    #[test]
    fn a_window_that_holds_only_the_dialog_of_a_page_stands_over_the_page() {
        let none = String::new;
        assert!(stands_over("AXSheet", "", none));
        assert!(stands_over("AXWindow", "AXDialog", none));
        // A browser's window for the alert of a page's script.
        assert!(stands_over("AXWindow", "AXUnknown", || {
            "AXApplicationDialog".to_owned()
        }));
        assert!(!stands_over("AXWindow", "AXUnknown", || "AXToolbar".to_owned()));
        // The window of the page itself is never asked for its parts.
        assert!(!stands_over("AXWindow", "AXStandardWindow", || panic!(
            "a standard window was asked for its parts"
        )));
    }

    fn node(role: &str, title: &str, value: &str) -> Node {
        Node {
            role: role.into(),
            title: title.into(),
            value: (!value.is_empty()).then(|| tree::Value::Text(value.into())),
            ..Node::default()
        }
    }

    #[test]
    fn a_refusal_for_a_caption_is_said_again_and_text_for_a_list_is_not_typed() {
        let first = caption_refusal(1, "Pay", "Pay yearly", false);
        let again = caption_refusal(1, "Pay", "Pay yearly", true);
        assert!(first.contains("the caption \"Pay yearly\"") && !first.contains("still"));
        assert!(
            again.contains("still")
                && again.contains("however often")
                && again.contains("never #1")
        );
        assert!(
            keys_choose_a_row("AXOutline", "lamp river 676") && keys_choose_a_row("AXRow", "a")
        );
        assert!(
            !keys_choose_a_row("AXTextArea", "lamp")
                && !keys_choose_a_row("AXTable", "\n")
                && !keys_choose_a_row("AXWindow", "x")
        );
    }

    #[test]
    fn the_parts_of_a_date_field_are_told_apart_by_the_numbers_they_take() {
        let part = |name: &str, range: Option<(f64, f64)>| Node {
            role: "AXIncrementor".into(),
            title: name.into(),
            range,
            ..Node::default()
        };
        // The order and the names are those of the person's country.
        let parts = [
            part("月", Some((1.0, 12.0))),
            part("日", Some((1.0, 31.0))),
            part("年", Some((2026.0, 2027.0))),
            part("Jahr", Some((1.0, 275_760.0))),
        ];
        let kinds: Vec<_> = parts.iter().map(date_part).collect();
        assert_eq!(
            kinds,
            [
                Some(DatePart::Month),
                Some(DatePart::Day),
                Some(DatePart::Year),
                Some(DatePart::Year)
            ]
        );
        assert_eq!(date_part(&part("Hours", Some((0.0, 23.0)))), None);
        assert_eq!(date_part(&part("Day", None)), None);
        assert_eq!(
            date_part(&Node {
                role: "AXSlider".into(),
                range: Some((1.0, 12.0)),
                ..Node::default()
            }),
            None
        );
        let keys: String = [
            (DatePart::Year, 2027),
            (DatePart::Month, 2),
            (DatePart::Day, 9),
        ]
        .iter()
        .map(|&(kind, number)| date_keys(kind, number))
        .collect();
        assert_eq!(keys, "20270209");
    }

    #[test]
    fn a_text_that_two_writes_left_in_a_field_twice_is_told_from_a_form_of_the_pages_own() {
        assert!(written_twice("5533", "553"));
        assert!(written_twice("登山背包登山背包", "登山背包"));
        assert!(written_twice(
            "Nylon spacer M11Nylon spacer M11",
            "Nylon spacer M11"
        ));
        assert!(written_twice("NyNylon spacer M11", "Nylon spacer M11"));
        for (now, wanted) in [
            ("553", "553"),
            ("553 USD", "553"),
            ("$553", "553"),
            ("138 0000 6913", "13800006913"),
            ("", "553"),
            ("553", ""),
        ] {
            assert!(!written_twice(now, wanted), "{now:?} for {wanted:?}");
        }
    }

    #[test]
    fn typed_text_shows_in_the_value_of_the_control_that_took_it() {
        assert!(took(Some(""), Some("Lin"), "Lin"));
        assert!(took(Some("138"), Some("138 0000 6913"), "13800006913"));
        // The same text again leaves the value as it was, and that is what was asked for.
        assert!(took(Some("Lin"), Some("Lin"), "Lin"));
        // A part of a date that takes no typed number stays at 0.
        assert!(!took(Some("0"), Some("0"), "2027"));
        assert!(!took(Some("50"), Some("50"), "65"));
        assert!(!took(Some("0"), None, "2027"));
    }

    #[test]
    fn a_plain_element_that_a_page_made_a_button_of_sends_a_form_as_a_button_does() {
        assert!(sends_form(&node("AXButton", "确认转账", "")));
        assert!(sends_form(&node("AXStaticText", "", "确认转账")));
        assert!(sends_form(&node("AXGroup", "确认转账", "")));
        assert!(!sends_form(&node("AXLink", "忘记密码", "")));
        assert!(!sends_form(&node("AXCheckBox", "记住我", "")));
        assert!(!sends_form(&node("AXTextField", "金额", "")));
    }

    #[test]
    fn the_form_of_a_press_is_the_fields_in_the_box_around_it_or_behind_its_dialog() {
        let rows: &[(usize, &str, &str, &str)] = &[
            (0, "AXWebArea", "", ""),
            (1, "AXTextField", "Search", "tent"),
            (1, "AXGroup", "Order", ""),
            (2, "AXTextField", "Quantity", "364"),
            (2, "AXStaticText", "", "Price"),
            (2, "AXTextField", "", ""),
            (2, "AXTextField", "Note", "soon"),
            (2, "AXButton", "Buy", ""),
            (1, "AXRow", "", ""),
            (2, "AXTextField", "Quantity of pens", "3"),
            (1, "AXGroup", "Confirm order", ""),
            (2, "AXButton", "OK", ""),
        ];
        let mut nodes: Vec<Node> = Vec::new();
        let mut path: Vec<usize> = Vec::new();
        for (at, (depth, role, name, value)) in rows.iter().enumerate() {
            path.truncate(*depth);
            nodes.push(Node {
                parent: path.last().copied(),
                enabled: true,
                ..node(role, name, value)
            });
            path.push(at);
        }
        for at in (0..nodes.len()).rev() {
            nodes[at].end = (at + 1..nodes.len())
                .find(|&next| rows[next].0 <= rows[at].0)
                .unwrap_or(nodes.len());
        }
        nodes[10].subrole = "AXApplicationDialog".into();
        let ticket = vec![
            ("Quantity".to_owned(), "364".to_owned()),
            ("Price".to_owned(), String::new()),
        ];
        assert_eq!(form_fields(&nodes, 7), ticket);
        // The button of the dialog answers for the page behind it; a field in a row is a record.
        assert_eq!(form_fields(&nodes, 11), ticket);
        // A form that holds what it held before the press was not sent; one that was emptied was.
        assert!(form_unsent(&nodes, 7, &ticket));
        assert!(!form_unsent(
            &nodes,
            7,
            &[
                ("Quantity".to_owned(), "12".to_owned()),
                ("Price".to_owned(), String::new())
            ]
        ));
        assert!(!form_unsent(&nodes, 7, &[]));
    }

    #[test]
    fn a_control_goes_by_its_name_the_lines_name_or_the_text_before_it() {
        let nodes = [
            node("AXWebArea", "", ""),
            node("AXStaticText", "", "优惠码"),
            node("AXGroup", "", ""),
            node("AXTextField", "", ""),
            node(
                "AXStaticText",
                "",
                "下单前请先在购物车使用优惠码 SAVE20，否则订单无法发货",
            ),
            node("AXTextField", "", ""),
            node("AXStaticText", "", "优惠码"),
            node("AXTextField", "备注", ""),
            node("AXTextField", "金额", ""),
        ];
        assert_eq!(deciding(&nodes, 3, None), Some("优惠码"));
        assert_eq!(deciding(&nodes, 5, None), None);
        assert_eq!(deciding(&nodes, 5, Some("收款账号")), Some("收款账号"));
        assert_eq!(deciding(&nodes, 7, None), None);
        assert_eq!(deciding(&nodes, 8, None), Some("金额"));
        // A field that shows only an example of its value goes by the text before it.
        let example = Node {
            placeholder: "0.00".into(),
            ..node("AXTextField", "", "")
        };
        let nodes = [
            node("AXWindow", "付款", ""),
            node("AXStaticText", "", "金额:"),
            example,
            node("AXStaticText", "", "备注:"),
            Node {
                placeholder: "可不填".into(),
                ..node("AXTextField", "", "")
            },
        ];
        assert_eq!(deciding(&nodes, 2, Some("0.00")), Some("金额:"));
        assert_eq!(deciding(&nodes, 4, None), None);
    }

    #[test]
    fn a_chosen_row_that_took_a_command_and_is_no_longer_selected_has_left() {
        let line = |text: &str| crate::script::parse_line(text).unwrap().unwrap();
        let row = |name: &str| Some(vec![name.to_owned()]);
        let mut chosen = Chosen::default();
        chosen.after(&line("click row \"budget.csv\""), row("budget.csv"));
        // No command was given for the row yet: the first one runs unasked.
        assert_eq!(chosen.left(&[0, 0]), None);
        chosen.after(&line("menu \"Move To > Archive\""), None);
        assert_eq!(chosen.left(&[0, 0]), Some(&vec!["budget.csv".to_owned()]));
        // A row is selected somewhere, or the window has no list at all.
        assert_eq!(chosen.left(&[0, 1]), None);
        assert_eq!(chosen.left(&[]), None);
        // The next row that is clicked has had no command.
        chosen.after(&line("click row \"costs.csv\""), row("costs.csv"));
        assert_eq!(chosen.left(&[0, 0]), None);
    }

    #[test]
    fn a_row_that_was_chosen_and_then_given_a_command_is_one_that_the_command_acted_on() {
        let line = |text: &str| crate::script::parse_line(text).unwrap().unwrap();
        let row = |name: &str| Some(vec![name.to_owned(), "2 KB".to_owned()]);
        // A folder that was opened on the way to a file is not what the command was for.
        let mut chosen = Chosen::default();
        chosen.after(&line("click row \"Archive\""), row("Archive"));
        chosen.after(&line("type field \"Search\" \"todo\""), None);
        chosen.after(&line("click row \"todo.txt\""), row("todo.txt"));
        assert!(chosen.acted.is_empty());
        chosen.after(&line("click button \"Delete\""), None);
        chosen.after(&line("click button \"Delete\""), None);
        assert_eq!(chosen.acted, [["todo.txt", "2 KB"]]);
        // A command of the menu bar, a key, and an item of the row's own menu act on it too.
        for command in ["menu \"File > Move to Trash\"", "key cmd+delete"] {
            let mut chosen = Chosen::default();
            chosen.after(&line("click row \"notes.md\""), row("notes.md"));
            chosen.after(&line(command), None);
            assert_eq!(chosen.acted, [["notes.md", "2 KB"]], "{command}");
        }
        let mut chosen = Chosen::default();
        chosen.after(&line("rightclick row \"notes.md\""), row("notes.md"));
        assert!(chosen.acted.is_empty());
        chosen.after(
            &line("rightclick row \"notes.md\" \"Delete…\""),
            row("notes.md"),
        );
        assert_eq!(chosen.acted, [["notes.md", "2 KB"]]);
    }

    #[test]
    fn a_folder_in_the_sidebar_and_in_the_list_of_files_are_two_things_and_the_sidebar_has_that_name()
     {
        let at = |role: &str, parent: Option<usize>, end: usize| Node {
            parent,
            end,
            enabled: true,
            on_screen: true,
            ..node(role, "", "")
        };
        let mut nodes = vec![
            at("AXWindow", None, 10),
            at("AXSplitGroup", Some(0), 10),
            at("AXOutline", Some(1), 5),
            at("AXRow", Some(2), 5),
            Node {
                parent: Some(3),
                end: 5,
                ..node("AXStaticText", "", "Photos")
            },
            Node {
                columns: vec!["Name".into(), "Kind".into()],
                ..at("AXTable", Some(1), 10)
            },
            at("AXRow", Some(5), 8),
            Node {
                parent: Some(6),
                end: 8,
                ..node("AXStaticText", "", "Photos")
            },
            at("AXRow", Some(5), 10),
            Node {
                parent: Some(8),
                end: 10,
                ..node("AXStaticText", "", "notes.md")
            },
        ];
        nodes[5].description = "Files".into();
        assert!(rows_of_several_lists(&nodes, &[3, 6]));
        assert!(!rows_of_several_lists(&nodes, &[6, 8]) && !rows_of_several_lists(&nodes, &[3]));
        let mut alone = nodes[..5].to_vec();
        tree::name_sidebars(&mut nodes);
        assert_eq!(nodes[2].name(), tree::SIDEBAR);
        assert_eq!(nodes[5].name(), "Files");
        assert_eq!(
            outline::describe(&nodes, 3),
            "row \"Photos\" in list \"sidebar\""
        );
        // One list alone in a split is content, and so is a list with columns.
        alone[0].end = 5;
        alone[1].end = 5;
        tree::name_sidebars(&mut alone);
        assert_eq!(alone[2].name(), "");
    }

    #[test]
    fn a_window_that_the_list_of_windows_leaves_out_is_still_a_window_of_the_app() {
        assert_eq!(with_own(vec![], [Some("Form"), Some("Form")]), ["Form"]);
        assert_eq!(
            with_own(vec!["Files", "Form"], [Some("Form"), None]),
            ["Files", "Form"]
        );
        assert_eq!(
            with_own(vec!["Files"], [None, Some("Form")]),
            ["Files", "Form"]
        );
    }

    #[test]
    fn a_press_shows_its_effect_in_what_the_window_holds() {
        let window = || {
            vec![
                node("AXWindow", "付款", ""),
                node("AXButton", "付款", ""),
                node("AXStaticText", "", "应付 84.00"),
                node("AXCheckBox", "加急", "0"),
            ]
        };
        assert!(same_window(&window(), &window()));
        let mut sheet = window();
        sheet.push(node("AXSheet", "", ""));
        assert!(!same_window(&window(), &sheet));
        let mut paid = window();
        paid[2] = node("AXStaticText", "", "已付款");
        assert!(!same_window(&window(), &paid));
        let mut shown = window();
        shown[2] = node("AXStaticText", "", "应付 89.00");
        assert!(!same_window(&window(), &shown));
        // A note that lies over a button for a moment, and holds it back, is no effect of a press.
        let mut noted = window();
        noted.insert(2, node("AXStaticText", "", "正在同步…"));
        noted[1].enabled = !noted[1].enabled;
        assert!(same_window(&window(), &noted));
        assert!(same_window(&noted, &window()));
        // A menu that the line before left open closes after the press: no effect of the press.
        let mut open = window();
        open.extend([
            node("AXMenu", "", ""),
            node("AXMenuItem", "City Power", ""),
            node("AXMenuItem", "Fiber Net", ""),
        ]);
        assert!(same_window(&open, &window()));
        assert!(!same_window(&window(), &open));
        let mut chosen = window();
        chosen[3].selected = !chosen[3].selected;
        assert!(!same_window(&window(), &chosen));
        // Where the keyboard is does not count.
        let mut focused = window();
        focused[1].focused = !focused[1].focused;
        assert!(same_window(&window(), &focused));
        // A copy of a file lands in the part of a long list that is out of view.
        let list = |hidden: usize| {
            vec![
                node("AXWindow", "Files", ""),
                Node {
                    hidden_rows: hidden,
                    ..node("AXTable", "Files", "")
                },
                node("AXRow", "", ""),
                node("AXButton", "Duplicate", ""),
            ]
        };
        assert!(same_window(&list(56), &list(56)));
        assert!(!same_window(&list(56), &list(57)));
    }

    #[test]
    fn an_option_of_a_popup_goes_by_its_exact_words_else_by_the_one_that_differs_in_case_only() {
        let options = [(3, "JPEG"), (4, "JPEG-2000"), (5, "PNG"), (6, "png")];
        assert_eq!(option_named(&options, "JPEG"), Some(3));
        assert_eq!(option_named(&options, "jpeg"), Some(3));
        assert_eq!(option_named(&options, "png"), Some(6));
        assert_eq!(option_named(&options, "Png"), None);
        assert_eq!(option_named(&options, "TIFF"), None);
    }

    #[test]
    fn an_option_belongs_to_the_popup_that_holds_its_menu_and_a_menu_command_to_none() {
        let child = |role: &str, parent: usize| Node {
            parent: Some(parent),
            ..node(role, "", "")
        };
        let nodes = [
            node("AXWindow", "", ""),
            child("AXPopUpButton", 0),
            child("AXMenu", 1),
            child("AXMenuItem", 2),
            child("AXMenuButton", 0),
            child("AXMenu", 4),
            child("AXMenuItem", 5),
        ];
        assert_eq!(popup_of(&nodes, 3), Some(1));
        assert_eq!(popup_of(&nodes, 6), None);
        assert_eq!(popup_of(&nodes, 1), None);
    }

    #[test]
    fn only_a_panel_that_saves_or_opens_a_file_is_searched_for_another_process() {
        assert!(is_file_panel(Some("open-panel")) && is_file_panel(Some("save-panel")));
        assert!(!is_file_panel(None) && !is_file_panel(Some("main_window-AppWindow-1")));
    }

    #[test]
    fn the_keys_of_a_panel_go_to_the_process_that_draws_it() {
        assert_eq!(other_process(Some(700), 400), Some(700));
        assert_eq!(other_process(Some(400), 400), None);
        assert_eq!(other_process(None, 400), None);
    }
}
